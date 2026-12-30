use crate::session::Manager;
use crate::types::{AgentMessage, ConvertToLLM};
use anyhow::Result;
use std::{collections::HashMap, sync::Arc};

use super::standalone_compaction::StandaloneCompaction;
use super::{ApprovalGate, SseBroadcaster};
use crate::runtime::SchedulerWake;

/// Consume scheduler wake notifications, applying each finished run to the
/// session, until the session is dropped (Weak upgrade fails) or the
/// completion sender hangs up. A free function (not an inline spawn closure)
/// so the dropped-session exit is directly testable.
const IDLE_HISTORY_RELEASE: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a stop waits for its durable `run_stop_requested` marker before it
/// stops waiting and interrupts the run.
///
/// The marker is what recovery reads: an unterminated run that carries one is
/// never resumed, so it is worth a brief wait before the run can be
/// interrupted. It is not worth an unbounded one — the write lands in the
/// store's single ordered writer, whose queue can be held by another session's
/// job. Ordinary writes commit in about a millisecond; the budget only decides
/// how long a stop stands behind a store that cannot answer.
const STOP_MARKER_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

fn schedule_idle_history_release(session: std::sync::Weak<parking_lot::RwLock<ServerSession>>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        tokio::time::sleep(IDLE_HISTORY_RELEASE).await;
        let Some(session) = session.upgrade() else {
            return;
        };
        session.write().release_idle_history_if_unused();
    });
}

async fn scheduler_wake_worker(
    session: std::sync::Weak<parking_lot::RwLock<ServerSession>>,
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<SchedulerWake>,
) {
    while let Some(wake) = receiver.recv().await {
        let Some(session) = session.upgrade() else {
            return;
        };
        match wake {
            SchedulerWake::RunFinished(finished) => {
                session.write().on_scheduled_run_finished(&finished);
            }
            // A manual compaction just committed (or failed): whatever prompt was
            // written into the session while it owned the transcript is at the
            // front of the queue and has been waiting exactly for this moment.
            SchedulerWake::CompactionFinished => {
                session.write().on_compaction_finished();
            }
            SchedulerWake::PersistentWake(generation) => {
                session.write().on_persistent_wake(generation);
            }
            SchedulerWake::PersistentDeadline { generation, run_id } => {
                session.write().on_persistent_deadline(generation, &run_id);
            }
        }
        schedule_idle_history_release(std::sync::Arc::downgrade(&session));
    }
}

// Default permission level for fresh sessions: "all" (unrestricted) is the
// deliberate product default — this is a local agent where the user expects
// full filesystem access out of the box; stricter levels ("workspace") are
// opt-in via settings. Matches config::default_permission_level().
const DEFAULT_PERMISSION_LEVEL: &str = "all";

/// Default thinking level for a session that never chose one.
///
/// `default` means "send no thinking/effort parameter at all": the provider's
/// own default applies. Defined once because the [`ServerSession`] constructor,
/// the `new_session` handler and the model list all publish it.
pub const DEFAULT_THINKING_LEVEL: &str = crate::llm::schema::DEFAULT_THINKING_LEVEL;

/// Thinking budget (in tokens) a level implies for protocols that take a budget
/// instead of an effort value (Anthropic manual thinking).
///
/// `default`/`off` budget nothing. A wire value the map does not know still
/// enables thinking at a mid budget rather than silently disabling it: the
/// model declared the level, so the user asked for depth.
///
/// One definition because both `set_thinking_level` and `set_model` (which
/// re-derives the budget when a model switch clamps the level) need it.
pub fn thinking_budget_for(level: &str) -> i32 {
    match level {
        crate::llm::schema::DEFAULT_THINKING_LEVEL | "off" | "" => 0,
        "minimal" => 2000,
        "low" => 4000,
        "medium" => 8000,
        "high" => 16000,
        "xhigh" | "max" => 24000,
        _ => 8000,
    }
}

/// A legacy AGY model reference encodes the thinking level in its suffix.
fn legacy_agy_level(model: &crate::models::Model, reference: &str) -> Option<String> {
    if model.provider != crate::llm::agy::PROVIDER || model.base_url != crate::llm::agy::ENDPOINT {
        return None;
    }
    crate::llm::agy::legacy_variant_level(reference, &model.id).map(str::to_owned)
}

// ─── ServerSession ────────────────────────────────────────────────────────

/// In-memory representation of one agent session.
///
/// Holds the agent loop (LLM client + tool set), the message history, session
/// metadata, and all control-plane state (queues, approval gate, sandbox policy).
/// Wrapped in `Arc<RwLock<ServerSession>>` for concurrent access from gRPC
/// handlers by `AppState`.
pub struct ServerSession {
    /// Stable unique session identifier (UUID v4).  Used as the JSONL filename
    /// on disk and as the key in `AppState::sessions`.
    pub session_id: String,
    /// A private fresh session collects metadata before its first commit.
    pub(crate) initializing: bool,
    pub(crate) service_work: Arc<crate::service::work::ServiceWork>,
    scheduler_task: parking_lot::Mutex<Option<tokio::task::AbortHandle>>,
    scheduler_done: Arc<std::sync::atomic::AtomicBool>,
    /// The agent run-loop: LLM provider + tool registry + iteration counter.
    /// Each session owns an independent loop minted from
    /// `AppState::loop_template` (`Loop::independent_copy`) — never a shared
    /// one — so concurrent runs, `set_model` calls and aborts stay
    /// session-local.
    pub agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
    /// Full message history as persisted to/loaded from the session JSONL.
    pub messages: Arc<parking_lot::RwLock<Vec<crate::types::AgentMessage>>>,
    pub(crate) history_loaded: bool,
    history_loading: Arc<parking_lot::Mutex<()>>,
    /// Latest compaction checkpoint, shared by the session's control-plane loop
    /// and every run snapshot minted from it. A run that commits a checkpoint
    /// updates this cell directly, so the next prompt never has to reload the
    /// complete transcript to recover it.
    pub(crate) active_checkpoint:
        Arc<parking_lot::Mutex<Option<crate::compaction::ContextCheckpoint>>>,
    /// Whether `active_checkpoint` reflects the durable history. A cold handle
    /// must load once; `None` with this set means "loaded, and there is no
    /// checkpoint", which is different from "not loaded yet".
    ///
    /// Shared with the standalone compaction job, which reports a checkpoint it
    /// loaded while running without this session's lock.
    pub(crate) checkpoint_loaded: Arc<std::sync::atomic::AtomicBool>,
    /// Canonical model identifier for this session (e.g. "deepseek-v4-pro").
    /// Updated by `set_model`; read by prompt construction and compaction.
    pub model: String,
    /// Thinking/effort level. `default` sends no thinking/effort parameter
    /// (the provider default applies); `off` explicitly disables thinking; any
    /// other value is the model's wire value, sent verbatim.
    pub thinking_level: String,
    /// Whether auto-compaction is enabled for this session.
    pub auto_compaction: bool,
    /// Whether automatic retry on transient LLM errors is enabled.
    pub auto_retry: bool,
    /// Session-local opt-out of project instruction discovery (not workspace memory).
    pub no_context_files: bool,
    /// Whether this conversation has opted into Computer Use. Off by default:
    /// the global `computerUse.enabled` setting alone must not inject the tool
    /// schema and prompt into every conversation. Effective only together with
    /// the global setting; persisted in `session_info` as `computer_use_enabled`.
    pub computer_use_enabled: bool,
    pub multi_agent_enabled: bool,
    /// Whether this session's reader draws `futureos-choice` cards.
    ///
    /// Not persisted with the session: it is the *client's* saved preference
    /// (`app.db` → `choice_cards`), pushed by the host before each run the way
    /// the approval tier is. Off by default, so a client that never pushes it
    /// (TUI, CLI, an older host) gets a prompt with no choice-card section and
    /// therefore no cards.
    pub choice_cards: bool,
    /// True once a caller explicitly selected this session's tool list via
    /// `set_tools` / `disable_tools`. Default-tool sessions follow the global
    /// Computer Use gate on every run; custom lists are left alone except that
    /// the `computer` and `view_image` tools are still stripped whenever their
    /// model gate is off.
    pub tools_customized: bool,
    /// Canonical names selected by `set_tools` / `disable_tools`. Kept apart
    /// from the live loop's currently gated tool list so a temporary model gate
    /// (for example a text-only model hiding `view_image`) cannot erase the
    /// user's selection for the next run.
    pub custom_tool_names: Option<Vec<String>>,
    /// Session-local persistent JS runtime for `computer_run_code`.
    pub cua_program: Arc<crate::computer_use::program::ProgramSession>,
    /// Whole-prompt replacement for this session (empty = use the built-in
    /// prompt). Persisted in `session_info` and fed to `build_prompt` as its
    /// `custom_prompt` on every run, for the same reason as
    /// [`Self::append_system_prompt`] below: the run boundary rebuilds the live
    /// loop's prompt, so an in-memory write never reached a request.
    pub custom_system_prompt: String,
    /// Session-level text appended to the end of the built system prompt on
    /// every run. Persisted in `session_info`, so it survives an agent restart
    /// — unlike the live session settings, which only hold until the agent
    /// stops. Empty means "no append"; the stored value is the single source
    /// (`build_system_prompt` re-appends it each run, which is what makes a
    /// bare in-memory mutation ineffective).
    pub append_system_prompt: String,
    /// Serializes explicit manual compaction requests. The RPC acknowledgement
    /// is asynchronous, so the session itself must reject duplicate requests
    /// until the accepted operation reaches a terminal lifecycle event.
    pub compaction_in_progress: Arc<std::sync::atomic::AtomicBool>,
    /// Blocks new prompt/maintenance admission while a reset is planned and published.
    pub history_reset_in_progress: Arc<std::sync::atomic::AtomicBool>,
    /// Last accepted manual-compaction request and its stable operation id.
    /// Retrying the same RPC request id returns the original acknowledgement
    /// instead of starting a second summary operation.
    pub compaction_request: Arc<parking_lot::Mutex<Option<(String, String)>>>,
    /// On-disk session store (JSONL files).  Shared across everything that
    /// reads/writes session history.
    pub session_manager: Arc<Manager>,
    /// Ordered, lazy writer for this session's append/update/rewrite commands.
    pub persistence: crate::session::SessionPersistence,
    /// Absolute working directory for shell/tool execution.
    pub cwd: String,
    /// True while the agent loop is actively processing a prompt run.
    /// Compatibility projection only; lifecycle decisions use `runtime`.
    pub is_streaming: Arc<std::sync::atomic::AtomicBool>,
    /// Short-lock authoritative lifecycle and task owner. This prevents abort
    /// from making a session reusable before the matching task actually exits.
    pub runtime: Arc<crate::runtime::SessionRuntime>,
    persistent_timer: parking_lot::Mutex<Option<tokio::task::AbortHandle>>,
    persistent_deadline_timer: parking_lot::Mutex<Option<tokio::task::AbortHandle>>,
    /// One recovery transaction per fault, including concurrent abort readers.
    fault_recovery: parking_lot::Mutex<()>,
    /// Process-local queued-run state. It deliberately resets when the Agent
    /// process restarts; `agent_instance_id` lets clients reconcile that loss.
    pub scheduler: Arc<crate::runtime::InMemoryRunQueue>,
    pub(super) scheduled_snapshots: HashMap<String, super::session_prompt::AcceptedRunSnapshot>,
    /// Admission fence set before queued/active cleanup begins. A deleting
    /// session stays addressable for retry, but can never accept new work.
    pub deleting: bool,
    scheduler_wake_rx:
        Arc<parking_lot::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<SchedulerWake>>>>,
    /// ID of the session this one was forked from, if any.
    pub parent_session_id: String,
    /// Human-readable label (set via `/name`).  Empty until named.
    pub session_name: String,
    /// Source that created this session: "desktop", "tui", "fork", "feishu", "dingtalk", etc.
    pub created_by: String,
    /// Stable identity of the creator installation/account. This intentionally
    /// does not identify a particular process or transport connection.
    pub creator_id: String,
    /// Arbitrary metadata from the source side (JSON). Free-form.
    pub source_meta: serde_json::Value,
    /// Per-session SSE broadcaster.  Each subscriber (`StreamEvents` call)
    /// receives a clone of the receiver.  Private per-session so events for
    /// one session never leak to another.
    pub broadcaster: Arc<SseBroadcaster>,
    /// When true, subsequent conversation bodies/events stay in memory. The
    /// storage mode must be selected before any prompt is admitted.
    pub ephemeral: bool,
    /// Cumulative token counters (Arc<AtomicI64> — read lock-free without agent_loop lock)
    pub tokens_in: Arc<std::sync::atomic::AtomicI64>,
    pub tokens_out: Arc<std::sync::atomic::AtomicI64>,
    pub(crate) tokens_reasoning: Arc<parking_lot::Mutex<crate::agent::ReasoningTokens>>,
    pub tokens_cache_r: Arc<std::sync::atomic::AtomicI64>,
    pub tokens_cache_w: Arc<std::sync::atomic::AtomicI64>,
    /// Legacy soft-budget counter (reported charge or estimate for each call).
    /// Never publish this mixed-unit value as credits or CNY. Only the split
    /// carries user-facing, independent accounting.
    pub cumulative_cost: Arc<parking_lot::Mutex<f64>>,
    /// Cumulative spend per token category, accumulated one request at a time at
    /// the rates of the model that served it (see [`crate::models::CostSplit`]).
    /// Persisted alongside the token counters so a restart keeps the split.
    pub cumulative_cost_split: Arc<parking_lot::Mutex<crate::models::CostSplit>>,
    /// Whether `cumulative_cost_split` accounts for the session's *whole*
    /// history. A split that only covers requests made since this code shipped
    /// (an older agent accumulated nothing, and the first build to accumulate
    /// started mid-session) understates the session, so a load replaces it by
    /// replaying the journal rather than trusting it. Rides in `session_info`
    /// next to the split itself.
    ///
    /// True by default: a session built in this process starts from zero
    /// counters, so everything it accumulates is its whole history, and a
    /// session loaded from disk goes through the check below (trust a complete
    /// split, replay otherwise) — either way it is complete afterwards.
    pub cost_split_complete: Arc<std::sync::atomic::AtomicBool>,
    /// Last API call's prompt_tokens (actual context size, reset each call)
    pub last_prompt_tokens: Arc<std::sync::atomic::AtomicI64>,
    /// Provider count plus local estimate for the last completed request; the
    /// compaction trigger anchors on it. Session-owned because the agent loop is
    /// rebuilt per run, and a fresh run must judge the prompt by the provider's
    /// real size instead of the heuristic's inflated one.
    pub prompt_anchor: Arc<parking_lot::Mutex<Option<crate::compaction::PromptAnchor>>>,
    /// Live session-local ceiling learned from a provider context rejection.
    /// Never written to the model registry or shared by independent sessions.
    pub session_context_ceiling: Arc<std::sync::atomic::AtomicI64>,
    /// Approval gate: holds pending approval requests and their decisions.
    pub approval_gate: ApprovalGate,
    /// Cancellation generation for direct shell RPCs, including idle sessions.
    pub shell_cancel_generation: Arc<std::sync::atomic::AtomicU64>,
    /// Permission level for tool execution: "all" | "workspace" | "none"
    pub permission_level: String,
    /// Applications the user approved for Computer Use in this session,
    /// keyed by bundle id (or app name when no bundle id is available). The
    /// first mutating action against a new app asks for explicit consent even
    /// when the global approval tier is "all".
    pub computer_use_approved_apps: Arc<parking_lot::Mutex<std::collections::HashSet<String>>>,
    /// Whether the current run's Computer Use gate should skip the per-app
    /// consent card ("完全放开" / Off tier with no model reviewer). Shared with
    /// the live run so switching the session to fully open takes effect on the
    /// next tool call instead of waiting for a new run.
    pub computer_use_full_access: Arc<std::sync::atomic::AtomicBool>,
    /// Sandbox + approval policy. `None` = the sandbox stays dormant and the
    /// session behaves exactly like the pre-sandbox agent (legacy boundary, no
    /// OS wrapping). Only a client that sends `set_sandbox_policy` opts in —
    /// today that's just the GUI, which owns the approval UX. TUI / CLI /
    /// channels never send one, so they are unaffected.
    pub sandbox_policy: Option<crate::sandbox::SandboxPolicy>,
    /// Runtime "allow in this workspace/chat" rules for the current run. Shared
    /// into the live sandbox at prompt start; cleared each new run.
    pub session_rules: crate::sandbox::rules::SessionRules,
    /// Process-wide authoritative provider/model Registry shared by every
    /// session. Provider commands replace it atomically after durable writes;
    /// actual LLM requests resolve all provider/model settings from it.
    pub model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
    queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
}

/// Default workspace directory for new sessions.
pub fn default_workspace() -> String {
    crate::utils::future_home()
        .join("agent")
        .join("workspace")
        .to_string_lossy()
        .to_string()
}

impl ServerSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: String,
        agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
        manager: Arc<Manager>,
        cwd: &str,
        broadcaster: Arc<SseBroadcaster>,
        approval_gate: ApprovalGate,
        model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
    ) -> Self {
        Self::new_with_queue_budget(
            session_id,
            agent_loop,
            manager,
            cwd,
            broadcaster,
            approval_gate,
            model_registry,
            Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_queue_budget(
        session_id: String,
        agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
        manager: Arc<Manager>,
        cwd: &str,
        broadcaster: Arc<SseBroadcaster>,
        approval_gate: ApprovalGate,
        model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
        queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
    ) -> Self {
        Self::build_with_queue_budget(
            session_id,
            agent_loop,
            manager,
            cwd,
            broadcaster,
            approval_gate,
            model_registry,
            queue_budget,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_for_creation(
        session_id: String,
        agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
        manager: Arc<Manager>,
        cwd: &str,
        broadcaster: Arc<SseBroadcaster>,
        approval_gate: ApprovalGate,
        model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
        queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
    ) -> Self {
        Self::build_with_queue_budget(
            session_id,
            agent_loop,
            manager,
            cwd,
            broadcaster,
            approval_gate,
            model_registry,
            queue_budget,
            false,
        )
    }

    /// Construct an already-running released-format fixture. Production
    /// constructors always migrate before binding their writer.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn legacy_fixture(
        session_id: String,
        agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
        manager: Arc<Manager>,
        cwd: &str,
        broadcaster: Arc<SseBroadcaster>,
        approval_gate: ApprovalGate,
        model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
        queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
    ) -> Self {
        broadcaster
            .configure_legacy_journal(&session_id, &manager)
            .unwrap();
        let mut fixture = Self::build_with_queue_budget(
            session_id,
            agent_loop,
            manager,
            cwd,
            broadcaster,
            approval_gate,
            model_registry,
            queue_budget,
            false,
        );
        fixture.initializing = false;
        fixture
    }

    #[allow(clippy::too_many_arguments)]
    fn build_with_queue_budget(
        session_id: String,
        agent_loop: Arc<tokio::sync::RwLock<crate::agent::Loop>>,
        manager: Arc<Manager>,
        cwd: &str,
        broadcaster: Arc<SseBroadcaster>,
        approval_gate: ApprovalGate,
        model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
        queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
        bind_journal: bool,
    ) -> Self {
        if let Err(error) = if bind_journal {
            broadcaster.configure_journal(session_id.clone(), &manager)
        } else {
            Ok(())
        } {
            tracing::error!(session_id, "failed to configure event journal: {error:#}");
        }
        // Clone token counter Arcs and queue senders from the agent loop for lock-free access
        let (ti, to, tr, tcr, tcw, lpt, prompt_anchor, session_context_ceiling, active_checkpoint) =
            if let Ok(loop_) = agent_loop.try_read() {
                (
                    loop_.cumulative_input_tokens.clone(),
                    loop_.cumulative_output_tokens.clone(),
                    loop_.cumulative_reasoning_tokens.clone(),
                    loop_.cumulative_cache_read_tokens.clone(),
                    loop_.cumulative_cache_write_tokens.clone(),
                    loop_.last_prompt_tokens.clone(),
                    loop_.prompt_anchor.clone(),
                    loop_.session_context_ceiling.clone(),
                    loop_.active_checkpoint.clone(),
                )
            } else {
                (
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::default(),
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::new(parking_lot::Mutex::new(None)),
                    Arc::new(std::sync::atomic::AtomicI64::new(0)),
                    Arc::new(parking_lot::Mutex::new(None)),
                )
            };
        let is_streaming = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let runtime = Arc::new(crate::runtime::SessionRuntime::new(is_streaming.clone()));
        let (scheduler_wake_tx, scheduler_wake_rx) = tokio::sync::mpsc::unbounded_channel();
        runtime.set_completion_sender(scheduler_wake_tx);
        let scheduler = Arc::new(crate::runtime::InMemoryRunQueue::with_limits_and_global(
            &session_id,
            1,
            crate::runtime::DEFAULT_SESSION_QUEUE_CAPACITY,
            crate::runtime::DEFAULT_SESSION_QUEUE_BYTES,
            crate::runtime::DEFAULT_REQUEST_BYTES,
            256,
            queue_budget.clone(),
        ));
        let persistence =
            crate::session::SessionPersistence::new(manager.clone(), session_id.clone());
        let cua_program = Arc::new(crate::computer_use::program::ProgramSession::with_cwd(
            Arc::new(crate::computer_use::call),
            cwd,
        ));
        // A new conversation starts opted out, matching `computer_use_enabled`.
        cua_program.set_enabled(false);
        Self {
            service_work: Arc::new(crate::service::work::ServiceWork::default()),
            scheduler_task: parking_lot::Mutex::new(None),
            scheduler_done: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            queue_budget,
            shell_cancel_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            session_id: session_id.clone(),
            initializing: !bind_journal,
            agent_loop,
            messages: Arc::new(parking_lot::RwLock::new(vec![])),
            history_loaded: true,
            history_loading: Default::default(),
            active_checkpoint,
            checkpoint_loaded: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            model: String::new(),
            thinking_level: DEFAULT_THINKING_LEVEL.to_string(),
            auto_compaction: true,
            auto_retry: true,
            no_context_files: false,
            computer_use_enabled: false,
            multi_agent_enabled: false,
            choice_cards: false,
            tools_customized: false,
            custom_tool_names: None,
            cua_program,
            custom_system_prompt: String::new(),
            append_system_prompt: String::new(),
            compaction_in_progress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            history_reset_in_progress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            compaction_request: Arc::new(parking_lot::Mutex::new(None)),
            session_manager: manager,
            persistence,
            cwd: cwd.to_string(),
            is_streaming,
            runtime,
            persistent_timer: parking_lot::Mutex::new(None),
            persistent_deadline_timer: parking_lot::Mutex::new(None),
            fault_recovery: parking_lot::Mutex::new(()),
            scheduler,
            scheduled_snapshots: HashMap::new(),
            deleting: false,
            scheduler_wake_rx: Arc::new(parking_lot::Mutex::new(Some(scheduler_wake_rx))),
            session_name: String::new(),
            parent_session_id: String::new(),
            created_by: String::new(),
            creator_id: String::new(),
            source_meta: serde_json::Value::Null,
            broadcaster,
            ephemeral: false,
            tokens_in: ti,
            tokens_out: to,
            tokens_reasoning: tr,
            tokens_cache_r: tcr,
            tokens_cache_w: tcw,
            cumulative_cost: Arc::new(parking_lot::Mutex::new(0.0)),
            cumulative_cost_split: Arc::new(parking_lot::Mutex::new(
                crate::models::CostSplit::default(),
            )),
            cost_split_complete: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            last_prompt_tokens: lpt,
            prompt_anchor,
            session_context_ceiling,
            approval_gate,
            permission_level: DEFAULT_PERMISSION_LEVEL.to_string(),
            computer_use_approved_apps: Default::default(),
            computer_use_full_access: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sandbox_policy: None,
            session_rules: std::sync::Arc::new(parking_lot::Mutex::new(vec![])),
            model_registry,
        }
    }

    pub fn session_id(&self) -> String {
        self.session_id.clone()
    }

    /// Ask the scheduler to look at its queue again, after a manual compaction's
    /// fence opened.
    ///
    /// Called by the compaction worker thread, which has no tokio context and
    /// therefore cannot start a run itself: the session's scheduler turn is the
    /// one place that can, and it already runs on the Agent's runtime. Takes no
    /// lock on the caller's side, so the worker can call it with a read guard.
    pub(crate) fn wake_scheduler_after_compaction(&self) {
        self.runtime.notify_compaction_finished();
    }

    /// Start the process-local scheduler worker once this session has been
    /// placed behind its final Arc/RwLock owner.
    pub fn ensure_scheduler_worker(session: &Arc<parking_lot::RwLock<Self>>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let receiver_cell = session.read().scheduler_wake_rx.clone();
        let Some(receiver) = receiver_cell.lock().take() else {
            return;
        };
        let sess = session.read();
        let done = sess.scheduler_done.clone();
        done.store(false, std::sync::atomic::Ordering::Release);
        let weak = Arc::downgrade(session);
        struct Done(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let done = Done(done);
        let child_work = crate::service::work::process_auxiliary_work();
        let task = handle.spawn(async move {
            let _done = done;
            let _child_work = child_work;
            scheduler_wake_worker(weak, receiver).await;
        });
        *sess.scheduler_task.lock() = Some(task.abort_handle());
    }

    pub(crate) fn stop_scheduler(&self) {
        if let Some(task) = self.scheduler_task.lock().take() {
            task.abort();
        }
    }

    pub(crate) fn scheduler_settled(&self) -> bool {
        self.scheduler_done
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn on_scheduled_run_finished(&mut self, finished: &crate::runtime::RunLease) {
        if let Some(error) = self
            .broadcaster
            .persistence_error()
            .or_else(|| self.persistence.last_error())
        {
            tracing::error!(
                run_id = %finished.run_id,
                "scheduler paused before dequeue because persistence is unavailable: {error}"
            );
            return;
        }
        if !self.ephemeral && self.runtime.snapshot().is_none() && !self.runtime.has_owned_task() {
            match self
                .session_manager
                .finish_cancelled_receipts(&self.session_id)
            {
                Ok(count) if count > 0 => self.mark_history_stale(),
                Ok(_) => {}
                Err(error) => {
                    tracing::error!(%error,"scheduler paused while preserving cancelled inputs");
                    return;
                }
            }
        }
        if self.scheduler.active().is_some() {
            if let Err(error) = self.scheduler.finish_active(&finished.run_id) {
                tracing::error!(
                    run_id = %finished.run_id,
                    "scheduler could not release completed run: {error}"
                );
            }
        }
        if self.service_work.is_closed() {
            return;
        }
        // Persistent Mode is shelved; no automatic continuation is scheduled.
        if crate::persistent::ENABLED {
            self.advance_persistent_after_run(&finished.run_id);
        }
        // The turn boundary: whatever waited behind the run that just ended is
        // drained here, and its wait was that run's — a long turn does not age
        // out the messages written into it.
        self.start_queued_after_boundary(crate::runtime::QueueBoundary::AfterRun);
    }

    pub(crate) fn cancel_persistent_timer(&self) {
        if let Some(handle) = self.persistent_timer.lock().take() {
            handle.abort();
        }
    }

    pub(crate) fn arm_persistent_timer(&self, until_ms: i64, generation: u64) {
        self.cancel_persistent_timer();
        if !crate::persistent::ENABLED {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = self.runtime.clone();
        let task = handle.spawn(async move {
            let delay = (until_ms - crate::persistent::now_ms()).max(0) as u64;
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            runtime.notify_persistent_wake(generation);
        });
        *self.persistent_timer.lock() = Some(task.abort_handle());
    }

    pub(crate) fn cancel_persistent_deadline_timer(&self) {
        if let Some(handle) = self.persistent_deadline_timer.lock().take() {
            handle.abort();
        }
    }

    pub(crate) fn arm_persistent_deadline_timer(
        &self,
        until_ms: i64,
        generation: u64,
        run_id: &str,
    ) {
        self.cancel_persistent_deadline_timer();
        if !crate::persistent::ENABLED {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = self.runtime.clone();
        let run_id = run_id.to_owned();
        let task = handle.spawn(async move {
            let delay = (until_ms - crate::persistent::now_ms()).max(0) as u64;
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            runtime.notify_persistent_deadline(generation, run_id);
        });
        *self.persistent_deadline_timer.lock() = Some(task.abort_handle());
    }

    fn advance_persistent_after_run(&mut self, run_id: &str) {
        self.cancel_persistent_deadline_timer();
        let outcome = match crate::persistent::after_run(self, run_id) {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(%error, run_id, "persistent continuation decision failed");
                return;
            }
        };
        match outcome {
            crate::persistent::AfterRun::Idle => {
                self.cancel_persistent_timer();
            }
            crate::persistent::AfterRun::Wait {
                until_ms,
                generation,
            } => {
                self.arm_persistent_timer(until_ms, generation);
            }
            crate::persistent::AfterRun::Continue { prompt, ticket_id } => {
                self.cancel_persistent_timer();
                if let Err(error) = self.enqueue_persistent_continuation(&prompt, Some(&ticket_id))
                {
                    tracing::warn!(%error, run_id, "persistent continuation could not be enqueued");
                    if let Ok(Some(task)) = crate::persistent::pause_after_schedule_failure(
                        &self.session_manager,
                        &self.session_id,
                        "enqueue_failed",
                    ) {
                        crate::persistent::emit_for_session(
                            &self.broadcaster,
                            &self.session_id,
                            Some(&task),
                        );
                    }
                }
            }
        }
    }

    #[allow(dead_code)] // Shelved with Persistent Mode; scheduled continuations are gated off.
    pub(crate) fn cancel_queued_persistent(&mut self) {
        for request in self.scheduler.queued() {
            if self
                .scheduled_snapshots
                .get(&request.run_id)
                .is_some_and(|s| s.automatic_persistent)
            {
                // Even if durable cancellation fails the activation guard
                // rejects this ticket after a generation change.
                if let Err(error) = self.cancel_queued_run(
                    &request.run_id,
                    crate::runtime::QueuedCancellationReason::Cancelled,
                ) {
                    tracing::warn!(%error,"failed to remove revoked persistent continuation");
                }
            }
        }
    }

    pub(crate) fn enqueue_persistent_continuation(
        &mut self,
        message: &str,
        ticket_id: Option<&str>,
    ) -> Result<()> {
        // Let an already queued human turn consume the boundary. Its final
        // edited/coalesced payload binds to the task at activation.
        if self.scheduler.next_startable().is_some() {
            return Ok(());
        }
        let task = crate::persistent::load(&self.session_manager, &self.session_id)?
            .ok_or_else(|| anyhow::anyhow!("persistent task disappeared"))?;
        let request_id = crate::persistent::next_ticket_id(&task);
        anyhow::ensure!(
            ticket_id.is_none_or(|id| id == request_id),
            "stale persistent ticket"
        );
        self.enqueue_prompt_with_model_context(
            crate::rpc::session_prompt::PromptText::continuation(message),
            &[],
            &[],
            None,
            &request_id,
            crate::runtime::BusyPolicy::EnqueueIfBusy,
        )?;
        Ok(())
    }

    fn on_persistent_deadline(&mut self, generation: u64, run_id: &str) {
        self.cancel_persistent_deadline_timer();
        if !crate::persistent::ENABLED {
            return;
        }
        match crate::persistent::pause_at_deadline(
            &self.session_manager,
            &self.session_id,
            generation,
            run_id,
        ) {
            Ok(Some(task)) => {
                crate::persistent::emit_for_session(
                    &self.broadcaster,
                    &self.session_id,
                    Some(&task),
                );
                if let Err(error) = self.abort_run(Some(run_id)) {
                    tracing::warn!(%error, run_id, "deadline run cancellation failed");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, run_id, "persistent deadline pause failed"),
        }
    }

    fn on_persistent_wake(&mut self, generation: u64) {
        if !crate::persistent::ENABLED {
            return;
        }
        match crate::persistent::claim_wake(self, Some(generation)) {
            Ok(Some((message, ticket_id))) => {
                if let Err(error) = self.enqueue_persistent_continuation(&message, Some(&ticket_id))
                {
                    tracing::warn!(%error, "persistent wake could not start");
                    if let Ok(Some(task)) = crate::persistent::pause_after_schedule_failure(
                        &self.session_manager,
                        &self.session_id,
                        "enqueue_failed",
                    ) {
                        crate::persistent::emit_for_session(
                            &self.broadcaster,
                            &self.session_id,
                            Some(&task),
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "persistent wake claim failed"),
        }
    }

    /// A manual compaction's fence just opened.
    ///
    /// The summary owns the transcript until it commits, so a prompt written
    /// while it ran was accepted and receipted but held (see
    /// [`Self::enqueue_prompt_with_model_context`]); this boundary is what starts
    /// it. Nothing to do when a run already took the slot, when another
    /// compaction claimed the session first, or when the session is shutting down
    /// — the queue keeps its place and the next boundary starts it.
    ///
    /// The boundary is `AfterRun`, not `Idle`: the message waited behind the
    /// summary, and a compaction that took ten minutes does not make the words a
    /// reader wrote during it stale.
    pub(crate) fn on_compaction_finished(&mut self) {
        if self
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if let Some(error) = self
            .broadcaster
            .persistence_error()
            .or_else(|| self.persistence.last_error())
        {
            tracing::error!(
                "scheduler paused after compaction because persistence is unavailable: {error}"
            );
            return;
        }
        if self.service_work.is_closed() {
            return;
        }
        if self.runtime.snapshot().is_some()
            || self.runtime.has_owned_task()
            || self.scheduler.active().is_some()
        {
            return;
        }
        self.start_queued_after_boundary(crate::runtime::QueueBoundary::AfterRun);
    }

    /// Start whatever is at the front of the queue, across one boundary.
    fn start_queued_after_boundary(&mut self, boundary: crate::runtime::QueueBoundary) {
        while let Some(next) = self.scheduler.next_startable() {
            match self.start_next_scheduled_at(boundary) {
                Ok(_) => return,
                Err(error) => {
                    // Parked rather than failed (an unreadable acceptance time is
                    // the one case left at this boundary): not a failure, and not
                    // something to cancel — it stays queued for the reader. Any
                    // prompt behind it may still be startable.
                    if self.scheduler.is_held(&next.run_id) {
                        tracing::info!(
                            run_id = %next.run_id,
                            "queued prompt parked; waiting for the reader to release it"
                        );
                        continue;
                    }
                    if self
                        .scheduler
                        .active()
                        .is_some_and(|(active, _)| active.run_id == next.run_id)
                    {
                        let _ = self.scheduler.finish_active(&next.run_id);
                    } else {
                        let _ = self.scheduler.cancel_queued(
                            &next.run_id,
                            crate::runtime::QueuedCancellationReason::Cancelled,
                        );
                    }
                    self.scheduled_snapshots.remove(&next.run_id);
                    tracing::error!(
                        run_id = %next.run_id,
                        "queued run failed before task start: {error}"
                    );
                }
            }
        }
    }

    /// Run a parked queued prompt now, because the reader said so.
    ///
    /// The staleness rule stops prompts from starting *by themselves*; it does
    /// not take the decision away from the person who wrote them. Releasing puts
    /// the prompt back in its place in the queue and lets the ordinary boundary
    /// start it — immediately, when nothing else is running.
    ///
    /// A failure to start is logged rather than reported: the prompt is back in
    /// the queue either way, and the run's own outcome is what the reader sees.
    pub fn release_queued_run(
        &mut self,
        run_id: &str,
    ) -> Result<(), crate::runtime::RunQueueError> {
        self.scheduler.release_held(run_id)?;
        if self.scheduler.active().is_none() {
            if let Err(error) = self.start_next_scheduled() {
                tracing::warn!(
                    run_id = %run_id,
                    %error,
                    "released queued prompt could not start yet; it stays queued"
                );
            }
        }
        Ok(())
    }

    pub fn cancel_queued_run(
        &mut self,
        run_id: &str,
        reason: crate::runtime::QueuedCancellationReason,
    ) -> Result<crate::runtime::ScheduledRunRequest, crate::runtime::RunQueueError> {
        if !self.ephemeral
            && self
                .scheduler
                .queued()
                .iter()
                .any(|run| run.run_id == run_id)
        {
            self.session_manager
                .cancel_queued_receipt(&self.session_id, run_id)
                .map_err(|error| {
                    crate::runtime::RunQueueError::PersistenceUnavailable(error.to_string())
                })?;
        }
        let cancelled = self.scheduler.cancel_queued(run_id, reason)?;
        self.scheduled_snapshots.remove(run_id);
        self.flush_cancelled_receipts_when_idle();
        Ok(cancelled)
    }

    pub fn cancel_all_queued_runs(
        &mut self,
        reason: crate::runtime::QueuedCancellationReason,
    ) -> Vec<crate::runtime::ScheduledRunRequest> {
        let cancelled = self.scheduler.cancel_all_queued(reason);
        // One receipt write per session, not one per run. A session can hold many
        // queued runs (a burst of prompts, a fan-out of child sessions) and each
        // durable cancellation is a single row update; paying a separate
        // transaction per row is what made cancelling a busy session's queue cost
        // one commit per run — on the shutdown path, inside a fixed stage budget.
        // `cancel_queued_receipts` is already the batch form.
        if !self.ephemeral && !cancelled.is_empty() {
            let runs: Vec<String> = cancelled
                .iter()
                .map(|request| request.run_id.clone())
                .collect();
            if let Err(error) = self
                .session_manager
                .cancel_queued_receipts(&self.session_id, &runs)
            {
                // All or nothing: the batch records every cancellation or none.
                // Naming the rows keeps the report diagnosable, since a restart
                // now recovers all of them instead of all but the last.
                tracing::error!(%error,runs=?runs,"queued cancellation remains interrupted on restart");
            }
        }
        for request in &cancelled {
            self.scheduled_snapshots.remove(&request.run_id);
        }
        self.flush_cancelled_receipts_when_idle();
        cancelled
    }

    pub(super) fn flush_cancelled_receipts_when_idle(&mut self) {
        if !self.ephemeral && self.runtime.snapshot().is_none() && !self.runtime.has_owned_task() {
            match self
                .session_manager
                .finish_cancelled_receipts(&self.session_id)
            {
                Ok(count) if count > 0 => self.mark_history_stale(),
                Ok(_) => {}
                Err(error) => tracing::error!(%error,"cancelled input preservation deferred"),
            }
        }
    }

    pub fn recover_persistence_degraded(&mut self) -> Result<crate::runtime::RunLease> {
        let active = self
            .runtime
            .snapshot()
            .ok_or_else(|| anyhow::anyhow!("session has no active run"))?;
        if active.phase != crate::runtime::RunPhase::PersistenceDegraded {
            anyhow::bail!("active run is not persistence_degraded");
        }
        let lease = crate::runtime::RunLease {
            run_id: active.run_id,
            epoch: active.epoch,
            run_sequence: active.run_sequence,
        };
        let _recovery = self.fault_recovery.lock();
        self.persist_fault_outcome(
            &lease,
            crate::session::RUN_STATE_INTERRUPTED_BY_RESTART,
            "persistence recovered after an uncertain outcome",
        )?;
        anyhow::ensure!(
            self.runtime.recover_persistence_degraded(&lease),
            "persistence recovery lost the active run lease"
        );
        Ok(lease)
    }

    /// Clear a recorded journal failure on a session that is not running.
    ///
    /// A storage failure — in practice `SQLITE_BUSY` while another session holds
    /// the write lock — marks the journal unhealthy, and from then on every
    /// prompt is refused at admission (`session persistence is unavailable`)
    /// even after the contention has passed. Every other clearing path rebinds
    /// or starts a run, which the flag itself prevents, so a session with no run
    /// had no way back short of restarting the agent. This is that way back: it
    /// writes a health marker, drains the writer, and drops the cached
    /// transcript so the next read rebuilds the projection from disk.
    ///
    /// It removes no entry and rewrites no content: the journal it recovers is
    /// the one already on disk.
    pub fn recover_session_journal(&mut self) -> Result<serde_json::Value> {
        anyhow::ensure!(
            !self.ephemeral,
            "this session keeps no durable journal to recover"
        );
        anyhow::ensure!(
            self.runtime.snapshot().is_none() && !self.runtime.has_owned_task(),
            "session has an active run; stop it first (future session abort) or use retry_persistence"
        );
        let was_degraded = self.broadcaster.persistence_error().is_some();
        self.broadcaster.recover_storage()?;
        self.mark_history_stale();
        Ok(serde_json::json!({
            "recovered": true,
            "was_degraded": was_degraded,
            "journal_error": self.broadcaster.persistence_error(),
        }))
    }

    pub fn session_name(&self) -> String {
        self.session_name.clone()
    }

    pub fn set_session_name(&mut self, name: &str) {
        self.session_name = name.to_string();
    }

    pub fn abort(&self) {
        let _ = self.abort_run(None);
    }

    /// The same native cancellation coverage as abort, without user-stop intent.
    pub(crate) fn interrupt_for_shutdown(&self) -> Result<()> {
        let _recovery = self.fault_recovery.lock();
        self.runtime.interrupt_for_shutdown()?;
        self.shell_cancel_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(active) = self.runtime.snapshot().filter(|active| {
            matches!(
                active.phase,
                crate::runtime::RunPhase::CancellationStuck
                    | crate::runtime::RunPhase::PersistenceDegraded
            )
        }) {
            let lease = crate::runtime::RunLease {
                run_id: active.run_id,
                epoch: active.epoch,
                run_sequence: active.run_sequence,
            };
            let reason = "System shutdown after the run task exited.";
            self.persist_fault_outcome(
                &lease,
                crate::session::RUN_STATE_INTERRUPTED_BY_RESTART,
                reason,
            )?;
            if !self.ephemeral {
                if let Some(outcome) = self
                    .session_manager
                    .run_terminal(&self.session_id, &lease.run_id)?
                {
                    // Preserve a successful/cancelled commit whose ACK was lost.
                    if outcome["state"] == crate::session::RUN_STATE_INTERRUPTED_BY_RESTART
                        && outcome["error"] == reason
                    {
                        let mut terminal = crate::session::SessionEntry::run_terminal(
                            &lease.run_id,
                            crate::session::RUN_STATE_INTERRUPTED_BY_RESTART,
                            0,
                            0,
                            Some(reason),
                        );
                        terminal.content = Some(outcome);
                        terminal.content.as_mut().unwrap()["interruption_cause"] =
                            "system_shutdown".into();
                        self.session_manager
                            .append_entries_synced(&self.session_id, &[terminal])?;
                    }
                }
            }
            anyhow::ensure!(
                self.runtime.finish_cancelled_fault(&lease),
                "failed run task has not exited; cannot release its writer"
            );
        }
        Ok(())
    }

    pub fn abort_run(&self, expected_run_id: Option<&str>) -> Result<()> {
        let _recovery = self.fault_recovery.lock();
        // A stop with no live run can only be made durable: it lands in the
        // journal so a run still inside startup's recovery delay is not started
        // moments later. Storage-only, and it keeps the "nothing is running"
        // answer before `request_abort` (which rejects a run id that is no
        // longer active).
        if self.runtime.snapshot().is_none() && !self.ephemeral {
            if let Some(run_id) = self.session_manager.resumable_run_id(&self.session_id)? {
                if expected_run_id.is_none_or(|expected| expected.is_empty() || expected == run_id)
                {
                    // A stop arriving during startup's recovery delay must be
                    // durable too. Otherwise the idle runtime would ignore it
                    // and the recovery pass would start the task seconds later.
                    self.session_manager.append_entries_synced(
                        &self.session_id,
                        &[crate::session::SessionEntry::run_terminal(
                            &run_id,
                            crate::session::RUN_STATE_CANCELLED,
                            0,
                            0,
                            Some("Stopped by user before recovery"),
                        )],
                    )?;
                    return Ok(());
                }
            }
            if let Some(run_id) = expected_run_id.filter(|id| !id.is_empty()) {
                if self
                    .session_manager
                    .run_terminal(&self.session_id, run_id)?
                    .is_some()
                {
                    return Ok(());
                }
            }
        }
        // Which run the stop reaches is decided before the request, so the
        // marker below names the run the cancellation was actually for.
        let stopped = self.stop_target(expected_run_id);
        // The durable marker is started first — recovery resumes an
        // unterminated run that carries no `run_stop_requested`, so it must be
        // in the store before the run can be interrupted — but the stop waits
        // for it only briefly. It waits for the marker's *commit* in the store's
        // single ordered writer, and that is not the stop: on 2026-10-29 a
        // contended lane held this append for 71 s, so `request_abort` below was
        // never reached, five ctrl+x presses each expired at the client's
        // deadline as `Could not stop the run: Timeout expired`, and the run
        // kept streaming until the marker finally landed.
        if let Some(pending) = stopped
            .as_deref()
            .and_then(|run_id| self.begin_stop_marker(run_id))
        {
            let _ = pending.recv_timeout(STOP_MARKER_GRACE);
        }
        self.runtime.request_abort(expected_run_id)?;
        self.shell_cancel_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(active) = self.runtime.snapshot().filter(|active| {
            matches!(
                active.phase,
                crate::runtime::RunPhase::CancellationStuck
                    | crate::runtime::RunPhase::PersistenceDegraded
            )
        }) {
            let lease = crate::runtime::RunLease {
                run_id: active.run_id,
                epoch: active.epoch,
                run_sequence: active.run_sequence,
            };
            self.persist_fault_outcome(
                &lease,
                crate::session::RUN_STATE_CANCELLED,
                "Terminated by user after the run task exited.",
            )?;
            anyhow::ensure!(
                self.runtime.finish_cancelled_fault(&lease),
                "failed run task has not exited; retry cancellation"
            );
        }
        Ok(())
    }

    /// The run a user stop can still reach, if any: the run that would be
    /// cancelled in memory, and therefore the one a durable stop marker names.
    /// A run past the cancellation point (`Finalizing`) is not one, and a
    /// mismatched `expected_run_id` addresses a different run entirely.
    fn stop_target(&self, expected_run_id: Option<&str>) -> Option<String> {
        let active = self.runtime.snapshot()?;
        let lease = crate::runtime::RunLease {
            run_id: active.run_id.clone(),
            epoch: active.epoch,
            run_sequence: active.run_sequence,
        };
        let cancellable = matches!(
            active.phase,
            crate::runtime::RunPhase::Starting
                | crate::runtime::RunPhase::Running
                | crate::runtime::RunPhase::Cancelling
        ) || self.runtime.cancellation_kind(&lease)
            == Some(crate::runtime::CancellationCause::SystemShutdown);
        (cancellable && expected_run_id.is_none_or(|id| id.is_empty() || id == active.run_id))
            .then_some(active.run_id)
    }

    /// Start the durable user intent for crash recovery on its own thread and
    /// hand back the receiver that reports when it is committed. The caller
    /// waits on it only for [`STOP_MARKER_GRACE`], so a write that outlives that
    /// budget still lands — it just stops holding up the interruption.
    ///
    /// A failed write is a warning, not a failed stop: the worst case is a run
    /// recovered as `interrupted_by_restart` instead of `cancelled`.
    fn begin_stop_marker(&self, run_id: &str) -> Option<std::sync::mpsc::Receiver<()>> {
        if self.ephemeral {
            return None;
        }
        let manager = self.session_manager.clone();
        let session_id = self.session_id.clone();
        let run_id = run_id.to_owned();
        let (done, pending) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("agent-stop-marker".into())
            .spawn(move || {
                let written = manager.contains(&session_id).and_then(|known| {
                    if known {
                        manager.append_entries_synced(
                            &session_id,
                            &[crate::session::SessionEntry::run_stop_requested(&run_id)],
                        )
                    } else {
                        Ok(())
                    }
                });
                if let Err(error) = written {
                    tracing::warn!(
                        session_id = %session_id,
                        %run_id,
                        %error,
                        "run stop request could not be journalled; the run is being stopped anyway"
                    );
                }
                let _ = done.send(());
            })
            .ok()?;
        Some(pending)
    }

    fn persist_fault_outcome(
        &self,
        lease: &crate::runtime::RunLease,
        outcome: &str,
        reason: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            !self.runtime.has_owned_task(),
            "failed run task has not exited; retry recovery"
        );
        if !self.ephemeral {
            self.broadcaster.recover_storage()?;
            // Drain every accepted append before the atomic outcome check. A
            // commit whose ACK was lost must keep its original terminal result.
            self.persistence.recover_with_entries(Vec::new())?;
            self.session_manager.settle_run_if_unfinished(
                &self.session_id,
                &lease.run_id,
                outcome,
                reason,
            )?;
        }
        Ok(())
    }

    pub fn new_session(&mut self) -> Result<()> {
        self.messages.write().clear();
        Ok(())
    }

    pub fn get_messages(&self) -> Vec<crate::types::Message> {
        let msgs = self.messages.read();
        ConvertToLLM(&msgs)
    }

    pub fn set_model(&mut self, model: &str) -> Result<()> {
        // What the session carried before this call. Re-installing the identity a
        // conversation already has is what a cold open does (see
        // `restore_session`), and writing it back would cost a synchronous
        // durable write, bump the session revision and invalidate every cached
        // history page — before the client that only asked for state has seen
        // anything.
        let previous_model = self.model.clone();
        // Resolve identity against the shared authoritative Registry. The
        // resulting live client retains this identity, not these settings.
        let resolved = self.model_registry.read().resolve(model);
        // Store full provider/id as the canonical model identifier for display
        // and session persistence. Resolve bare ID to provider/id when possible.
        let canonical_model = resolved
            .as_ref()
            .map(|m| format!("{}/{}", m.provider, m.id))
            .unwrap_or_else(|| model.to_string());

        // The level this session ran at before the switch: a switch that clamps
        // it is a change clients have to hear about (and that persists).
        let original_level = self.thinking_level.clone();
        // Legacy AGY references name a combined model/level variant; its suffix
        // is the requested level and replaces the session's stored level.
        let requested_level = resolved
            .as_ref()
            .and_then(|model_config| legacy_agy_level(model_config, model))
            .unwrap_or_else(|| self.thinking_level.clone());
        // Construct the selected provider before changing any session state.
        // This keeps the switch atomic from the next run's perspective. Context
        // fit is deliberately NOT checked here: a selector click must not write
        // a checkpoint. The run loop checks immediately before its first LLM
        // request, using this newly selected provider and model window.
        if let Some(model_config) = resolved.as_ref() {
            let max_tokens = Some(crate::models::effective_max_tokens(model_config));
            // Validate a known model's current protocol shape before publishing
            // the identity. The resulting target is deliberately discarded.
            crate::llm::schema::ResolvedModelTarget::from_model(
                model_config,
                String::new(),
                None,
                max_tokens,
            )?;
        }
        let mut client = crate::llm::Client::from_live_model(
            canonical_model.clone(),
            self.model_registry.clone(),
        );
        // A model switch can shrink the level vocabulary (`models.json`
        // `thinkingLevels`), and the level travels with every request. Snap it
        // against the *new* model before the client is built, so the run that
        // follows never carries a level this model does not offer. The RPC layer
        // announces the change to clients.
        let clamped_level = resolved
            .as_ref()
            .map(|model_config| model_config.clamp_thinking_level(&requested_level))
            .unwrap_or(requested_level);
        if !clamped_level.is_empty() {
            client = client.with_thinking_level(&clamped_level);
        }
        // Only a clamp changes the budget; otherwise the loop's own value stands
        // (unchanged behaviour for a switch the vocabulary does not constrain).
        let thinking_budget = if clamped_level != self.thinking_level {
            thinking_budget_for(&clamped_level)
        } else {
            self.agent_loop
                .try_read()
                .map_err(|_| anyhow::anyhow!("session configuration is busy; retry /model"))?
                .config
                .thinking_budget
        };
        if thinking_budget > 0 {
            client = client.with_thinking_budget(thinking_budget);
        }
        let new_provider =
            std::sync::Arc::new(client) as std::sync::Arc<dyn crate::types::LLMProvider>;

        // Update the agent loop in one shot — model identity and its dynamic client.
        // Fail explicitly when the loop is busy so the caller knows to retry
        // rather than silently continuing with the old model. Active runs use
        // snapshots and do not hold this control-plane lock.
        let mut loop_ = self
            .agent_loop
            .try_write()
            .map_err(|_| anyhow::anyhow!("session configuration is busy; retry /model"))?;
        self.model = canonical_model;
        loop_.model_ref = self.model.clone();
        if clamped_level != original_level {
            self.thinking_level = clamped_level.clone();
            loop_.config.thinking_budget = thinking_budget;
        }
        // Set agent loop model to bare canonical ID for LLM API calls.
        // The session-level self.model already holds the full provider/id.
        if let Some(ref mc) = resolved {
            loop_.model = mc.id.clone();
        } else {
            loop_.model = model.to_string();
        }

        // Always replace the provider client, including for an unresolved
        // historical identity. It owns no target and therefore must resolve or
        // replace that identity from the Registry at request time.
        loop_.provider = new_provider;
        if self.model != previous_model {
            crate::llm::forget_cli_session(&self.session_id);
            self.session_context_ceiling
                .store(0, std::sync::atomic::Ordering::Relaxed);
        }
        drop(loop_);

        // Persist through the same ordered queue as run appends/finalization.
        // Brand-new sessions have no JSONL yet; their first accepted prompt
        // creates it with the selected model.
        if !self.initializing && self.session_manager.contains(&self.session_id)? {
            if self.model != previous_model {
                self.persistence
                    .update_info("model", serde_json::Value::String(self.model.clone()))?;
            }
            if clamped_level != original_level {
                self.persistence.update_info(
                    "thinking_level",
                    serde_json::Value::String(self.thinking_level.clone()),
                )?;
            }
        }

        Ok(())
    }

    /// Reconcile only the persisted provider/model identity after a provider
    /// commit or cold-history hydration. Provider configuration itself is never
    /// copied here; request-time resolution also applies this replacement rule
    /// to close the commit/request race.
    ///
    /// Only a genuinely stale reference is replaced: one whose model is gone
    /// from a catalogue that still serves its provider, or whose provider is no
    /// longer configured at all. A provider that is merely unusable *right now*
    /// — key dropped by an environment switch, catalogue still cold — keeps its
    /// reference so logging back in restores the model the user chose.
    pub fn reconcile_model_reference(&mut self) -> Result<()> {
        let needs_replacement = self.model_registry.read().reference_is_stale(&self.model);
        if !needs_replacement {
            return Ok(());
        }
        let replacement = self
            .model_registry
            .read()
            .replacement_model(&self.model)
            .ok_or_else(|| anyhow::anyhow!("no configured provider has an available model"))?;
        self.set_model(&replacement)
    }

    /// The thinking levels the cycle command walks for this session's model.
    ///
    /// Resolved from the shared registry on every read so a model switch or a
    /// `models.json` reload is picked up without a session restart. An
    /// unresolvable model keeps the full vocabulary: a model we cannot see is
    /// not evidence that it refuses a level, and refusing there would change
    /// behaviour for a catalogue that is merely cold.
    pub fn cycling_thinking_levels(&self) -> Vec<String> {
        self.model_registry
            .read()
            .resolve(&self.model)
            .map(|model| model.cycling_thinking_levels())
            .unwrap_or_else(|| {
                let mut levels = vec![crate::llm::schema::DEFAULT_THINKING_LEVEL.to_string()];
                levels.extend(
                    crate::llm::schema::KNOWN_THINKING_LEVELS
                        .iter()
                        .map(|level| level.to_string()),
                );
                levels
            })
    }

    /// Snap a requested level onto what this session's model actually offers.
    ///
    /// The single clamp every entry point goes through: `set_thinking_level`
    /// (and therefore the RPC command, channel/task config and the cycle
    /// command), `set_model` when the new model offers a smaller set, session
    /// creation with an explicit level, and hydration of a stored one. A model
    /// that declares no `thinkingLevels` is left untouched — see
    /// [`crate::models::Model::clamp_thinking_level`].
    pub fn normalize_thinking_level(&self, level: &str) -> String {
        self.model_registry
            .read()
            .resolve(&self.model)
            .map(|model| model.clamp_thinking_level(level))
            .unwrap_or_else(|| level.to_string())
    }

    pub fn set_thinking_level(&mut self, level: &str) {
        let level = self.normalize_thinking_level(level);
        self.thinking_level = level.clone();
        let budget = thinking_budget_for(&level);
        if let Ok(mut loop_) = self.agent_loop.try_write() {
            loop_.config.thinking_budget = budget;
            loop_.provider.update_thinking(&level, budget);
        }

        // Keep metadata writes ordered with active-run persistence. This setter
        // predates fallible RPC setters, so report a durable error without
        // changing its public signature.
        if !self.initializing
            && !matches!(self.session_manager.contains(&self.session_id), Ok(false))
        {
            if let Err(error) = self.persistence.update_info(
                "thinking_level",
                serde_json::Value::String(self.thinking_level.clone()),
            ) {
                tracing::error!("Failed to persist thinking level: {error:#}");
            }
        }
    }

    pub fn compact(&self, instructions: &str) -> Result<serde_json::Value> {
        self.compact_with_operation_id(instructions, crate::utils::generate_entry_id())
    }

    /// Manual compaction. Runs on a plain thread (the RPC worker or a test), so a
    /// temporary current-thread runtime drives the async summary path; the summary
    /// request itself is only issued when the provider is reachable.
    pub(crate) fn compact_with_operation_id(
        &self,
        instructions: &str,
        operation_id: String,
    ) -> Result<serde_json::Value> {
        self.compaction_job().run(instructions, operation_id)
    }

    /// Everything a manual compaction needs, owned, so it can run without this
    /// session's lock.
    ///
    /// The `compact` worker takes this under a short read guard and then drops
    /// it for the whole summary — which is what keeps the queue accepting
    /// prompts while a long conversation is being summarised, and what lets
    /// those prompts start the moment the fence opens.
    pub(crate) fn compaction_job(&self) -> StandaloneCompaction {
        StandaloneCompaction::capture(self)
    }

    /// Emit one compaction lifecycle signal.
    ///
    /// Delegate kept for the tests and for callers that hold the session; the
    /// standalone worker calls [`super::standalone_compaction::broadcast_compaction_event`]
    /// directly, because it runs without this session's lock.
    #[cfg(test)]
    fn broadcast_compaction_event(
        &self,
        phase: crate::compaction::CompactionPhase,
        event: crate::agent::RunEvent,
    ) {
        super::standalone_compaction::broadcast_compaction_event(&self.broadcaster, phase, event);
    }

    pub fn set_auto_compaction(&mut self, enabled: bool) {
        self.auto_compaction = enabled;
        if !self.initializing
            && !matches!(self.session_manager.contains(&self.session_id), Ok(false))
        {
            if let Err(error) = self
                .persistence
                .update_info("auto_compaction", serde_json::Value::Bool(enabled))
            {
                tracing::error!("Failed to persist auto-compaction setting: {error:#}");
            }
        }
    }

    pub fn set_auto_retry(&mut self, enabled: bool) {
        self.auto_retry = enabled;
        self.agent_loop.try_write().unwrap().config.max_retries = if enabled { 3 } else { 0 };
    }

    /// Apply the `outputContinuation` setting to this session's loop. Kept
    /// separate from [`Self::set_auto_retry`] on purpose: disabling automatic
    /// retry is not a statement about whether a spent output budget should keep
    /// writing, and conflating them would make one switch silently change two
    /// cost-relevant behaviours.
    pub fn set_output_continuation(&mut self, enabled: bool) {
        self.agent_loop.try_write().unwrap().output_continuation = enabled;
    }

    /// Toggle Computer Use for this conversation only. The global
    /// `computerUse.enabled` setting remains the outer gate. The change is
    /// persisted in session_info and applied to the live tool/program gate so
    /// an in-flight run stops calling the helper immediately when switched off.
    pub fn set_computer_use_enabled(&mut self, enabled: bool) {
        self.computer_use_enabled = enabled;
        self.cua_program.set_enabled(enabled);
        // A never-run session has no row yet; its first-run session_info will
        // carry this value. An existing session persists it immediately so a
        // restart restores the same opt-in.
        if !self.initializing
            && !matches!(self.session_manager.contains(&self.session_id), Ok(false))
        {
            if let Err(error) = self
                .persistence
                .update_info("computer_use_enabled", serde_json::Value::Bool(enabled))
            {
                tracing::warn!("Failed to persist session Computer Use switch: {error:#}");
            }
        }
    }

    pub fn set_system_prompt(&mut self, prompt: &str) {
        self.approval_gate.invalidate();
        // Stored with the session and fed to `build_prompt` as `custom_prompt`
        // on every run. Writing the live loop's prompt (the old behaviour) did
        // nothing observable: `build_system_prompt` rebuilds both
        // `loop.system_prompt` and `loop.config.system_prompt` at every run
        // boundary, so the value was gone before any request was sent. An empty
        // string clears the override.
        self.custom_system_prompt = prompt.to_string();
        // Skip the write for a session with no record on disk yet: it stores
        // this with its first run's session_info, the same way a never-run
        // session stores a title or cwd.
        if !self.initializing
            && !matches!(self.session_manager.contains(&self.session_id), Ok(false))
        {
            if let Err(error) = self.persistence.update_info(
                "system_prompt",
                serde_json::Value::String(self.custom_system_prompt.clone()),
            ) {
                tracing::error!("Failed to persist system prompt: {error:#}");
            }
        }
    }

    pub fn set_tools(&mut self, tool_names: &[String]) {
        self.approval_gate.invalidate();
        self.tools_customized = true;
        let cua_enabled = crate::computer_use::settings_enabled();
        let all_tools = crate::tools::all_tools_for(cua_enabled, true);
        let selected: Vec<_> = all_tools
            .into_iter()
            .filter(|t| tool_names.contains(&t.def.function.name))
            .collect();
        self.custom_tool_names = Some(
            selected
                .iter()
                .map(|tool| tool.def.function.name.clone())
                .collect(),
        );
        self.agent_loop.try_write().unwrap().tools = selected;
    }

    pub fn disable_tools(&mut self) {
        self.approval_gate.invalidate();
        self.tools_customized = true;
        self.custom_tool_names = Some(Vec::new());
        self.agent_loop.try_write().unwrap().tools = vec![];
    }

    pub fn disable_builtin_tools(&mut self) {
        self.approval_gate.invalidate();
        self.tools_customized = true;
        self.custom_tool_names = Some(Vec::new());
        self.agent_loop.try_write().unwrap().tools = vec![];
    }

    /// Set the session's persistent system-prompt append segment. An empty
    /// string clears it. The text is stored in `session_info` and re-appended
    /// by `build_system_prompt` on every run.
    ///
    /// This deliberately does NOT mutate the live `agent_loop.system_prompt`:
    /// that string is rebuilt from scratch at every run boundary, so writing to
    /// it looked like it worked and then had no effect on any run — the append
    /// never reached the model.
    pub fn set_append_system_prompt(&mut self, append: &str) {
        self.append_system_prompt = append.to_string();
        // Keep metadata writes ordered with active-run persistence, and skip
        // the write for a session with no record on disk yet: it stores this
        // with its first run's session_info, the same way a never-run session
        // stores a title or cwd.
        if !self.initializing
            && !matches!(self.session_manager.contains(&self.session_id), Ok(false))
        {
            if let Err(error) = self.persistence.update_info(
                "append_system_prompt",
                serde_json::Value::String(self.append_system_prompt.clone()),
            ) {
                tracing::error!("Failed to persist append system prompt: {error:#}");
            }
        }
    }

    pub fn set_ephemeral(&mut self, ephemeral: bool) -> Result<()> {
        if self.ephemeral == ephemeral {
            return Ok(());
        }
        anyhow::ensure!(
            self.runtime.snapshot().is_none()
                && !self.runtime.has_owned_task()
                && !self.scheduler.has_pending()
                && !self.broadcaster.has_started_run(),
            "persistence mode must be selected before a prompt is admitted"
        );
        if ephemeral {
            self.broadcaster.use_memory_journal()?;
        } else {
            self.broadcaster
                .configure_journal(self.session_id.clone(), &self.session_manager)?;
        }
        self.ephemeral = ephemeral;
        Ok(())
    }

    pub fn execute_shell(
        &self,
        command: &str,
        timeout: std::time::Duration,
    ) -> Result<serde_json::Value> {
        Self::execute_shell_at(
            &self.cwd,
            command,
            timeout,
            &self.shell_cancel_generation,
            self.shell_cancel_generation
                .load(std::sync::atomic::Ordering::SeqCst),
        )
    }

    pub(crate) fn execute_shell_at(
        cwd: &str,
        command: &str,
        timeout: std::time::Duration,
        cancellation: &std::sync::atomic::AtomicU64,
        generation: u64,
    ) -> Result<serde_json::Value> {
        fn read_bounded(mut stream: impl std::io::Read) -> Vec<u8> {
            let mut bytes = Vec::new();
            let mut chunk = [0; 8192];
            while let Ok(n) = stream.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let keep = n.min(500_000usize.saturating_sub(bytes.len()));
                bytes.extend_from_slice(&chunk[..keep]);
            }
            bytes
        }

        // Same platform-shell contract as the shell tool (bash -c on Unix,
        // the PowerShell wrapper on Windows) so exit codes are reliable.
        let mut process = crate::sandbox::backend::PreparedShell::plain(command)
            .into_command()?
            .into_std();
        process
            .current_dir(cwd)
            .env("PWD", cwd)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process.spawn()?;
        #[cfg(unix)]
        let process_group = child.id() as i32;
        #[cfg(windows)]
        let job = crate::sandbox::windows::Job::create().ok().and_then(|job| {
            job.assign(child.id()).ok()?;
            Some(job)
        });
        let stdout = child
            .stdout
            .take()
            .map(|stream| std::thread::spawn(move || read_bounded(stream)));
        let stderr = child
            .stderr
            .take()
            .map(|stream| std::thread::spawn(move || read_bounded(stream)));
        let started = std::time::Instant::now();
        let mut status = None;
        let status = loop {
            let cancelled = cancellation.load(std::sync::atomic::Ordering::SeqCst) != generation;
            if cancelled || started.elapsed() >= timeout {
                #[cfg(unix)]
                // SAFETY: the child was created as leader of this process group.
                unsafe {
                    libc::killpg(process_group, libc::SIGKILL);
                }
                #[cfg(windows)]
                if let Some(job) = &job {
                    job.terminate();
                }
                let _ = child.kill();
                let _ = child.wait();
                // Never wait for EOF from a descendant that escaped the process group.
                if cancelled {
                    anyhow::bail!("shell command cancelled");
                }
                anyhow::bail!(
                    "shell command timed out after {} seconds",
                    timeout.as_secs_f64()
                );
            }
            if status.is_none() {
                status = child.try_wait()?;
            }
            if stdout.as_ref().is_none_or(|r| r.is_finished())
                && stderr.as_ref().is_none_or(|r| r.is_finished())
            {
                if let Some(status) = status {
                    break status;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        let stdout = stdout
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let stderr = stderr
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout);
        let stderr = String::from_utf8_lossy(&stderr);
        Ok(serde_json::json!({
            "output": format!(
                "{}{}",
                stdout,
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", stderr)
                }
            ),
            "exitCode": status.code().unwrap_or(-1),
        }))
    }

    pub fn get_session_stats(&self) -> serde_json::Value {
        use std::sync::atomic::Ordering;
        let msgs = self.messages.read();
        let input = self.tokens_in.load(Ordering::Relaxed);
        let output = self.tokens_out.load(Ordering::Relaxed);
        let cache_read = self.tokens_cache_r.load(Ordering::Relaxed);
        let cache_write = self.tokens_cache_w.load(Ordering::Relaxed);
        let amounts = self.cumulative_cost_split.lock().reported();
        let mut stats = serde_json::json!({
            "sessionFile": self.session_manager.database_path(),
            "sessionId": self.session_id(),
            "userMessages": msgs.iter().filter(|m| m.role == "user").count(),
            "assistantMessages": msgs.iter().filter(|m| m.role == "assistant").count(),
            "toolCalls": msgs.iter().filter(|m| m.has_tool_calls()).count(),
            "toolResults": msgs.iter().filter(|m| m.role == "tool").count(),
            "totalMessages": msgs.len(),
            "tokens": {
                "input": input,
                "output": output,
                "cacheRead": cache_read,
                "cacheWrite": cache_write,
                "total": input.saturating_add(output),
                // `input` includes the cached subset, so this is
                // `cacheRead / input` — see `models::cache_hit_rate`, the single
                // definition of the ratio, rather than a second division here.
                "cacheHitRate": crate::models::cache_hit_rate(input, cache_read),
            },
            "cost": amounts.estimated_cost_cny.unwrap_or_default(),
            "estimatePartial": amounts.estimate_partial,
            "creditsPartial": amounts.credits_partial,
        });
        if let Some(estimate) = amounts.estimated_cost_cny {
            stats["estimatedCostCny"] = estimate.into();
        }
        if let Some(usd) = amounts.estimated_cost_usd {
            stats["estimatedCostUsd"] = usd.into();
        }
        if let Some(usd) = amounts.open_code_cost_usd {
            stats["openCodeCostUsd"] = usd.into();
        }
        if let Some(partial) = amounts.open_code_partial {
            stats["openCodePartial"] = partial.into();
        }
        if let Some(credits) = amounts.provider_credits {
            stats["providerCredits"] = credits.into();
        }
        if let Some(tokens) = self.tokens_reasoning.lock().total {
            stats["tokens"]["reasoningTokens"] = tokens.into();
        }
        stats
    }

    /// Operational lifecycle/event metrics for this live session. These values
    /// are intentionally monotonic for the lifetime of the session runtime
    /// (except `activeRunGauge`, which is a point-in-time gauge) and are exposed
    /// through `get_runtime_metrics` for diagnostics and acceptance tests.
    pub fn get_runtime_metrics(&self) -> serde_json::Value {
        // This extensible JSON field survives the shared typed RPC codec.
        // Unknown top-level fields of RuntimeMetrics are intentionally dropped.
        let mut journal = self.broadcaster.journal_metrics();
        journal["modelOutputProgress"] = self.broadcaster.model_output_progress();
        serde_json::json!({
            "sessionId": self.session_id(),
            "activeRunGauge": self.runtime.active_task_count(),
            "staleEpochDrops": self.runtime.stale_epoch_drop_count(),
            "persistenceDegraded": self.runtime.persistence_degraded_count(),
            "broadcastLag": self.broadcaster.lag_count(),
            "ringTruncations": self.broadcaster.truncation_count(),
            "activeRunId": self.runtime.snapshot().map(|run| run.run_id),
            "queuedRuns": self.scheduler.queued().len(),
            "queuedBytes": self.scheduler.queued_bytes(),
            "eventJournalHealthy": self.broadcaster.persistence_error().is_none(),
            "eventJournalError": self.broadcaster.persistence_error(),
            "eventJournal": journal,
        })
    }

    pub fn list_sessions(&self) -> Result<Vec<serde_json::Value>> {
        // Lightweight summaries: scans each JSONL without deserializing
        // large tool/assistant payloads, so listing stays fast even with
        // thousands of sessions on disk.
        let sessions = self.session_manager.list_summaries(&self.cwd)?;
        Ok(sessions
            .into_iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "cwd": s.cwd,
                    "model": s.model,
                    "updatedAt": s.updated_at,
                })
            })
            .collect())
    }

    pub fn switch_session(&mut self, id: &str) -> Result<()> {
        self.restore_session(id, true)
    }

    /// Price this session's journal request by request, each at the rates of the
    /// model that served it, for a session recorded before the split was
    /// accumulated live.
    ///
    /// The journal records model *changes*, not the model on each request, so
    /// requests before the first change are billed at the session's current
    /// model — the same assumption the old derive-from-totals fallback made for
    /// everything, but here it only covers the span before the first switch.
    /// Requests served by a model with no prices on file contribute nothing.
    fn replay_cost_split(&self, id: &str) -> crate::models::CostSplit {
        let mut split = crate::models::CostSplit::default();
        let Ok(payloads) = self.session_manager.pricing_event_payloads(id) else {
            return split;
        };
        let registry = self.model_registry.read();
        let mut model_ref = self.model.clone();
        for payload in payloads {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(&payload) else {
                continue;
            };
            // `data` is a JSON string on the wire and an object in older rows.
            let data = match event.get("data") {
                Some(serde_json::Value::String(text)) => serde_json::from_str(text).ok(),
                Some(value) => Some(value.clone()),
                None => None,
            };
            let Some(data) = data else { continue };
            match event.get("event_type").and_then(|v| v.as_str()) {
                Some("model_changed") => {
                    if let Some(next) = data.get("model").and_then(|v| v.as_str()) {
                        model_ref = next.to_string();
                    }
                }
                Some("usage") => {
                    let Some(usage) = data.get("usage") else {
                        continue;
                    };
                    let served = data
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|id| !id.is_empty())
                        .unwrap_or(&model_ref);
                    let Some(model) = registry.resolve(served) else {
                        continue;
                    };
                    let count = |key: &str| usage.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
                    let parts = crate::agent::Pricing::new(served, Some(&model)).parts(
                        &crate::types::Usage {
                            prompt_tokens: count("prompt_tokens"),
                            completion_tokens: count("completion_tokens"),
                            cache_read_tokens: Some(count("cache_read_tokens")),
                            cache_write_tokens: Some(count("cache_write_tokens")),
                            provider_metadata: usage
                                .get("provider_metadata")
                                .and_then(|v| serde_json::from_value(v.clone()).ok()),
                            ..Default::default()
                        },
                    );
                    if parts.iter().any(|amount| *amount > 0.0) {
                        split.add(parts);
                    }
                }
                _ => {}
            }
        }
        split
    }

    pub(crate) fn switch_session_metadata(&mut self, id: &str) -> Result<()> {
        self.restore_session(id, false)
    }

    /// Load and project cold history without holding the command lock. Only
    /// publication takes the write guard; another prompt can then reuse it.
    pub(crate) fn ensure_history_loaded_unlocked(
        session: &Arc<parking_lot::RwLock<Self>>,
    ) -> Result<()> {
        let loading = session.read().history_loading.clone();
        let _loading = loading.lock();
        loop {
            let (manager, id, model, supports_images) = {
                let current = session.read();
                if current.history_loaded {
                    return Ok(());
                }
                let supports_images = current
                    .model_registry
                    .read()
                    .request_model_input_modalities(&current.model);
                (
                    current.session_manager.clone(),
                    current.session_id.clone(),
                    current.model.clone(),
                    supports_images,
                )
            };
            let started = std::time::Instant::now();
            let loaded = manager.load(&id)?;
            let messages =
                crate::session::entries_to_agent_messages(&loaded.entries, supports_images);
            let checkpoint = crate::session::latest_context_checkpoint(&loaded.entries);
            let mut current = session.write();
            if current.history_loaded {
                return Ok(());
            }
            anyhow::ensure!(
                !current
                    .history_reset_in_progress
                    .load(std::sync::atomic::Ordering::Acquire),
                "session history reset is in progress"
            );
            if current.session_id != id || current.model != model {
                continue;
            }
            *current.messages.write() = messages;
            *current.active_checkpoint.lock() = checkpoint;
            current.history_loaded = true;
            current
                .checkpoint_loaded
                .store(true, std::sync::atomic::Ordering::Release);
            tracing::debug!(
                event = "session_context_loaded",
                session_id = id,
                entries = loaded.entries.len(),
                elapsed_ms = started.elapsed().as_millis() as u64
            );
            return Ok(());
        }
    }

    pub(crate) fn ensure_history_loaded(&mut self) -> Result<()> {
        if !self.history_loaded {
            self.load_history()?;
        }
        Ok(())
    }

    /// Recover the latest checkpoint once per cold handle. Normal prompts arrive
    /// with history already loaded (command admission calls
    /// `ensure_history_loaded` first), so this is a no-op on the hot path and a
    /// one-time fallback for direct/scheduled paths.
    pub(crate) fn ensure_checkpoint_loaded(&mut self) -> Result<()> {
        if self
            .checkpoint_loaded
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(());
        }
        let session = self.session_manager.load(&self.session_id)?;
        *self.active_checkpoint.lock() =
            crate::session::latest_context_checkpoint(&session.entries);
        self.checkpoint_loaded
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(crate) fn mark_history_stale(&mut self) {
        self.history_loaded = false;
        self.checkpoint_loaded
            .store(false, std::sync::atomic::Ordering::Release);
    }

    /// Drop the cached full transcript and settled-run replay after a session
    /// has been idle. Every command that needs model context calls
    /// `ensure_history_loaded` first, so this only releases the duplicate
    /// working copies; disk remains authoritative. Active runs, queued inputs,
    /// live subscribers and ephemeral sessions keep their history and replay.
    pub(crate) fn release_idle_history_if_unused(&mut self) -> bool {
        if self.ephemeral
            || !self.history_loaded
            || self.runtime.snapshot().is_some()
            || self.runtime.has_owned_task()
            || self.scheduler.active().is_some()
            || !self.scheduler.queued().is_empty()
            || self.broadcaster.has_subscribers()
        {
            return false;
        }
        self.messages.write().clear();
        self.mark_history_stale();
        *self.active_checkpoint.lock() = None;
        // The broadcaster keeps the last settled run's replay ring and folded
        // projection per resident session (bounded per run, but not per
        // number of sessions). Idle release is the fence for that memory too:
        // historical runs are read from the journal/snapshot cache on demand.
        self.broadcaster.forget_idle_replay();
        true
    }

    /// Load this session's durable history into the in-memory message list,
    /// whether or not this handle thinks it already has it.
    ///
    /// A continuation needs this unconditionally: what it continues is the
    /// journal on disk, and a handle that was minted for the session (rather
    /// than hydrated through `switch_session`) holds an empty list while
    /// claiming to be loaded. Continuing that would send the model a
    /// conversation with no history — the interrupted turn included.
    pub(crate) fn load_history(&mut self) -> Result<()> {
        let session = self.session_manager.load(&self.session_id)?;
        let supports_images = self
            .model_registry
            .read()
            .request_model_input_modalities(&self.model);
        *self.messages.write() =
            crate::session::entries_to_agent_messages(&session.entries, supports_images);
        *self.active_checkpoint.lock() =
            crate::session::latest_context_checkpoint(&session.entries);
        self.history_loaded = true;
        self.checkpoint_loaded
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn restore_session(&mut self, id: &str, load_history: bool) -> Result<()> {
        if self.session_manager.contains(id)? {
            let session = if load_history {
                self.session_manager.load(id)?
            } else {
                self.session_manager.load_metadata(id)?
            };
            let effective_model = if session.model.is_empty() {
                self.model.clone()
            } else {
                session.model.clone()
            };
            let legacy_level = if session.model.is_empty() {
                None
            } else {
                self.model_registry
                    .read()
                    .resolve(&session.model)
                    .and_then(|model| legacy_agy_level(&model, &session.model))
            };
            let supports_images = self
                .model_registry
                .read()
                .request_model_input_modalities(&effective_model);
            let msgs = if load_history {
                crate::session::entries_to_agent_messages(&session.entries, supports_images)
            } else {
                Vec::new()
            };
            if !session.model.is_empty() {
                self.model = session.model.clone();

                // Restore the saved model and client before the next prompt.
                // Report persistence failure so an explicit /model can retry.
                let _ = self.set_model(&self.model.clone()).inspect_err(|e| {
                    tracing::warn!(
                        "[session] could not sync agent loop model during hydration: {e}"
                    );
                });
            }

            // Restore session name from label entries (via load_path) or session_info
            if !session.name.is_empty() {
                self.session_name = session.name.clone();
            }
            self.parent_session_id = session.parent_session_id.clone();
            // Cleared before the guarded restore below, because the append is
            // not a presence-guarded key like the others: one live
            // ServerSession is switched between different sessions (`future run
            // --session <other>`), so a previous session's text surviving here
            // would run the other conversation under these rules. Empty is the
            // correct value for a record with no session_info entry at all, and
            // for one whose entry predates the field.
            self.append_system_prompt = String::new();
            self.custom_system_prompt = String::new();
            // Computer Use is opted in per conversation and off when absent,
            // including for older records. Reset both the field and the live
            // handler gate before restoring this session's saved choice.
            self.computer_use_enabled = false;
            self.multi_agent_enabled = false;
            self.cua_program.set_enabled(false);
            // Do not leak a previous session's total into a legacy record.
            let info = session.get_session_info();
            *self.cumulative_cost_split.lock() = Default::default();
            *self.cumulative_cost.lock() = 0.;
            for counter in [
                &self.tokens_in,
                &self.tokens_out,
                &self.tokens_cache_r,
                &self.tokens_cache_w,
                &self.last_prompt_tokens,
            ] {
                counter.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            self.tokens_reasoning.lock().total = info.and_then(|v| v["tokens_reasoning"].as_i64());
            // Restore metadata from session_info entry
            if let Some(info) = info {
                if let Some(v) = info.get("system_prompt").and_then(|v| v.as_str()) {
                    self.custom_system_prompt = v.to_string();
                }
                if let Some(tl) = info.get("thinking_level").and_then(|v| v.as_str()) {
                    // A level stored before the model's vocabulary changed (or
                    // stored by another client for another model) is snapped
                    // here, so a hydrated session never runs at a level its own
                    // model does not offer.
                    self.thinking_level = self.normalize_thinking_level(tl);
                }
                if let Some(level) = legacy_level {
                    // The combined variant reference remains authoritative when
                    // the stored level predates the split or was written by an
                    // older client as the implicit `default`.
                    self.set_thinking_level(&level);
                }
                // NOTE: no session_name fallback here — load_path derives
                // session.name from this same last session_info entry, so
                // whenever info carries a name the restore above already
                // applied it (the old inner fallback arm was unreachable).
                if let Some(v) = info.get("auto_compaction").and_then(|v| v.as_bool()) {
                    self.auto_compaction = v;
                }
                self.multi_agent_enabled = info
                    .get("multi_agent_enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(v) = info.get("computer_use_enabled").and_then(|v| v.as_bool()) {
                    self.computer_use_enabled = v;
                    self.cua_program.set_enabled(v);
                }
                // Restore the persistent system-prompt append segment.
                if let Some(v) = info.get("append_system_prompt").and_then(|v| v.as_str()) {
                    self.append_system_prompt = v.to_string();
                }
                if let Some(value) = info.get("created_by").and_then(|value| value.as_str()) {
                    self.created_by = value.to_string();
                }
                if let Some(value) = info.get("creator_id").and_then(|value| value.as_str()) {
                    self.creator_id = value.to_string();
                }
                if let Some(value) = info.get("source_meta") {
                    self.source_meta = value.clone();
                }
                // Restore cwd from session_info (previously lost after agent restart)
                if let Some(saved_cwd) = info.get("cwd").and_then(|v| v.as_str()) {
                    self.cwd = saved_cwd.to_string();
                }
                // Only a fresh control-plane handle needs policy restoration.
                // Loading history into a live session must not reset its gate.
                if !load_history {
                    super::council::restore_access(self, info.get("council_access"));
                }
                use std::sync::atomic::Ordering;
                let restore_i64 = |key: &str, target: &std::sync::atomic::AtomicI64| {
                    if let Some(v) = info.get(key).and_then(|v| v.as_i64()) {
                        target.store(v, Ordering::Relaxed);
                    }
                };
                restore_i64("tokens_in", &self.tokens_in);
                restore_i64("tokens_out", &self.tokens_out);
                restore_i64("tokens_cache_r", &self.tokens_cache_r);
                restore_i64("tokens_cache_w", &self.tokens_cache_w);
                restore_i64("last_prompt_tokens", &self.last_prompt_tokens);
                if let Some(anchor) = info
                    .get("prompt_anchor")
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                {
                    *self.prompt_anchor.lock() = Some(anchor);
                }
                if let Some(cost) = info.get("total_cost").and_then(|v| v.as_f64()) {
                    *self.cumulative_cost.lock() = cost;
                }
                match (
                    info.get("cost_split"),
                    info.get("cost_split_complete").and_then(|v| v.as_bool()),
                ) {
                    // Accumulated from the session's first request, so it covers
                    // the whole history: authoritative.
                    (Some(parts), Some(true)) => {
                        if let Ok(mut split) =
                            serde_json::from_value::<crate::models::CostSplit>(parts.clone())
                        {
                            if parts["amounts"].get("openCodePartial").is_none() {
                                if let Ok((usd, Some(partial))) =
                                    self.session_manager.open_code_history(id)
                                {
                                    let mut amounts = split.reported();
                                    amounts.open_code_cost_usd = usd;
                                    amounts.open_code_partial = Some(partial);
                                    split.amounts = Some(amounts);
                                }
                            }
                            *self.cumulative_cost_split.lock() = split;
                            self.cost_split_complete
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    // Either no split at all (recorded before the split was
                    // accumulated per request) or one that began mid-session and
                    // therefore understates it. Price the journal instead of
                    // deriving the split from this session's totals at whatever
                    // model is current now: a session that switched models would
                    // have its whole history billed at the wrong rates, which is
                    // exactly the mismatch this split exists to avoid.
                    _ => {
                        let split = self.replay_cost_split(id);
                        *self.cumulative_cost_split.lock() = split;
                        self.cost_split_complete
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        // Cache it so the replay happens once per session, not on
                        // every load. Later runs write it back with the rest of
                        // the counters (see the run-end `session_info`).
                        let _ = self
                            .persistence
                            .update_info_fields(
                                serde_json::json!({
                                    "cost_split": split,
                                    "cost_split_complete": true,
                                })
                                .as_object()
                                .cloned()
                                .unwrap_or_default(),
                            )
                            .inspect_err(|error| {
                                tracing::warn!(
                                    "[session] could not persist the replayed cost split: {error}"
                                );
                            });
                    }
                }
                // Do not claim full coverage after extending an unpriced legacy session.
                if self.tokens_in.load(Ordering::Relaxed) > 0
                    || self.tokens_out.load(Ordering::Relaxed) > 0
                {
                    let mut split = self.cumulative_cost_split.lock();
                    if split.amounts.is_none() {
                        split.amounts = Some(crate::models::SessionAmounts {
                            credits_partial: true,
                            estimate_partial: true,
                            ..split.reported()
                        });
                    }
                }
            }
            *self.messages.write() = msgs;
            self.history_loaded = load_history;
            if load_history {
                *self.active_checkpoint.lock() =
                    crate::session::latest_context_checkpoint(&session.entries);
                self.checkpoint_loaded
                    .store(true, std::sync::atomic::Ordering::Release);
            } else {
                *self.active_checkpoint.lock() = None;
                self.checkpoint_loaded
                    .store(false, std::sync::atomic::Ordering::Release);
            }
            self.session_id = id.to_string();
            self.scheduler = Arc::new(crate::runtime::InMemoryRunQueue::with_limits_and_global(
                id,
                if load_history {
                    crate::session::next_run_sequence(&session.entries)
                } else {
                    self.session_manager.next_sequence(id)?
                },
                crate::runtime::DEFAULT_SESSION_QUEUE_CAPACITY,
                crate::runtime::DEFAULT_SESSION_QUEUE_BYTES,
                crate::runtime::DEFAULT_REQUEST_BYTES,
                256,
                self.queue_budget.clone(),
            ));
        }
        Ok(())
    }

    pub fn delete_session(&self, _id: &str) -> Result<()> {
        Ok(())
    }

    pub fn fork(&mut self, _entry_id: &str) -> Result<()> {
        Ok(())
    }

    pub fn set_cwd(&mut self, cwd: &str) {
        self.approval_gate.invalidate();
        self.cwd = cwd.to_string();
        self.cua_program.set_cwd(cwd);
    }

    pub fn set_permission_level(&mut self, level: &str) {
        self.approval_gate.invalidate();
        self.permission_level = level.to_string();
    }

    pub fn set_sandbox_policy(&mut self, policy: crate::sandbox::SandboxPolicy) {
        self.approval_gate.invalidate();
        self.apply_sandbox_policy(policy);
    }

    pub(super) fn apply_sandbox_policy(&mut self, policy: crate::sandbox::SandboxPolicy) {
        self.computer_use_full_access.store(
            super::session_prompt::computer_use_full_access_policy(Some(&policy)),
            std::sync::atomic::Ordering::Relaxed,
        );
        self.sandbox_policy = Some(policy);
    }

    /// Inject a same-run "allow in this workspace/chat" rule (from the GUI, in
    /// tandem with writing the rule file). Takes effect for the live run's
    /// subsequent tool calls; the file carries it to future runs.
    pub fn add_session_rule(&self, raw_pattern: &str, access: &str) {
        self.approval_gate.invalidate();
        crate::sandbox::rules::push_session_allow(
            &self.session_rules,
            std::path::Path::new(&self.cwd),
            raw_pattern,
            crate::sandbox::rules::Access::parse(access),
        );
    }

    pub fn get_permission_level(&self) -> &str {
        &self.permission_level
    }

    pub fn get_last_assistant_text(&self) -> String {
        let msgs = self.messages.read();
        let mut prior = msgs.iter().rev();
        let Some(last) = prior.find(|message| message.role == "assistant") else {
            return String::new();
        };
        let mut parts = vec![last.text()];
        let mut current = last;
        while let Some(prefix) = current
            .metadata
            .as_ref()
            .and_then(|meta| meta.get(AgentMessage::FUSION_REPORT_PREFIX_KEY))
            .and_then(serde_json::Value::as_str)
        {
            let Some(message) = prior
                .by_ref()
                .take_while(|message| message.role != "user")
                .find(|message| {
                    message.role == "assistant" && message.journal_entry_id() == Some(prefix)
                })
            else {
                break;
            };
            parts.push(message.text());
            current = message;
        }
        parts.reverse();
        parts.concat()
    }

    /// The name of the last tool this session ran, as a one-word clue for
    /// readers of a run that ended without an answer: a caller that deletes the
    /// conversation after settling keeps this, not the transcript.
    pub fn last_tool_name(&self) -> Option<String> {
        let msgs = self.messages.read();
        msgs.iter()
            .rfind(|m| m.role == "tool" && !m.name.trim().is_empty())
            .map(|m| m.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::Loop,
        llm::schema::{FinishReason, ModelRequest, ModelStreamEvent},
        types::LLMProvider,
    };
    use tokio::sync::mpsc;
    use tokio::sync::Notify;
    use tokio_stream::wrappers::ReceiverStream;

    struct EmptyProvider;

    #[async_trait::async_trait]
    impl LLMProvider for EmptyProvider {
        async fn stream_model(
            &self,
            _request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            let (_tx, rx) = mpsc::channel(1);
            Ok(ReceiverStream::new(rx))
        }
    }

    struct SummaryProvider;

    #[async_trait::async_trait]
    impl LLMProvider for SummaryProvider {
        async fn stream_model(
            &self,
            _request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            let (tx, rx) = mpsc::channel(2);
            tokio::spawn(async move {
                let _ = tx
                    .send(ModelStreamEvent::TextDelta {
                        id: "summary".into(),
                        text: "## Objective\n- retain the task\n\n## Important Details\n- preserve data\n\n## Work State\n### Completed\n- earlier work\n\n### Active\n- model switch\n\n### Blocked\n- (none)\n\n## Next Move\n1. continue\n\n## Relevant Files\n- (none)".into(),
                    })
                    .await;
                let _ = tx
                    .send(ModelStreamEvent::Finish {
                        reason: FinishReason::Stop,
                        usage: None,
                    })
                    .await;
            });
            Ok(ReceiverStream::new(rx))
        }
    }

    /// Records every summary request's system prompt, so a test can compare the
    /// request against the prompt a real turn sends.
    struct PromptCapturingSummaryProvider(Arc<parking_lot::Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl LLMProvider for PromptCapturingSummaryProvider {
        async fn stream_model(
            &self,
            request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            self.0.lock().push(request.system_prompt.clone());
            SummaryProvider.stream_model(request).await
        }
    }

    struct CountingSummaryProvider(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl LLMProvider for CountingSummaryProvider {
        async fn stream_model(
            &self,
            request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            SummaryProvider.stream_model(request).await
        }
    }

    struct UsageSummaryProvider(FinishReason);

    /// Reports real token usage but, like an unpriced gateway, no authoritative
    /// `credit_cost` — the session must price the request from the model's own
    /// rates instead of recording a free call.
    struct EstimatedCostSummaryProvider;

    /// `UsageSummaryProvider` that also counts how many times the model was
    /// asked, so a refusal can be shown to happen before a second charge.
    struct CountingUsageSummaryProvider(Arc<std::sync::atomic::AtomicUsize>);

    #[async_trait::async_trait]
    impl LLMProvider for CountingUsageSummaryProvider {
        async fn stream_model(
            &self,
            request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            UsageSummaryProvider(FinishReason::Stop)
                .stream_model(request)
                .await
        }
    }

    #[async_trait::async_trait]
    impl LLMProvider for EstimatedCostSummaryProvider {
        async fn stream_model(
            &self,
            request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            use tokio_stream::StreamExt;
            let events = SummaryProvider
                .stream_model(request)
                .await?
                .collect::<Vec<_>>()
                .await;
            let (tx, rx) = mpsc::channel(events.len() + 1);
            let usage = crate::types::Usage {
                prompt_tokens: 100,
                completion_tokens: 20,
                cache_read_tokens: Some(80),
                cache_write_tokens: Some(10),
                credit_cost: None,
                ..Default::default()
            };
            for event in events {
                let event = match event {
                    ModelStreamEvent::Finish { .. } => ModelStreamEvent::Finish {
                        reason: FinishReason::Stop,
                        usage: Some(usage.clone()),
                    },
                    event => event,
                };
                tx.try_send(event).unwrap();
            }
            Ok(ReceiverStream::new(rx))
        }
    }

    #[async_trait::async_trait]
    impl LLMProvider for UsageSummaryProvider {
        async fn stream_model(
            &self,
            request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            use tokio_stream::StreamExt;
            let events = SummaryProvider
                .stream_model(request)
                .await?
                .collect::<Vec<_>>()
                .await;
            let (tx, rx) = mpsc::channel(events.len() + 1);
            let usage = crate::types::Usage {
                prompt_tokens: 100,
                completion_tokens: 20,
                cache_read_tokens: Some(80),
                cache_write_tokens: Some(10),
                reasoning_tokens: Some(7),
                credit_cost: Some(0.125),
                ..Default::default()
            };
            for event in events {
                let event = match event {
                    ModelStreamEvent::Finish { .. } => ModelStreamEvent::Finish {
                        reason: self.0.clone(),
                        usage: Some(usage.clone()),
                    },
                    event => event,
                };
                tx.try_send(event).unwrap();
            }
            // A trailing usage frame must not double-charge the attempt.
            tx.try_send(ModelStreamEvent::Usage(usage)).unwrap();
            Ok(ReceiverStream::new(rx))
        }
    }

    struct FailingProvider;

    #[async_trait::async_trait]
    impl LLMProvider for FailingProvider {
        async fn stream_model(
            &self,
            _request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            Err(anyhow::anyhow!("compaction provider failed"))
        }
    }

    struct BlockingProvider {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl LLMProvider for BlockingProvider {
        async fn stream_model(
            &self,
            _request: ModelRequest,
        ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
            let (tx, rx) = mpsc::channel(2);
            self.started.notify_one();
            let release = self.release.clone();
            tokio::spawn(async move {
                release.notified().await;
                let _ = tx
                    .send(ModelStreamEvent::Finish {
                        reason: FinishReason::Stop,
                        usage: None,
                    })
                    .await;
            });
            Ok(ReceiverStream::new(rx))
        }
    }

    fn test_workspace() -> String {
        crate::test_support::unique_temp_path("session-default-permission")
            .to_string_lossy()
            .to_string()
    }

    /// Unique, isolated session directory for a test session. Each call gets
    /// its own temp dir (timestamp + random hex) so parallel tests never share
    /// a JSONL file, and nothing is written to the real
    /// `~/.future/agent/sessions` store (which `Manager::default_for` targets,
    /// since `default_session_dir` ignores its cwd argument).
    fn test_session_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "futureos-sess-test-{}",
            crate::utils::generate_id()
        ))
    }

    #[test]
    fn new_sessions_default_to_all_permission() {
        let cwd = test_workspace();
        let session = ServerSession::new(
            "session_test".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );

        assert_eq!(session.get_permission_level(), "all");
    }

    // ─── Helper to build a test session ─────────────────────────────────────

    fn make_test_session(id: &str) -> ServerSession {
        make_test_session_with_format(id, false)
    }

    fn make_legacy_test_session(id: &str) -> ServerSession {
        make_test_session_with_format(id, true)
    }

    fn make_test_session_with_format(id: &str, legacy: bool) -> ServerSession {
        let cwd = test_workspace();
        let manager = Arc::new(Manager::new(test_session_dir()));
        if legacy {
            manager.storage().unwrap().bind_legacy_events(id).unwrap();
        }
        let constructor = if legacy {
            ServerSession::legacy_fixture
        } else {
            ServerSession::new_with_queue_budget
        };
        constructor(
            id.to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            manager,
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
            Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
        )
    }

    fn make_persistent_test_session(id: &str) -> ServerSession {
        make_persistent_test_session_with_format(id, false)
    }

    fn make_persistent_test_session_with_format(id: &str, legacy: bool) -> ServerSession {
        let cwd = test_workspace();
        let session_dir = std::path::Path::new(&cwd).join("sessions");
        let manager = Arc::new(Manager::new(session_dir));
        if legacy {
            manager.storage().unwrap().bind_legacy_events(id).unwrap();
        }
        let constructor = if legacy {
            ServerSession::legacy_fixture
        } else {
            ServerSession::new_with_queue_budget
        };
        constructor(
            id.to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            manager,
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
            Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
        )
    }

    // ─── default_workspace ──────────────────────────────────────────────────

    /// A compaction signal belongs to the session scope when the compaction has
    /// no run (standalone) and to the run scope when it happens inside one:
    /// only the run-stamped form carries `run_id`/`idx`, and the session form
    /// clears them so a client cannot mistake it for a run event. An event the
    /// projector has no wire form for is dropped instead of being published as
    /// an empty frame.
    #[test]
    fn compaction_events_are_published_to_the_scope_their_phase_belongs_to() {
        use crate::compaction::CompactionPhase;

        let session = make_test_session("compaction-broadcast");
        let mut subscriber = session.broadcaster.subscribe();

        session.broadcast_compaction_event(
            CompactionPhase::Standalone,
            crate::agent::RunEvent::CompactionStarted {
                operation_id: "op-session".into(),
                trigger: crate::compaction::CompactionTrigger::Manual,
                phase: CompactionPhase::Standalone,
            },
        );
        let event = subscriber
            .try_recv()
            .expect("a standalone compaction is published");
        assert_eq!(event.event_type, "compaction_started");
        assert_eq!(event.idx, -1, "the session scope has no run index");
        assert!(event.run_id.is_empty(), "{}", event.run_id);

        session.broadcast_compaction_event(
            CompactionPhase::PreTurn,
            crate::agent::RunEvent::CompactionStarted {
                operation_id: "op-run".into(),
                trigger: crate::compaction::CompactionTrigger::Automatic,
                phase: CompactionPhase::PreTurn,
            },
        );
        let event = subscriber
            .try_recv()
            .expect("an in-run compaction is published");
        assert_eq!(event.event_type, "compaction_started");
        assert!(
            event.idx >= 0,
            "an in-run compaction keeps the run stamp: idx {}",
            event.idx
        );

        // `text_start` has no wire form: it must not reach subscribers at all.
        session.broadcast_compaction_event(
            CompactionPhase::Standalone,
            crate::agent::RunEvent::Model(ModelStreamEvent::TextStart { id: "t".into() }),
        );
        assert!(
            subscriber.try_recv().is_err(),
            "an event without a wire projection must not be published"
        );
    }

    #[test]
    fn default_workspace_is_not_empty() {
        let ws = default_workspace();
        assert!(!ws.is_empty());
        assert!(ws.contains(".future"));
    }

    // ─── ServerSession basics ───────────────────────────────────────────────

    #[test]
    fn session_id_returns_id() {
        let session = make_test_session("test_123");
        assert_eq!(session.session_id(), "test_123");
    }

    #[test]
    fn session_name_set_and_get() {
        let mut session = make_test_session("s1");
        assert_eq!(session.session_name(), "");
        session.set_session_name("My Session");
        assert_eq!(session.session_name(), "My Session");
    }

    #[test]
    fn default_thinking_level_is_default() {
        let session = make_test_session("s1");
        assert_eq!(session.thinking_level, DEFAULT_THINKING_LEVEL);
        assert_eq!(session.thinking_level, "default");
    }

    #[test]
    fn default_auto_compaction_is_true() {
        let session = make_test_session("s1");
        assert!(session.auto_compaction);
    }

    #[test]
    fn default_auto_retry_is_true() {
        let session = make_test_session("s1");
        assert!(session.auto_retry);
    }

    #[test]
    fn default_ephemeral_is_false() {
        let session = make_test_session("s1");
        assert!(!session.ephemeral);
    }

    #[test]
    fn default_is_streaming_is_false() {
        let session = make_test_session("s1");
        assert!(!session
            .is_streaming
            .load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn default_messages_empty() {
        let session = make_test_session("s1");
        let msgs = session.get_messages();
        assert!(msgs.is_empty());
    }

    #[test]
    fn default_created_by_is_empty() {
        let session = make_test_session("s1");
        assert!(session.created_by.is_empty());
    }

    #[test]
    fn default_parent_session_id_is_empty() {
        let session = make_test_session("s1");
        assert!(session.parent_session_id.is_empty());
    }

    #[test]
    fn default_source_meta_is_null() {
        let session = make_test_session("s1");
        assert_eq!(session.source_meta, serde_json::Value::Null);
    }

    #[test]
    fn default_sandbox_policy_is_none() {
        let session = make_test_session("s1");
        assert!(session.sandbox_policy.is_none());
    }

    // ─── Setters ────────────────────────────────────────────────────────────

    #[test]
    fn set_ephemeral() {
        let mut session = make_test_session("s1");
        session.set_ephemeral(true).unwrap();
        assert!(session.ephemeral);
        session.set_ephemeral(false).unwrap();
        assert!(!session.ephemeral);
    }

    #[test]
    fn persistence_mode_does_not_change_after_prompt_admission() {
        let mut session = make_test_session("mode-boundary");
        session.runtime.begin(Some("run"), Some("request")).unwrap();
        assert!(session.set_ephemeral(true).is_err());
        assert!(!session.ephemeral);
    }

    #[test]
    fn ephemeral_event_cursors_cannot_be_reused_as_durable_cursors() {
        let mut session = make_test_session("mode-cursors");
        session.set_ephemeral(true).unwrap();
        session
            .broadcaster
            .broadcast_session(crate::rpc::SseEvent::new(
                "cwd_changed",
                serde_json::json!({"cwd":"volatile"}),
            ));
        assert!(session.set_ephemeral(false).is_err());
        assert!(session.ephemeral);
    }

    #[test]
    fn set_auto_compaction() {
        let mut session = make_test_session("s1");
        session.set_auto_compaction(false);
        assert!(!session.auto_compaction);
        session.set_auto_compaction(true);
        assert!(session.auto_compaction);
    }

    #[test]
    fn set_auto_retry() {
        let mut session = make_test_session("s1");
        session.set_auto_retry(false);
        assert!(!session.auto_retry);
    }

    #[test]
    fn set_cwd() {
        let mut session = make_test_session("s1");
        session.set_cwd("/tmp/project");
        assert_eq!(session.cwd, "/tmp/project");
    }

    #[test]
    fn set_permission_level() {
        let mut session = make_test_session("s1");
        session.set_permission_level("workspace");
        assert_eq!(session.get_permission_level(), "workspace");
        session.set_permission_level("none");
        assert_eq!(session.get_permission_level(), "none");
    }

    // ─── get_last_assistant_text ────────────────────────────────────────────

    #[test]
    fn get_last_assistant_text_empty() {
        let session = make_test_session("s1");
        assert_eq!(session.get_last_assistant_text(), "");
    }

    #[test]
    fn get_last_assistant_text_with_messages() {
        let session = make_test_session("s1");
        {
            let mut msgs = session.messages.write();
            msgs.push(crate::types::AgentMessage {
                role: "user".to_string(),
                content: vec![crate::types::ContentBlock::text("hello")],
                ..Default::default()
            });
            msgs.push(crate::types::AgentMessage {
                role: "assistant".to_string(),
                content: vec![crate::types::ContentBlock::text("world")],
                ..Default::default()
            });
        }
        assert_eq!(session.get_last_assistant_text(), "world");
    }

    #[test]
    fn get_last_assistant_text_reassembles_fusion_report_segments() {
        use crate::types::ContentBlock;

        let session = make_test_session("s1");
        let mut prefix = AgentMessage {
            role: "assistant".into(),
            content: vec![ContentBlock::text("report prefix")],
            ..Default::default()
        };
        let id = prefix.ensure_journal_entry_id();
        let mut suffix = AgentMessage {
            role: "assistant".into(),
            content: vec![ContentBlock::text(" and suffix")],
            ..Default::default()
        };
        suffix
            .metadata
            .get_or_insert_with(serde_json::Map::new)
            .insert(
                AgentMessage::FUSION_REPORT_PREFIX_KEY.into(),
                serde_json::json!(id),
            );
        *session.messages.write() = vec![
            AgentMessage {
                role: "assistant".into(),
                content: vec![ContentBlock::text("earlier tool work")],
                ..Default::default()
            },
            prefix,
            AgentMessage {
                role: "tool".into(),
                ..Default::default()
            },
            suffix,
        ];
        assert_eq!(
            session.get_last_assistant_text(),
            "report prefix and suffix"
        );
    }

    #[test]
    fn get_last_assistant_text_only_user_msgs() {
        let session = make_test_session("s1");
        {
            let mut msgs = session.messages.write();
            msgs.push(crate::types::AgentMessage {
                role: "user".to_string(),
                content: vec![crate::types::ContentBlock::text("hello")],
                ..Default::default()
            });
        }
        assert_eq!(session.get_last_assistant_text(), "");
    }

    // ─── get_session_stats ──────────────────────────────────────────────────

    #[test]
    fn mixed_billing_keeps_zero_and_partial_coverage_after_restart() {
        let mut s = make_test_session("mixed-amounts");
        let mut split = crate::models::CostSplit::default();
        split.record_request([1., 0., 0., 0.], true, Some(0.));
        assert_eq!(split.reported().provider_credits, Some(0.));
        assert!(!split.reported().credits_partial);
        let oc = crate::agent::Pricing::new("opencode-cli/opencode-go/demo", None);
        let mut usage = crate::types::Usage::default();
        oc.record_session(&mut split, &usage, [0.; 4]);
        usage.provider_metadata = Some(serde_json::Map::from_iter([(
            "opencode".into(),
            serde_json::json!({"providerCostUsd": 0.00732}),
        )]));
        oc.record_session(&mut split, &usage, [0.; 4]);
        split.record_request([0., 2., 0., 0.], true, None);
        split.record_request([0.; 4], false, Some(0.25));
        let info = serde_json::json!({"tokens_in":100, "total_cost":2.25, "cost_split":split, "cost_split_complete":true});
        let meta = future_rpc::message::session_metadata(&info);
        assert_eq!(meta["usage"]["providerCredits"], 0.25);
        assert_eq!(meta["usage"]["estimatedCostCny"], 3.);
        assert_eq!(meta["usage"]["estimatedCostUsd"], 3. / 7.);
        assert_eq!(meta["usage"]["openCodeCostUsd"], 0.00732);
        assert_eq!(meta["usage"]["openCodePartial"], true);
        assert_eq!(meta["usage"]["costCny"], 3.);
        for (id, fields) in [
            ("mixed-amounts", info),
            (
                "old-amounts",
                serde_json::json!({"tokens_in":42,"total_cost":17.}),
            ),
        ] {
            let entry = crate::session::SessionEntry::session_info(
                fields,
                s.model.clone(),
                s.thinking_level.clone(),
            );
            s.session_manager
                .save(&crate::session::Session::snapshot(
                    id.into(),
                    s.cwd.clone(),
                    s.model.clone(),
                    String::new(),
                    String::new(),
                    vec![entry],
                ))
                .unwrap();
            s.switch_session(id).unwrap();
            let stats = s.get_session_stats();
            if id == "mixed-amounts" {
                assert_eq!(stats["providerCredits"], 0.25);
                assert_eq!(stats["estimatedCostCny"], 3.);
                assert_eq!(stats["estimatedCostUsd"], 3. / 7.);
                assert_eq!(stats["openCodeCostUsd"], 0.00732);
                assert_eq!(stats["openCodePartial"], true);
                assert_eq!(stats["creditsPartial"], true);
                assert_eq!(stats["estimatePartial"], true);
            } else {
                assert!(stats.get("providerCredits").is_none());
                assert!(stats.get("estimatedCostCny").is_none());
            }
        }
    }

    #[test]
    fn session_stats_empty() {
        let session = make_test_session("s1");
        session
            .tokens_in
            .store(123, std::sync::atomic::Ordering::Relaxed);
        session
            .tokens_out
            .store(45, std::sync::atomic::Ordering::Relaxed);
        session
            .cumulative_cost_split
            .lock()
            .record_request([0.75, 0., 0., 0.], true, Some(0.));
        assert!(session.get_session_stats()["tokens"]
            .get("reasoningTokens")
            .is_none());
        session.tokens_reasoning.lock().record(0);
        let measured = session.get_session_stats();
        assert_eq!(measured["tokens"]["reasoningTokens"], 0);
        assert_eq!(measured["tokens"]["total"], 168);
        assert_eq!(measured["cost"], 0.75);
        assert_eq!(measured["providerCredits"], 0.0);
        assert_eq!(measured["estimatedCostCny"], 0.75);
        assert_eq!(
            measured["sessionFile"],
            serde_json::json!(session.session_manager.database_path())
        );
        let stats = session.get_session_stats();
        assert_eq!(stats["sessionId"], "s1");
        assert_eq!(stats["userMessages"], 0);
        assert_eq!(stats["assistantMessages"], 0);
        assert_eq!(stats["totalMessages"], 0);
    }

    /// The session's cache hit rate is reported once, computed from the totals
    /// with `prompt_tokens` as the denominator (it already includes the cached
    /// subset). Dividing by `input + cacheRead` would report this 90%-cached
    /// session as 47%.
    #[test]
    fn session_stats_reports_the_cache_hit_rate() {
        let session = make_test_session("s1");
        session
            .tokens_in
            .store(1_000, std::sync::atomic::Ordering::Relaxed);
        session
            .tokens_cache_r
            .store(900, std::sync::atomic::Ordering::Relaxed);
        let stats = session.get_session_stats();
        assert_eq!(stats["tokens"]["cacheHitRate"], serde_json::json!(0.9));

        // A session with no recorded prompt has no rate at all, which is not 0%.
        session
            .tokens_in
            .store(0, std::sync::atomic::Ordering::Relaxed);
        session
            .tokens_cache_r
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let stats = session.get_session_stats();
        assert!(stats["tokens"]["cacheHitRate"].is_null());
    }

    #[test]
    fn session_stats_with_messages() {
        let session = make_test_session("s1");
        {
            let mut msgs = session.messages.write();
            msgs.push(crate::types::AgentMessage {
                role: "user".to_string(),
                content: vec![crate::types::ContentBlock::text("q1")],
                ..Default::default()
            });
            msgs.push(crate::types::AgentMessage {
                role: "assistant".to_string(),
                content: vec![crate::types::ContentBlock::text("a1")],
                ..Default::default()
            });
            msgs.push(crate::types::AgentMessage {
                role: "user".to_string(),
                content: vec![crate::types::ContentBlock::text("q2")],
                ..Default::default()
            });
        }
        let stats = session.get_session_stats();
        assert_eq!(stats["userMessages"], 2);
        assert_eq!(stats["assistantMessages"], 1);
        assert_eq!(stats["totalMessages"], 3);
    }

    // ─── new_session clears messages ────────────────────────────────────────

    #[test]
    fn new_session_clears_messages() {
        let mut session = make_test_session("s1");
        {
            let mut msgs = session.messages.write();
            msgs.push(crate::types::AgentMessage {
                role: "user".to_string(),
                content: vec![crate::types::ContentBlock::text("hello")],
                ..Default::default()
            });
        }
        session.new_session().unwrap();
        assert!(session.get_messages().is_empty());
    }

    // ─── coverage batch 16: scheduler/set_model/switch residuals ──────────

    fn tracing_sink() -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scheduler_wake_worker_exits_when_session_is_dropped() {
        let session = Arc::new(parking_lot::RwLock::new(make_test_session("wake-drop")));
        let weak = Arc::downgrade(&session);
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(SchedulerWake::RunFinished(crate::runtime::RunLease {
            run_id: "r1".to_string(),
            epoch: 1,
            run_sequence: None,
        }))
        .unwrap();
        drop(session);
        // The queued wake is still received, but the Weak upgrade fails — the
        // worker returns instead of touching a dead session.
        scheduler_wake_worker(weak, rx).await;
    }

    #[test]
    fn on_scheduled_run_finished_logs_release_failure_for_stale_run() {
        let _sink = tracing_sink();
        let mut session = make_test_session("stale-finish");
        // Drive a replacement scheduler to active(run-a), then report a
        // DIFFERENT run as finished: the release fails and is logged.
        let queue = crate::runtime::InMemoryRunQueue::new("stale-finish", 0);
        queue
            .accept(
                "req-a",
                Some("run-a"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"text": "x"}),
            )
            .unwrap();
        queue.start_next(1).unwrap();
        session.scheduler = Arc::new(queue);
        session.on_scheduled_run_finished(&crate::runtime::RunLease {
            run_id: "run-b".to_string(),
            epoch: 1,
            run_sequence: None,
        });
        // The foreign active run is left untouched.
        assert!(session.scheduler.active().is_some());
    }

    /// After the work boundary closes, a finished scheduled run must not
    /// dequeue the next one: whatever is still queued belongs to the shutdown
    /// drain, which is the only owner allowed to start or cancel it.
    #[test]
    fn on_scheduled_run_finished_stops_dequeuing_once_work_is_closed() {
        let mut session = make_test_session("closed-work");
        let queue = crate::runtime::InMemoryRunQueue::new("closed-work", 0);
        queue
            .accept(
                "req-a",
                Some("run-a"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"bogus": true}),
            )
            .unwrap();
        session.scheduler = Arc::new(queue);
        session.service_work.close();
        session.on_scheduled_run_finished(&crate::runtime::RunLease {
            run_id: "run-a".to_string(),
            epoch: 1,
            run_sequence: None,
        });
        // Left in the queue for the drain instead of being dequeued here.
        assert_eq!(session.scheduler.queued().len(), 1);
    }

    #[test]
    fn on_scheduled_run_finished_cancels_unstartable_queued_run() {
        let _sink = tracing_sink();
        let mut session = make_test_session("bad-queued");
        let queue = crate::runtime::InMemoryRunQueue::new("bad-queued", 0);
        // A queued payload that is NOT a ScheduledPromptPayload fails to
        // deserialize inside start_next_scheduled.
        queue
            .accept(
                "req-bad",
                Some("run-bad"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"bogus": true}),
            )
            .unwrap();
        session.scheduler = Arc::new(queue);
        session.on_scheduled_run_finished(&crate::runtime::RunLease {
            run_id: "run-x".to_string(),
            epoch: 1,
            run_sequence: None,
        });
        // The unstartable run was cancelled out of the queue.
        assert!(session.scheduler.queued().is_empty());
    }

    #[test]
    fn on_scheduled_run_finished_releases_active_matching_unstartable_run() {
        let _sink = tracing_sink();
        let mut session = make_test_session("bad-active");
        let queue = crate::runtime::InMemoryRunQueue::new("bad-active", 0);
        queue
            .accept(
                "req-bad",
                Some("run-bad"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"bogus": true}),
            )
            .unwrap();
        queue.start_next(1).unwrap();
        // Forge the active+queued-same-id inconsistency the error arm
        // defends against (accept rejects duplicate run ids).
        queue.test_requeue_active_duplicate();
        session.scheduler = Arc::new(queue);
        session.on_scheduled_run_finished(&crate::runtime::RunLease {
            run_id: "run-foreign".to_string(),
            epoch: 1,
            run_sequence: None,
        });
        // The matching active lease was released, then the forged queue
        // twin was cancelled on the next loop pass.
        assert!(session.scheduler.active().is_none());
        assert!(session.scheduler.queued().is_empty());
    }

    #[test]
    fn set_model_clamps_the_level_onto_the_new_models_list() {
        let mut session = make_test_session("think-budget");
        // gpt-4o declares no thinking levels, so the stored `low` is not on its
        // effective list and the switch falls back to the provider default.
        session.set_thinking_level("low");
        session.set_model("gpt-4o").unwrap();
        assert_eq!(session.thinking_level, "default");
    }

    fn agy_test_registry() -> Arc<parking_lot::RwLock<crate::models::Registry>> {
        let model = crate::models::Model {
            id: "gemini-helium".into(),
            name: "Antigravity · Gemini Helium".into(),
            provider: crate::llm::agy::PROVIDER.into(),
            base_url: crate::llm::agy::ENDPOINT.into(),
            api: "openai-completions".into(),
            reasoning: true,
            input: vec!["text".into(), "image".into()],
            output: vec!["text".into()],
            context_window: 512_000,
            max_tokens: 65536,
            declared_output_limit: Some(65536),
            thinking_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            default_thinking_level: Some("high".into()),
            ..Default::default()
        };
        Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(vec![model], "{}"),
        ))
    }

    #[test]
    fn set_model_migrates_legacy_agy_variant_reference_to_base_and_level() {
        let mut session = make_test_session("agy-legacy-model");
        session.model_registry = agy_test_registry();
        session.set_thinking_level("medium");
        session.set_model("agy-cli/gemini-helium-xhigh").unwrap();
        assert_eq!(session.model, "agy-cli/gemini-helium");
        assert_eq!(session.thinking_level, "xhigh");
    }

    #[test]
    fn switch_session_restores_legacy_agy_variant_level() {
        let cwd = test_workspace();
        let session_dir = std::path::Path::new(&cwd).join("sessions");
        let manager = Arc::new(Manager::new(session_dir));
        let reference = "agy-cli/gemini-helium-xhigh";
        let info = crate::session::SessionEntry::session_info(
            serde_json::json!({
                "cwd": cwd,
                "model": reference,
                "thinking_level": "default",
            }),
            reference.to_string(),
            "default".to_string(),
        );
        let snapshot = crate::session::Session::snapshot(
            "agy-legacy-restore".to_string(),
            cwd.clone(),
            reference.to_string(),
            String::new(),
            String::new(),
            vec![
                info,
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        manager.save(&snapshot).unwrap();
        let mut session = ServerSession::new(
            "agy-legacy-restore".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            manager,
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            agy_test_registry(),
        );
        session.switch_session("agy-legacy-restore").unwrap();
        assert_eq!(session.model, "agy-cli/gemini-helium");
        assert_eq!(session.thinking_level, "xhigh");
    }

    #[test]
    fn set_thinking_level_logs_persist_failure() {
        let _sink = tracing_sink();
        let mut session = make_persistent_test_session("think-persist-fail");
        // The session path exists (find succeeds) but is a DIRECTORY, so the
        // metadata update fails and the error is logged, not propagated.
        session.session_manager.test_execute("UPDATE sessions SET revision=0; CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");
        session.set_thinking_level("high");
        assert_eq!(session.thinking_level, "high");
    }

    #[test]
    fn switch_session_restores_the_system_prompt_append_segment() {
        let mut session = make_persistent_test_session("append-restore");
        // The segment lives only in the persisted session_info, which is the
        // point: an agent restart must not silently drop the session's rules.
        let saved = crate::session::Session::snapshot(
            "append-restore".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"append_system_prompt": "Always answer in haiku."}),
                    "mock".to_string(),
                    String::new(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        session.session_manager.save(&saved).unwrap();
        session.switch_session("append-restore").unwrap();
        assert_eq!(session.append_system_prompt, "Always answer in haiku.");
    }

    /// A session whose record predates the field restores as "no append"
    /// rather than failing or inheriting a previous session's text.
    #[test]
    fn switch_session_leaves_the_append_empty_when_the_record_has_none() {
        let mut session = make_persistent_test_session("append-absent");
        session.set_append_system_prompt("stale from before the switch");
        let saved = crate::session::Session::snapshot(
            "append-absent".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )],
        );
        session.session_manager.save(&saved).unwrap();
        session.switch_session("append-absent").unwrap();
        assert_eq!(session.append_system_prompt, "");
    }

    /// The whole-prompt replacement is likewise persisted, and likewise cleared
    /// before the guarded restore so a switched-to session that has none does
    /// not inherit the previous one's.
    #[test]
    fn switch_session_restores_and_clears_the_system_prompt_override() {
        let mut session = make_persistent_test_session("custom-prompt-restore");
        let saved = crate::session::Session::snapshot(
            "custom-prompt-restore".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"system_prompt": "You are terse."}),
                    "mock".to_string(),
                    String::new(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        session.session_manager.save(&saved).unwrap();
        session.switch_session("custom-prompt-restore").unwrap();
        assert_eq!(session.custom_system_prompt, "You are terse.");

        // A record without the key restores as no override, not as the text
        // left over from the session switched away from.
        let plain = crate::session::Session::snapshot(
            "plain-record".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )],
        );
        session.session_manager.save(&plain).unwrap();
        session.switch_session("plain-record").unwrap();
        assert_eq!(session.custom_system_prompt, "");
    }

    #[test]
    fn switch_session_restores_name_from_session_info() {
        let mut session = make_persistent_test_session("name-restore");
        // Save a session whose name lives only in the session_info content.
        let saved = crate::session::Session::snapshot(
            "name-restore".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"session_name": "Restored Name"}),
                    "mock".to_string(),
                    String::new(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        session.session_manager.save(&saved).unwrap();
        session.switch_session("name-restore").unwrap();
        assert_eq!(session.session_name, "Restored Name");
    }

    #[test]
    fn switch_session_tolerates_legacy_file_without_session_info() {
        let _sink = tracing_sink();
        let mut session = make_persistent_test_session("legacy-no-info");
        // Legacy file: carries a model (via a model_change entry) but NO
        // session_info entry, so set_model's update_session_info persist
        // fails — the switch logs the warning and still applies the model.
        let mut model_change =
            crate::session::SessionEntry::new_user("system", serde_json::json!({"model": "mock"}));
        model_change.entry_type = crate::session::ENTRY_TYPE_MODEL_CHANGE.to_string();
        let saved = crate::session::Session::snapshot(
            "legacy-no-info".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![model_change],
        );
        session.session_manager.save(&saved).unwrap();
        session.switch_session("legacy-no-info").unwrap();
        assert_eq!(session.model, "mock");
    }

    #[test]
    fn switch_session_unknown_id_is_a_noop_ok() {
        let mut session = make_test_session("no-such-target");
        // find() returns None: the hydrate block is skipped entirely.
        session.switch_session("definitely-missing").unwrap();
        assert_eq!(session.session_id, "no-such-target");
    }

    // ─── execute_shell ──────────────────────────────────────────────────────

    #[cfg(windows)]
    #[test]
    fn shells_run_after_console_detach() {
        const CHILD: &str = "FUTURE_TEST_DETACHED_SHELL_RESULT";
        if let Some(result_path) = std::env::var_os(CHILD) {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Console::{
                AllocConsole, FreeConsole, SetStdHandle, STD_INPUT_HANDLE,
            };
            // Only this isolated process changes console state. Install a real
            // console input handle, then detach exactly as the GUI host does.
            unsafe {
                FreeConsole();
                assert_ne!(AllocConsole(), 0);
            }
            let input = std::fs::File::open("CONIN$").unwrap();
            unsafe {
                assert_ne!(SetStdHandle(STD_INPUT_HANDLE, input.as_raw_handle()), 0);
                assert_ne!(FreeConsole(), 0);
            }
            let workspace = tempfile::tempdir().unwrap();
            let cwd = workspace.path().to_string_lossy().into_owned();
            let result = ServerSession::execute_shell_at(
                &cwd,
                "Write-Output detached-rpc-ok",
                std::time::Duration::from_secs(30),
                &std::sync::atomic::AtomicU64::new(0),
                0,
            )
            .unwrap();
            assert_eq!(result["exitCode"], 0);
            assert!(result["output"]
                .as_str()
                .unwrap()
                .contains("detached-rpc-ok"));
            let output = tokio::runtime::Runtime::new().unwrap().block_on(
                crate::tools::with_workspace_scope(cwd, "all".into(), async {
                    crate::tools::shell::execute(serde_json::json!({
                        "command": "Write-Output detached-tool-ok"
                    }))
                    .await
                    .unwrap()
                }),
            );
            assert!(output.contains("detached-tool-ok"), "{output}");
            std::fs::write(result_path, "both shells passed").unwrap();
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let result_path = directory.path().join("result");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "rpc::session::tests::shells_run_after_console_detach",
                "--nocapture",
            ])
            .env(CHILD, &result_path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::fs::read_to_string(result_path).unwrap(),
            "both shells passed"
        );
    }

    #[cfg(windows)]
    #[test]
    fn execute_shell_does_not_create_a_console() {
        let workspace = tempfile::tempdir().unwrap();
        let script = crate::test_support::console_probe_command();
        let result = ServerSession::execute_shell_at(
            &workspace.path().to_string_lossy(),
            &script,
            std::time::Duration::from_secs(30),
            &std::sync::atomic::AtomicU64::new(0),
            0,
        )
        .unwrap();
        assert_eq!(result["exitCode"], 0, "{result}");
        assert!(
            result["output"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line.ends_with("FUTUREOS_PARENT_CONSOLE=0")),
            "{result}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn execute_shell_bounds_inherited_pipe_lifetime() {
        let session = make_test_session("shell-lifetime");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let started = std::time::Instant::now();
        let error = session
            .execute_shell("sleep 10 &", std::time::Duration::from_millis(100))
            .unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }

    #[test]
    #[cfg(unix)]
    fn execute_shell_snapshot_can_be_cancelled_without_session_lock() {
        let session = make_test_session("shell-cancellation");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let cancellation = session.shell_cancel_generation.clone();
        let cwd = session.cwd.clone();
        let worker = std::thread::spawn(move || {
            ServerSession::execute_shell_at(
                &cwd,
                "sleep 10",
                std::time::Duration::from_secs(20),
                &cancellation,
                0,
            )
        });
        session.abort();
        let error = worker.join().unwrap().unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    fn execute_shell_echo() {
        let session = make_test_session("s1");
        // Create the cwd directory so the shell can cd into it
        std::fs::create_dir_all(&session.cwd).unwrap();
        let result = session
            .execute_shell(
                "echo hello",
                future_rpc::command_policy::SHELL_EXECUTION_TIMEOUT,
            )
            .unwrap();
        let output = result["output"].as_str().unwrap();
        assert!(output.contains("hello"));
        assert_eq!(result["exitCode"], 0);
    }

    #[test]
    fn execute_shell_nonzero_exit() {
        let session = make_test_session("s1");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let result = session
            .execute_shell("false", future_rpc::command_policy::SHELL_EXECUTION_TIMEOUT)
            .unwrap();
        assert_eq!(result["exitCode"], 1);
    }

    /// A canceller that already bumped the generation must win over a long
    /// timeout: the child is spawned, immediately killed, and the caller gets
    /// the cancellation error rather than waiting for the command.
    #[test]
    fn execute_shell_cancellation_wins_over_a_long_timeout() {
        let session = make_test_session("shell-cancel-before-first-poll");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let cancellation = std::sync::atomic::AtomicU64::new(7);
        let started = std::time::Instant::now();
        let error = ServerSession::execute_shell_at(
            &session.cwd,
            if cfg!(windows) {
                "Start-Sleep -Seconds 60"
            } else {
                "sleep 60"
            },
            std::time::Duration::from_secs(30),
            &cancellation,
            0, // the caller's generation is stale: this run was cancelled
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "cancellation must not wait for the command to finish"
        );
    }

    /// Windows has no process-group kill; the timeout path terminates the
    /// job object instead. Non-unix CI (the authoritative platform for the
    /// Windows branch) runs this test.
    #[test]
    #[cfg(windows)]
    fn execute_shell_timeout_terminates_a_windows_child() {
        let session = make_test_session("shell-timeout-windows");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let started = std::time::Instant::now();
        // The child would run for 300 s. Returning at all — with a timeout
        // error — well inside that window is what proves the timeout branch
        // terminated it instead of waiting for the command.
        let error = session
            .execute_shell(
                "Start-Sleep -Seconds 300",
                std::time::Duration::from_millis(200),
            )
            .unwrap_err();
        assert!(error.to_string().contains("timed out after"), "{error}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(120),
            "the timeout must terminate the child, not wait for it (took {:?})",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_shell_timeout_kills_the_process_group() {
        let session = make_test_session("shell-timeout");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let marker = std::path::Path::new(&session.cwd).join("late-child-output");
        let command = format!("(sleep 0.4; printf leaked > '{}') & wait", marker.display());

        let started = std::time::Instant::now();
        let error = session
            .execute_shell(&command, std::time::Duration::from_millis(50))
            .unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));

        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!marker.exists(), "a descendant survived the shell timeout");
    }

    #[tokio::test]
    async fn active_run_uses_snapshot_and_leaves_next_run_config_writable() {
        let cwd = test_workspace();
        std::fs::create_dir_all(&cwd).unwrap();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let shared_loop = Arc::new(tokio::sync::RwLock::new(Loop::new(
            Arc::new(BlockingProvider {
                started: started.clone(),
                release: release.clone(),
            }),
            "mock",
        )));
        let mut session = ServerSession::new(
            "snapshot-run".to_string(),
            shared_loop.clone(),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        session.set_ephemeral(true).unwrap();

        let lease = session
            .prompt("hold", &[], &[], Some("run-snapshot"), None)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();

        // The active task owns an independent Loop. Updating this control
        // plane therefore succeeds immediately and applies to the next run.
        session.set_auto_retry(false);
        assert_eq!(shared_loop.try_read().unwrap().config.max_retries, 0);
        assert_eq!(session.runtime.snapshot().unwrap().run_id, lease.run_id);

        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn queued_attachment_remains_a_live_path_reference() {
        let mut session = make_test_session("attachment-reference");
        session
            .runtime
            .begin(Some("run-active"), Some("request-active"))
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("note.txt");
        let attachment = crate::types::Attachment {
            path: path.to_string_lossy().into_owned(),
            kind: "file".to_string(),
            name: "note.txt".to_string(),
            thumbnail: None,
        };
        session
            .enqueue_prompt(
                "queued",
                &[],
                std::slice::from_ref(&attachment),
                Some("run-queued"),
                "request-queued",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
        // Admission neither reads nor freezes the target. It may be created,
        // replaced, or removed while the run waits; execution resolves the
        // same path and therefore observes whichever contents are current.
        std::fs::write(&path, b"changed after ack").unwrap();
        let queued = session.scheduled_attachments("run-queued").unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].path, attachment.path);
        assert_eq!(queued[0].kind, attachment.kind);
        assert_eq!(queued[0].name, attachment.name);
        assert_eq!(
            std::fs::read(&queued[0].path).unwrap(),
            b"changed after ack"
        );
    }

    #[test]
    fn persistence_failure_pauses_dequeue_without_cancelling_queued_runs() {
        let mut session = make_test_session("scheduler-persistence-fence");
        session
            .runtime
            .begin(Some("run-active"), Some("request-active"))
            .unwrap();
        for index in 1..=2 {
            session
                .enqueue_prompt(
                    &format!("queued {index}"),
                    &[],
                    &[],
                    Some(&format!("run-{index}")),
                    &format!("request-{index}"),
                    crate::runtime::BusyPolicy::EnqueueIfBusy,
                )
                .unwrap();
        }
        session.broadcaster.fail_next_append();
        session.broadcaster.broadcast(crate::rpc::SseEvent::new(
            "text_chunk",
            serde_json::json!({"text":"fails persistence"}),
        ));

        let error = session.start_next_scheduled().unwrap_err();
        assert!(error.to_string().contains("persistence is unavailable"));
        assert_eq!(
            session
                .scheduler
                .queued()
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-2"]
        );
        assert!(session.scheduled_setting_summary("run-1").is_some());
        assert!(session.scheduled_setting_summary("run-2").is_some());

        // Also cover the completion-wake race directly: even if a run was
        // already marked scheduler-active before journal health degraded, its
        // lease must remain held and the successor must remain queued.
        let (started, ack) = session.scheduler.start_next(7).unwrap();
        session.on_scheduled_run_finished(&crate::runtime::RunLease {
            run_id: started.run_id,
            epoch: ack.run_epoch,
            run_sequence: ack.run_sequence,
        });
        assert_eq!(
            session
                .scheduler
                .active()
                .map(|(request, _)| request.run_id),
            Some("run-1".to_string())
        );
        assert_eq!(
            session
                .scheduler
                .queued()
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-2"]
        );
    }

    #[tokio::test]
    async fn in_memory_scheduler_starts_next_run_after_matching_task_exits() {
        let cwd = test_workspace();
        std::fs::create_dir_all(&cwd).unwrap();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let session = Arc::new(parking_lot::RwLock::new(ServerSession::new(
            "scheduled-runs".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(BlockingProvider {
                    started: started.clone(),
                    release: release.clone(),
                }),
                "mock",
            ))),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        )));
        session.write().set_ephemeral(true).unwrap();
        ServerSession::ensure_scheduler_worker(&session);

        let first = session
            .write()
            .enqueue_prompt(
                "first",
                &[],
                &[],
                Some("run-first"),
                "request-first",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
        assert_eq!(
            first.accepted_state,
            crate::runtime::RunAcceptedState::Running
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();

        let second = session
            .write()
            .enqueue_prompt(
                "second",
                &[],
                &[],
                Some("run-second"),
                "request-second",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
        assert_eq!(
            second.accepted_state,
            crate::runtime::RunAcceptedState::Queued
        );
        assert_eq!(second.queue_position, Some(1));
        assert_eq!(
            session
                .read()
                .scheduled_setting_summary("run-second")
                .unwrap(),
            (
                String::new(),
                DEFAULT_THINKING_LEVEL.to_string(),
                true,
                "all".to_string()
            )
        );

        // Settings changed after acceptance belong to a later submission; the
        // already queued run keeps its provider/config snapshot.
        session.write().set_thinking_level("low");
        session.write().set_auto_retry(false);
        session.write().set_permission_level("none");
        assert_eq!(
            session
                .read()
                .scheduled_setting_summary("run-second")
                .unwrap(),
            (
                String::new(),
                DEFAULT_THINKING_LEVEL.to_string(),
                true,
                "all".to_string()
            )
        );

        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        assert_eq!(
            session.read().runtime.snapshot().unwrap().run_id,
            "run-second"
        );
        assert_eq!(
            session.read().scheduler.active().unwrap().0.run_id,
            "run-second"
        );

        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let settled = {
                    let session = session.read();
                    session.runtime.snapshot().is_none()
                        && session.scheduler.active().is_none()
                        && session.scheduler.queued().is_empty()
                };
                if settled {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn model_error_commits_before_session_returns_to_idle() {
        let mut session = make_persistent_test_session("error-commit");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.set_auto_retry(false);
        session
            .prompt("persist before failing", &[], &[], Some("run-error"), None)
            .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let loaded = session.session_manager.load(&session.session_id).unwrap();
        assert!(loaded.entries.iter().any(|entry| {
            entry.entry_type == crate::session::ENTRY_TYPE_USER
                && entry
                    .content
                    .as_ref()
                    .is_some_and(|content| content.to_string().contains("persist before failing"))
        }));
        session.persistence.barrier().unwrap();

        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[tokio::test]
    async fn abort_commits_before_an_immediate_resend_can_start() {
        let cwd = test_workspace();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut session = ServerSession::new(
            "abort-commit".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(BlockingProvider {
                    started: started.clone(),
                    release: release.clone(),
                }),
                "mock",
            ))),
            Arc::new(Manager::new(std::path::Path::new(&cwd).join("sessions"))),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        std::fs::create_dir_all(&session.cwd).unwrap();
        session
            .prompt("cancel me", &[], &[], Some("run-cancel"), None)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        session.abort_run(Some("run-cancel")).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        session.persistence.barrier().unwrap();
        let loaded = session.session_manager.load(&session.session_id).unwrap();
        assert!(loaded.entries.iter().any(|entry| {
            entry.entry_type == crate::session::ENTRY_TYPE_USER
                && entry
                    .content
                    .as_ref()
                    .is_some_and(|content| content.to_string().contains("cancel me"))
        }));
        let terminal = loaded
            .entries
            .iter()
            .find(|entry| {
                entry.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL
                    && entry
                        .content
                        .as_ref()
                        .and_then(|content| content.get("run_id"))
                        .and_then(serde_json::Value::as_str)
                        == Some("run-cancel")
            })
            .expect("cancelled run must have a terminal marker");
        assert_eq!(
            terminal.content.as_ref().unwrap()["state"],
            crate::session::RUN_STATE_CANCELLED
        );
        assert_eq!(
            loaded.entries.last().map(|entry| entry.id.as_str()),
            Some(terminal.id.as_str()),
            "terminal marker must be the final durable journal record"
        );

        let next = session
            .runtime
            .begin(Some("run-after-cancel"), None)
            .unwrap();
        assert!(session.runtime.begin_finalizing(&next));
        assert!(session.runtime.finish(&next));
        release.notify_one();

        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[tokio::test]
    async fn canonical_commit_failure_keeps_run_markers_through_explicit_recovery() {
        let mut session = make_persistent_test_session("rewrite-markers");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.set_auto_retry(false);
        session.persistence.fail_next_commit();
        session
            .prompt("retain the journal", &[], &[], Some("run-healed"), None)
            .unwrap();

        // Canonical persistence keeps its committed prefix and fences the run;
        // it never silently replaces history after an uncertain commit.
        tokio::time::timeout(std::time::Duration::from_secs(120), async {
            loop {
                if session
                    .runtime
                    .snapshot()
                    .is_some_and(|run| run.phase == crate::runtime::RunPhase::PersistenceDegraded)
                    && !session.runtime.has_owned_task()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the failed run task must leave a recoverable lease");
        let recovered = session.recover_persistence_degraded().unwrap();
        assert_eq!(recovered.run_id, "run-healed");
        assert!(session.runtime.snapshot().is_none());
        let loaded = session.session_manager.load(&session.session_id).unwrap();
        assert!(loaded.entries.iter().any(|entry| entry.entry_type
            == crate::session::ENTRY_TYPE_RUN_STARTED
            && entry
                .content
                .as_ref()
                .is_some_and(|v| v["run_id"] == "run-healed")));
        let terminal = loaded.entries.last().expect("recovered terminal");
        assert_eq!(terminal.entry_type, crate::session::ENTRY_TYPE_RUN_TERMINAL);
        assert_eq!(terminal.content.as_ref().unwrap()["run_id"], "run-healed");
        assert_eq!(
            terminal.content.as_ref().unwrap()["state"],
            crate::session::RUN_STATE_INTERRUPTED_BY_RESTART
        );
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[tokio::test]
    async fn commit_failure_keeps_session_persistence_degraded() {
        let mut session = make_persistent_test_session("commit-failure");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.set_auto_retry(false);
        // The append-only run commit fails, and so does the healing full-rewrite
        // fallback — so the run cannot be persisted at all and the session must
        // stay fenced in PersistenceDegraded (no new run may start).
        session.persistence.fail_next_commit();
        session.persistence.fail_next_rewrite();
        session
            .prompt("must remain fenced", &[], &[], Some("run-degraded"), None)
            .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if session
                    .runtime
                    .snapshot()
                    .is_some_and(|run| run.phase == crate::runtime::RunPhase::PersistenceDegraded)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(session
            .prompt(
                "must be rejected",
                &[],
                &[],
                Some("run-must-not-start"),
                None
            )
            .is_err());

        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[tokio::test]
    async fn new_run_closes_a_prior_interrupted_run() {
        let mut session = make_persistent_test_session("interrupt-close");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.set_auto_retry(false);

        // First run completes normally (creates the file and a run_terminal).
        session
            .prompt("first", &[], &[], Some("run-first"), None)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            session
                .session_manager
                .unterminated_run_id(&session.session_id)
                .unwrap(),
            None
        );

        // Simulate a crash: a later run began (run_started durable) but the
        // agent died before committing, so there is no run_terminal.
        session
            .session_manager
            .append_entries(
                &session.session_id,
                &[crate::session::SessionEntry::run_started("crashed-run", 99)],
            )
            .unwrap();
        assert_eq!(
            session
                .session_manager
                .unterminated_run_id(&session.session_id)
                .unwrap(),
            Some("crashed-run".to_string())
        );

        // The next run must close the interrupted run before its own user
        // message, recovering it as interrupted_by_restart (never completed).
        session
            .prompt("second", &[], &[], Some("run-second"), None)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let loaded = session.session_manager.load(&session.session_id).unwrap();
        // The interrupted run is closed with the interrupted_by_restart state.
        let closing_pos = loaded
            .entries
            .iter()
            .position(|e| {
                e.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL
                    && e.content.as_ref().is_some_and(|c| {
                        c.get("run_id").and_then(|v| v.as_str()) == Some("crashed-run")
                            && c.get("state").and_then(|v| v.as_str())
                                == Some(crate::session::RUN_STATE_INTERRUPTED_BY_RESTART)
                    })
            })
            .expect("interrupted run must be closed as interrupted_by_restart");
        // The closing marker precedes the second run's user message.
        let second_user_pos = loaded
            .entries
            .iter()
            .position(|e| {
                e.entry_type == crate::session::ENTRY_TYPE_USER
                    && e.content
                        .as_ref()
                        .is_some_and(|c| c.to_string().contains("second"))
            })
            .unwrap();
        assert!(closing_pos < second_user_pos);
        // And no run is left open after the second run commits.
        assert_eq!(crate::session::find_unterminated_run(&loaded.entries), None);

        session.persistence.barrier().unwrap();
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[tokio::test]
    async fn initial_persistence_rejection_is_not_broadcast_as_terminal() {
        let cwd = test_workspace();
        std::fs::create_dir_all(&cwd).unwrap();
        let unusable_session_dir = std::path::Path::new(&cwd).join("not-a-directory");
        std::fs::write(&unusable_session_dir, b"block create_dir_all").unwrap();
        let broadcaster = Arc::new(SseBroadcaster::new());
        let mut session = ServerSession::new(
            "initial-save-failure".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            Arc::new(Manager::new(unusable_session_dir)),
            &cwd,
            broadcaster.clone(),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );

        assert!(session
            .prompt(
                "must roll back",
                &[],
                &[],
                Some("run-initial-save-failure"),
                None
            )
            .is_err());
        assert!(session.runtime.snapshot().is_none());
        assert!(session.messages.read().is_empty());

        assert!(broadcaster.persistence_error().is_some());
        assert!(broadcaster.current_run_id().is_empty());

        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    // ─── abort ──────────────────────────────────────────────────────────────

    #[test]
    fn abort_keeps_session_busy_until_matching_task_finishes() {
        let session = make_test_session("s1");
        let lease = session.runtime.begin(Some("run-1"), None).unwrap();
        session.abort();
        assert!(session
            .is_streaming
            .load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(
            session.runtime.snapshot().unwrap().phase,
            crate::runtime::RunPhase::Cancelling
        );
        assert!(session.runtime.begin_finalizing(&lease));
        assert!(session.runtime.finish(&lease));
        assert!(!session
            .is_streaming
            .load(std::sync::atomic::Ordering::Relaxed));
    }

    // ─── set_thinking_level ─────────────────────────────────────────────────

    #[test]
    fn set_thinking_level_maps_every_level_to_its_budget() {
        // Table-driven over the whole vocabulary plus an unknown value. The
        // budget is what actually reaches the provider, so assert the live
        // loop config rather than only the echoed string.
        for (level, budget) in [
            ("default", 0),
            ("off", 0),
            ("minimal", 2000),
            ("low", 4000),
            ("medium", 8000),
            ("high", 16000),
            ("xhigh", 24000),
            ("max", 24000),
            // A declared wire value the budget map does not know must still
            // enable thinking at a mid budget instead of silently disabling it.
            ("bogus", 8000),
        ] {
            let mut session = make_test_session("s1");
            session.set_thinking_level("high");
            assert_eq!(
                session
                    .agent_loop
                    .try_read()
                    .unwrap()
                    .config
                    .thinking_budget,
                16000
            );
            session.set_thinking_level(level);
            assert_eq!(session.thinking_level, level);
            assert_eq!(
                session
                    .agent_loop
                    .try_read()
                    .unwrap()
                    .config
                    .thinking_budget,
                budget,
                "thinking budget for {level:?}"
            );
        }
    }

    // ─── reconcile_model_reference ──────────────────────────────────────────

    /// Credential a user-defined provider under the redirected home so the
    /// Registry can actually call `demo/model-x`.
    fn write_available_model(home: &crate::test_support::TestHome) {
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();
        std::fs::write(
            home.models_path(),
            r#"{"providers":{"demo":{"baseUrl":"http://127.0.0.1:9/v1","apiKey":"sk-test","api":"openai",
                "models":[{"id":"model-x","name":"X","contextWindow":8000,"maxTokens":1024}]}}}"#,
        )
        .unwrap();
    }

    #[test]
    fn reconcile_model_reference_keeps_an_available_identity_and_swaps_a_ghost() {
        let home = crate::test_support::TestHome::new();
        write_available_model(&home);

        // A model the registry can call is left exactly as it is — reconcile
        // must not rewrite the identity or the live loop behind it.
        let mut session = make_test_session("reconcile-keep");
        session.set_model("demo/model-x").unwrap();
        assert_eq!(
            session.agent_loop.try_read().unwrap().model_ref,
            "demo/model-x"
        );
        assert!(session.reconcile_model_reference().is_ok());
        assert_eq!(session.model, "demo/model-x");
        assert_eq!(
            session.agent_loop.try_read().unwrap().model_ref,
            "demo/model-x"
        );

        // An identity no provider can serve is replaced by the one that is
        // configured, and the live loop must follow the replacement.
        let mut session = make_test_session("reconcile-swap");
        session.set_model("gone/vanished").unwrap();
        assert_eq!(session.model, "gone/vanished");
        assert!(session.reconcile_model_reference().is_ok());
        assert_eq!(session.model, "demo/model-x");
        assert_eq!(
            session.agent_loop.try_read().unwrap().model_ref,
            "demo/model-x"
        );
    }

    #[test]
    fn reconcile_model_reference_without_any_provider_is_an_error_that_changes_nothing() {
        let _home = crate::test_support::TestHome::new();
        let mut session = make_test_session("reconcile-none");
        session.model = "ghost/model".to_string();
        let error = session.reconcile_model_reference().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no configured provider has an available model"),
            "unexpected error: {error}"
        );
        assert_eq!(
            session.model, "ghost/model",
            "a failed reconcile must not silently drop the stored identity"
        );
    }

    // ─── new (per-session loop) ─────────────────────────────────────────

    #[test]
    fn new_with_own_loop_defaults() {
        let cwd = test_workspace();
        let session = ServerSession::new(
            "own_loop_test".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        assert_eq!(session.session_id(), "own_loop_test");
        assert_eq!(session.thinking_level, DEFAULT_THINKING_LEVEL);
        assert_eq!(session.get_permission_level(), "all");
        assert!(session.auto_compaction);
    }

    /// Sessions mint independent loops from the template: queues, counters
    /// and interrupt flags must not be shared across sessions.
    #[test]
    fn independent_loop_copies_have_isolated_state() {
        let template = Loop::new(Arc::new(EmptyProvider), "mock").with_system_prompt("tpl");
        let a = template.independent_copy();
        let b = template.independent_copy();
        assert_eq!(a.system_prompt, "tpl");
        assert_eq!(b.model, "mock");
        // Interrupt flag: fresh Arc per copy.
        assert!(!std::sync::Arc::ptr_eq(
            &a.interrupt_flag,
            &b.interrupt_flag
        ));
        // Token counters: fresh Arc per copy.
        assert!(!std::sync::Arc::ptr_eq(
            &a.cumulative_input_tokens,
            &b.cumulative_input_tokens
        ));
    }

    // ─── compact ────────────────────────────────────────────────────────────

    #[test]
    fn compact_empty_messages() {
        let session = make_test_session("s1");
        let result = session.compact("").unwrap();
        assert_eq!(result["messagesRemoved"], 0);
        assert_eq!(result["summary"], "");
    }

    /// A manual compaction runs with no active run (`handle_compact` refuses a
    /// busy session), and the broadcaster keeps the last settled run's identity
    /// until the next `start_run`. Stamping the compaction's own lifecycle
    /// signals with that run put them beyond a journal that compaction had
    /// already retired: the store refused the append ("cannot append to a
    /// compacted settled run"), the refusal was recorded as a session-wide
    /// journal failure, and every later prompt failed at the journal flush
    /// barrier — the conversation was permanently unwritable while
    /// `future session status` still looked healthy.
    #[test]
    fn a_manual_compaction_after_a_settled_run_keeps_the_session_writable() {
        use std::sync::atomic::Ordering;

        use crate::rpc::SseEvent;

        let mut session = make_test_session("compact-keeps-journal");

        // History to compact, so the manual compaction takes its real path
        // (the summary request degrades to the evidence index offline).
        session.agent_loop.try_write().unwrap().provider = Arc::new(FailingProvider);
        session.model = "glm-4.5v".to_string();
        session.last_prompt_tokens.store(50_000, Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        // The summarizer is only consulted for a session whose transcript is
        // already persisted, and a transcript rewrite drops every `runs` row —
        // so persist before the settled run below is set up.
        persist_transcript(&session);

        session
            .broadcaster
            .configure_journal(&session.session_id, &session.session_manager)
            .unwrap();
        // A settled canonical run must remain readable while a subsequent
        // manual compaction publishes its own lifecycle and checkpoint.
        session.broadcaster.start_run("run-settled".to_string(), 1);
        session.broadcaster.broadcast(SseEvent::new(
            "agent_end",
            serde_json::json!({"state": "completed"}),
        ));
        session.broadcaster.flush_journal().unwrap();
        session.session_manager.test_execute(
            "INSERT INTO runs(session_id,run_id,status,completed_at_ms)              VALUES ('compact-keeps-journal','run-settled','completed',1)",
        );
        let store = session.session_manager.storage().unwrap().clone();
        assert_eq!(
            store
                .compact_run("compact-keeps-journal", "run-settled")
                .unwrap(),
            0,
            "canonical runs do not create legacy snapshots"
        );
        assert!(
            !store
                .events("compact-keeps-journal", "run-settled")
                .unwrap()
                .is_empty(),
            "the settled canonical run remains readable before manual compaction"
        );

        let result = session.compact("").unwrap();
        assert!(
            result["checkpointId"].as_str().is_some(),
            "the manual compaction must commit: {result}"
        );
        assert!(
            session.broadcaster.persistence_error().is_none(),
            "a manual compaction's own lifecycle signals must not take the session's journal down: {:?}",
            session.broadcaster.persistence_error()
        );
        let lifecycle: Vec<String> = session
            .broadcaster
            .session_events_since(-1)
            .unwrap()
            .into_iter()
            .map(|event| event.event_type)
            .collect();
        assert!(
            lifecycle
                .iter()
                .any(|event_type| event_type == "compaction_committed"),
            "the compaction's terminal signal must be durable: {lifecycle:?}"
        );

        // The session must still accept the next run's events.
        session.broadcaster.start_run("run-next".to_string(), 2);
        session.broadcaster.broadcast(SseEvent::new(
            "text_chunk",
            serde_json::json!({"text": "still writable"}),
        ));
        // Deltas are batched, so drain the writer before reading the journal.
        session.broadcaster.flush_journal().unwrap();
        assert_eq!(
            store
                .events("compact-keeps-journal", "run-next")
                .unwrap()
                .len(),
            1,
            "the next run must journal normally"
        );
    }

    #[test]
    fn set_model_rejects_unknown_api_protocol() {
        let mut session = make_test_session("bad-api");
        session
            .model_registry
            .write()
            .test_insert(crate::models::Model {
                id: "bad".to_string(),
                name: "Bad".to_string(),
                provider: "test".to_string(),
                api: "not-a-real-protocol".to_string(),
                base_url: String::new(),
                api_key: String::new(),
                reasoning: false,
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                context_window: 100_000,
                max_tokens: 4_096,
                ..Default::default()
            });
        // Resolution succeeds (the model is in the registry) but the unknown
        // API protocol makes provider construction fail → the error propagates.
        assert!(session.set_model("test/bad").is_err());
    }

    #[test]
    fn compact_reports_a_checkpoint_whose_usage_baseline_cannot_be_persisted() {
        let mut session = make_test_session("compact-baseline");
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        persist_transcript(&session);

        // The baseline is zeroed in memory and persisted immediately after the
        // checkpoint commits, and the persist is the only write in between. What
        // the stored entry shows is what makes this the *baseline* write failing
        // rather than some earlier one: the key is absent, where a successful
        // baseline write would have added it as 0.
        session.persistence.fail_next_info();
        let result = session.compact("").unwrap();

        assert!(
            result["checkpointId"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
            "the checkpoint itself must still commit: {result}"
        );
        assert_eq!(
            session
                .last_prompt_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the in-memory baseline is reset even when persisting it fails"
        );
        let stored = session.session_manager.load(&session.session_id).unwrap();
        let info = stored
            .entries
            .iter()
            .find(|entry| entry.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.clone())
            .expect("the session info entry");
        assert!(
            info.get("last_prompt_tokens").is_none(),
            "the baseline whose write failed must not have landed: {info}"
        );

        // Why the sibling `_ => None` arm of the same `filter_map` (line 979) is
        // unreachable: the summarizer builds every checkpoint summary out of
        // text (`compaction/semantic.rs` ends in `vec![ContentBlock::text(..)]`),
        // so no non-text block can arrive there. Asserted rather than assumed —
        // if that ever changes, this fails and that arm becomes coverable work.
        let checkpoint = session
            .agent_loop
            .try_read()
            .expect("the loop is idle after a manual compaction")
            .active_checkpoint
            .lock()
            .clone()
            .expect("the committed checkpoint is installed on the loop");
        assert!(
            checkpoint
                .summary
                .iter()
                .all(|block| matches!(block, crate::types::ContentBlock::Text { .. })),
            "a non-text summary block would make line 979 reachable: {:?}",
            checkpoint.summary
        );
    }

    #[test]
    fn compact_provider_failure_degrades_to_the_evidence_index() {
        let mut session = make_test_session("compact-fail");
        session.agent_loop.try_write().unwrap().provider = Arc::new(FailingProvider);
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        // The claim must succeed for the summarizer to be consulted at all:
        // without the persisted journal this test would pass on "session does
        // not exist" and never reach the provider it is named for.
        persist_transcript(&session);
        let mut events = session.broadcaster.subscribe();
        // A summarizer outage degrades the compaction to its deterministic
        // evidence index; it must not fail the command or silently drop the
        // history it was asked to compact.
        let result = session.compact("").unwrap();
        assert_eq!(result["summaryOutcome"]["status"], "evidence_only");
        assert!(
            result["summaryOutcome"]["fallback_reason"]
                .as_str()
                .unwrap()
                .contains("compaction provider failed"),
            "{}",
            result["summaryOutcome"]
        );
        assert!(
            result["checkpointId"].as_str().is_some(),
            "the degraded compaction must still commit a checkpoint"
        );
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "a failed summary request must not be charged"
        );
        let stored = session.session_manager.load(&session.session_id).unwrap();
        assert!(
            crate::session::latest_context_checkpoint(&stored.entries).is_some(),
            "the degraded checkpoint must be durable"
        );
        let mut failed = false;
        let mut committed = false;
        for event in std::iter::from_fn(|| events.try_recv().ok()) {
            failed |= event.event_type == "compaction_failed";
            committed |= event.event_type == "compaction_committed";
        }
        assert!(
            committed && !failed,
            "a degraded compaction reports committed, not failed"
        );
    }

    #[test]
    fn compact_checkpoint_commit_failure_broadcasts_and_errors() {
        let mut session = make_test_session("compact-commit-fail");
        session.agent_loop.try_write().unwrap().provider = Arc::new(SummaryProvider);
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        // Compaction produces a checkpoint, but persisting it fails.
        persist_transcript(&session);
        session.persistence.fail_next_commit();
        let mut events = session.broadcaster.subscribe();
        let result = session.compact("");
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("injected run commit failure"),
            "{error}"
        );
        assert!(
            !session
                .compaction_in_progress
                .load(std::sync::atomic::Ordering::Acquire),
            "a failed receipt must reopen the compaction admission fence"
        );
        let mut failed = false;
        let mut committed = false;
        for event in std::iter::from_fn(|| events.try_recv().ok()) {
            failed |= event.event_type == "compaction_failed";
            committed |= event.event_type == "compaction_committed";
        }
        assert!(failed, "the failure must be broadcast");
        assert!(
            !committed,
            "a checkpoint that was never committed must not be announced"
        );
        let stored = session.session_manager.load(&session.session_id).unwrap();
        assert!(
            crate::session::latest_context_checkpoint(&stored.entries).is_none(),
            "the preparation must not advance the journal past its failed receipt"
        );
    }

    /// The failed receipt is durable bookkeeping, not a hint: once the ticket
    /// was marked failed, the same compaction is refused outright instead of
    /// silently re-running the summary (which would charge the model twice for
    /// the same history).
    /// The model was already paid for by the time the summary usage is written
    /// back. If that write cannot land, the command must fail loudly, mark its
    /// receipt failed and refuse a retry — silently continuing would lose the
    /// charge, and retrying would pay for the same history twice.
    #[test]
    fn a_usage_write_that_cannot_land_fails_the_compaction_receipt() {
        let mut session = make_test_session("compact-usage-persist-fail");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.agent_loop.try_write().unwrap().provider =
            Arc::new(CountingUsageSummaryProvider(calls.clone()));
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        let mut messages = Vec::new();
        for i in 0..5 {
            messages.push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!(format!("question {i}")),
            ));
            messages.push(crate::types::AgentMessage {
                role: "assistant".into(),
                content: vec![
                    crate::types::ContentBlock::text(format!("answer {i}")),
                    crate::types::ContentBlock::tool_call(
                        format!("read-{i}"),
                        "read",
                        serde_json::json!({"path":"large.rs"}),
                        Default::default(),
                    ),
                ],
                ..Default::default()
            });
            messages.push(crate::types::AgentMessage {
                role: "tool".into(),
                content: vec![crate::types::ContentBlock::tool_result(
                    format!("read-{i}"),
                    format!("tool result {i} ").repeat(2000),
                    false,
                )],
                ..Default::default()
            });
        }
        for message in messages.iter_mut() {
            message.ensure_journal_entry_id();
        }
        *session.messages.write() = messages.clone();
        // Start with readable canonical history; inject the failure only at
        // metadata publication, after the summarizer has charged its usage.
        let mut entries = vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd":session.cwd,"model":session.model}),
            session.model.clone(),
            session.thinking_level.clone(),
        )];
        entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            ))
            .unwrap();

        session.session_manager.test_execute("CREATE TRIGGER refuse_metadata BEFORE INSERT ON entries WHEN NEW.entry_type='session_info' BEGIN SELECT RAISE(ABORT,'injected metadata write failure'); END");
        let mut events = session.broadcaster.subscribe();
        let error = session.compact("").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("could not persist manual compaction usage"),
            "{error}"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the summary ran once"
        );
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            100,
            "the paid-for request must stay charged even when its write failed"
        );
        assert!(
            !session
                .compaction_in_progress
                .load(std::sync::atomic::Ordering::Acquire),
            "the admission fence must be released"
        );
        let mut failed = false;
        let mut committed = false;
        for event in std::iter::from_fn(|| events.try_recv().ok()) {
            failed |= event.event_type == "compaction_failed";
            committed |= event.event_type == "compaction_committed";
        }
        assert!(failed && !committed);

        // The receipt was closed as failed, so the retry is refused before any
        // second summary call (the barrier's sticky error is cleared first).
        session.persistence.reset_error();
        let retry = session.compact("").unwrap_err();
        assert!(
            retry.to_string().contains("compaction_previous_failed"),
            "{retry}"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "a refused retry must not pay for the summary twice"
        );
    }

    #[test]
    fn manual_compaction_receipt_failure_is_remembered_and_not_retried() {
        let mut session = make_test_session("compact-receipt-failed");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.agent_loop.try_write().unwrap().provider =
            Arc::new(CountingSummaryProvider(calls.clone()));
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        persist_transcript(&session);

        session.persistence.fail_next_commit();
        let error = session
            .compact_with_operation_id("", "op-receipt-fail".to_string())
            .unwrap_err();
        assert!(
            error.to_string().contains("injected run commit failure"),
            "{error}"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the summary runs once and is charged once"
        );

        // The receipt now records the failure, so the identical operation is
        // refused before any model call. (reset_error clears only the writer's
        // sticky last-error, which the barrier would otherwise report first.)
        session.persistence.reset_error();
        let retry = session
            .compact_with_operation_id("", "op-receipt-retry".to_string())
            .unwrap_err();
        assert!(
            retry.to_string().contains("compaction_previous_failed"),
            "a failed receipt must be reported, not replayed or retried: {retry}"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "a refused retry must not call the summary model again"
        );
    }

    /// A manual compaction that finds nothing left to compact is still an
    /// admitted, receipt-bearing operation: the projection is the previous
    /// checkpoint, so the preparation is a no-op — but its receipt must still be
    /// closed out, and failing to close it must not be reported as success.
    #[test]
    fn manual_compaction_with_nothing_left_to_compact_fails_its_receipt() {
        let mut session = make_test_session("compact-noop-receipt");
        session.model = "glm-4.5v".to_string();
        let mut messages = [
            crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("the earlier requirement"),
            ),
            crate::types::AgentMessage {
                role: "assistant".into(),
                content: vec![crate::types::ContentBlock::text("the earlier answer")],
                ..Default::default()
            },
        ];
        for message in messages.iter_mut() {
            message.ensure_journal_entry_id();
        }
        let covered_from = messages[0].journal_entry_id().unwrap().to_string();
        let cutoff = messages[1].journal_entry_id().unwrap().to_string();
        let checkpoint = crate::compaction::ContextCheckpoint {
            entry_id: "cp-noop-receipt".to_string(),
            checkpoint_id: "cp-noop-receipt".to_string(),
            covered_from_entry_id: Some(covered_from),
            cutoff_entry_id: Some(cutoff),
            summary: vec![crate::types::ContentBlock::text("earlier history")],
            protected_entry_ids: Vec::new(),
            tokens_before: 100,
            tokens_after: 20,
            trigger: crate::compaction::CompactionTrigger::Manual,
            phase: Some(crate::compaction::CompactionPhase::Standalone),
            algorithm_version: "deterministic-evidence-v1".to_string(),
            summary_outcome: None,
            model: session.model.clone(),
            context_window: 64_000,
            created_at: chrono::Utc::now(),
        };
        let mut entries = vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": session.cwd, "model": session.model}),
            session.model.clone(),
            session.thinking_level.clone(),
        )];
        entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
        entries.push(crate::session::checkpoint_to_entry(&checkpoint));
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            ))
            .unwrap();

        // Nothing to compact: the summarizer is never asked, so the provider
        // would be a failure if it were reached.
        session.agent_loop.try_write().unwrap().provider = Arc::new(FailingProvider);
        session.persistence.fail_next_commit();
        let error = session
            .compact_with_operation_id("", "op-noop-receipt".to_string())
            .unwrap_err();
        assert!(
            error.to_string().contains("injected run commit failure"),
            "{error}"
        );
        assert!(
            !session
                .compaction_in_progress
                .load(std::sync::atomic::Ordering::Acquire),
            "the no-op receipt failure must reopen the admission fence"
        );

        // The ticket failed; the no-op must not be replayed as if it had
        // succeeded, so the retry is refused by the recorded failure.
        session.persistence.reset_error();
        let retry = session
            .compact_with_operation_id("", "op-noop-retry".to_string())
            .unwrap_err();
        assert!(
            retry.to_string().contains("compaction_previous_failed"),
            "{retry}"
        );
        let stored = session.session_manager.load(&session.session_id).unwrap();
        assert_eq!(
            stored
                .entries
                .iter()
                .filter(|entry| entry.entry_type == crate::session::ENTRY_TYPE_COMPACTION)
                .count(),
            1,
            "the failed no-op must not append a second checkpoint entry"
        );
    }

    /// An ephemeral session has no compaction journal, so its checkpoint is
    /// committed through the plain persistence boundary instead of a ticket —
    /// and a failure there must surface the same way, not be swallowed.
    #[test]
    fn ephemeral_session_checkpoint_commit_failure_is_reported() {
        let mut session = make_test_session("ephemeral-checkpoint-fail");
        session.set_ephemeral(true).unwrap();
        session.agent_loop.try_write().unwrap().provider = Arc::new(SummaryProvider);
        session.model = "glm-4.5v".to_string();
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        let mut events = session.broadcaster.subscribe();
        session.persistence.fail_next_commit();
        let error = session.compact("").unwrap_err();
        assert!(
            error.to_string().contains("injected run commit failure"),
            "{error}"
        );
        assert!(
            !session
                .compaction_in_progress
                .load(std::sync::atomic::Ordering::Acquire),
            "the admission fence must be released when the checkpoint cannot land"
        );
        let mut failed = false;
        let mut committed = false;
        for event in std::iter::from_fn(|| events.try_recv().ok()) {
            failed |= event.event_type == "compaction_failed";
            committed |= event.event_type == "compaction_committed";
        }
        assert!(failed, "an ephemeral checkpoint failure must be broadcast");
        assert!(!committed);
    }

    // ─── add_session_rule ───────────────────────────────────────────────────

    #[test]
    fn add_session_rule_records_a_read_only_allow_and_reaches_the_live_rule_set() {
        use crate::sandbox::rules::{Decision, RuleLayer, RuleSet};

        let session = make_test_session("s1");
        assert!(session.session_rules.lock().is_empty());
        session.add_session_rule("secrets/**", "read");
        {
            let rules = session.session_rules.lock();
            assert_eq!(rules.len(), 1);
            assert_eq!(rules[0].decision(), Decision::Allow);
            assert!(rules[0].access().covers_read());
            assert!(!rules[0].access().covers_write());
        }
        // The injected rule must reach the named session layer the sandbox
        // compiler reads, not just the session vector.
        let rule_set = RuleSet::resolve_with_session(
            std::path::Path::new(&session.cwd),
            session.session_rules.clone(),
        );
        let session_layer = rule_set
            .snapshot()
            .layers
            .into_iter()
            .find(|layer| layer.layer == RuleLayer::Session)
            .unwrap();
        assert_eq!(session_layer.rules.len(), 1);
        // A second injection appends; it must not replace the first grant.
        session.add_session_rule("other/**", "write");
        assert_eq!(session.session_rules.lock().len(), 2);
        let rule_set = RuleSet::resolve_with_session(
            std::path::Path::new(&session.cwd),
            session.session_rules.clone(),
        );
        let session_layer = rule_set
            .snapshot()
            .layers
            .into_iter()
            .find(|layer| layer.layer == RuleLayer::Session)
            .unwrap();
        assert_eq!(session_layer.rules.len(), 2);
        assert!(!session_layer.rules[0].access.covers_write());
        assert!(session_layer.rules[1].access.covers_write());
    }

    // ─── default_workspace ──────────────────────────────────────────────────

    #[test]
    fn default_workspace_contains_future_agent() {
        let ws = default_workspace();
        assert!(ws.contains(".future"));
        assert!(ws.contains("agent"));
        assert!(ws.contains("workspace"));
    }

    // ─── ServerSession unique tests (no duplicates with existing tests) ─────

    #[test]
    fn set_cwd_updates_field() {
        let mut session = make_test_session("s1");
        session.set_cwd("/new/path");
        assert_eq!(session.cwd, "/new/path");
    }

    #[test]
    fn set_permission_level_invalid_value_is_stored_verbatim() {
        let mut session = make_test_session("s1");
        session.set_permission_level("invalid");
        // No validation happens here — the RPC layer owns the vocabulary, and
        // whatever it accepted is what a later prompt reads back.
        assert_eq!(session.get_permission_level(), "invalid");
        session.set_permission_level("plan");
        assert_eq!(session.get_permission_level(), "plan");
    }

    #[test]
    fn get_permission_level_default() {
        let session = make_test_session("s1");
        assert_eq!(session.get_permission_level(), "all");
    }

    #[test]
    fn set_auto_compaction_toggles() {
        let mut session = make_test_session("s1");
        assert!(session.auto_compaction);
        session.set_auto_compaction(false);
        assert!(!session.auto_compaction);
    }

    #[test]
    fn set_auto_retry_toggles() {
        let mut session = make_test_session("s1");
        assert!(session.auto_retry);
        session.set_auto_retry(false);
        assert!(!session.auto_retry);
    }

    /// The output-continuation switch reaches the live loop, and is NOT the
    /// same field as `auto_retry`: turning one off must leave the other alone,
    /// because they gate two different billed behaviours.
    #[test]
    fn set_output_continuation_toggles_independently_of_auto_retry() {
        let mut session = make_test_session("s1");
        assert!(
            session.agent_loop.try_read().unwrap().output_continuation,
            "continuation starts enabled"
        );
        session.set_output_continuation(false);
        assert!(!session.agent_loop.try_read().unwrap().output_continuation);
        assert!(session.auto_retry, "auto_retry is untouched");
        assert_eq!(
            session.agent_loop.try_read().unwrap().config.max_retries,
            3,
            "the retry budget is untouched"
        );

        // And the reverse: disabling auto-retry says nothing about continuing.
        session.set_output_continuation(true);
        session.set_auto_retry(false);
        assert!(session.agent_loop.try_read().unwrap().output_continuation);
        assert_eq!(session.agent_loop.try_read().unwrap().config.max_retries, 0);
    }

    /// The whole-prompt replacement is stored with the session, for the same
    /// reason as the append segment below: `build_system_prompt` rebuilds the
    /// live loop's prompt at every run boundary, so writing it there (which is
    /// what this setter used to do) never reached a request. `build_prompt`
    /// receives it as `custom_prompt` instead.
    #[test]
    fn set_system_prompt_stores_the_override_without_touching_the_live_prompt() {
        let mut session = make_test_session("s1");
        session.set_system_prompt("custom prompt");
        assert_eq!(session.custom_system_prompt, "custom prompt");
        // The live loop prompt is a per-run derivative and is left alone.
        assert_ne!(
            session.agent_loop.try_read().unwrap().system_prompt,
            "custom prompt"
        );

        // Empty restores the built-in prompt.
        session.set_system_prompt("");
        assert_eq!(session.custom_system_prompt, "");
    }

    /// The append segment is stored with the session, not written into the live
    /// loop's prompt. That distinction is the whole point: `build_system_prompt`
    /// rebuilds the prompt at every run boundary, so an in-memory-only append
    /// (which is what this method used to do) never reached the model.
    #[test]
    fn set_append_system_prompt_stores_the_segment_without_touching_the_live_prompt() {
        let mut session = make_test_session("s1");
        session.set_append_system_prompt("appended");
        assert_eq!(session.append_system_prompt, "appended");
        // The live loop prompt is left alone: it is a per-run derivative.
        assert_ne!(
            session.agent_loop.try_read().unwrap().system_prompt,
            "appended"
        );

        // Empty clears it.
        session.set_append_system_prompt("");
        assert_eq!(session.append_system_prompt, "");
    }

    #[test]
    fn set_tools_keeps_only_the_requested_catalogue_entries() {
        let mut session = make_test_session("s1");
        let requested = ["shell".to_string(), "read".to_string()];
        session.set_tools(&requested);
        let names: Vec<String> = session
            .agent_loop
            .try_read()
            .unwrap()
            .tools
            .iter()
            .map(|tool| tool.def.function.name.clone())
            .collect();
        assert!(
            !names.is_empty(),
            "'shell' and 'read' must both exist in the tool catalogue"
        );
        assert!(names.iter().all(|name| requested.contains(name)));
        // A name that is not in the catalogue cannot smuggle a tool in.
        session.set_tools(&["not-a-tool".to_string()]);
        assert!(session.agent_loop.try_read().unwrap().tools.is_empty());
    }

    #[test]
    fn disable_tools_clears() {
        let mut session = make_test_session("s1");
        session.set_tools(&["shell".to_string(), "read".to_string()]);
        assert!(!session.agent_loop.try_read().unwrap().tools.is_empty());
        session.disable_tools();
        assert!(session.agent_loop.try_read().unwrap().tools.is_empty());
    }

    #[test]
    fn disable_builtin_tools() {
        let mut session = make_test_session("s1");
        session.set_tools(&["shell".to_string(), "read".to_string()]);
        assert!(!session.agent_loop.try_read().unwrap().tools.is_empty());
        session.disable_builtin_tools();
        assert!(session.agent_loop.try_read().unwrap().tools.is_empty());
    }

    #[test]
    fn fork_and_delete_leave_the_live_session_untouched() {
        // Both are Tier-1 compatibility helpers: forking and deleting are the
        // persistence layer's job, so the live session must be unchanged.
        let mut session = make_test_session("s1");
        let before = session.messages.read().len();
        assert_eq!(session.messages.read().len(), before);
        assert!(session.fork("entry_id").is_ok());
        assert_eq!(session.messages.read().len(), before);
        assert!(session.delete_session("other_id").is_ok());
        assert_eq!(session.messages.read().len(), before);
    }

    #[test]
    fn list_sessions_empty_dir() {
        let session = make_test_session("s1");
        let result = session.list_sessions();
        assert!(result.is_ok());
    }

    #[test]
    fn set_sandbox_policy_updates() {
        let mut session = make_test_session("s1");
        assert!(session.sandbox_policy.is_none());
        assert!(!session
            .computer_use_full_access
            .load(std::sync::atomic::Ordering::Relaxed));
        session.set_sandbox_policy(crate::sandbox::SandboxPolicy {
            tier: crate::sandbox::SandboxTier::Off,
            model_reviewer: false,
        });
        assert_eq!(
            session.sandbox_policy.as_ref().map(|policy| policy.tier),
            Some(crate::sandbox::SandboxTier::Off)
        );
        assert!(
            session
                .computer_use_full_access
                .load(std::sync::atomic::Ordering::Relaxed),
            "Off with no reviewer must lift the per-app consent for the live run"
        );
        // A later policy replaces the previous one instead of being ignored.
        session.set_sandbox_policy(crate::sandbox::SandboxPolicy {
            tier: crate::sandbox::SandboxTier::Sandbox,
            model_reviewer: false,
        });
        assert_eq!(
            session.sandbox_policy.as_ref().map(|policy| policy.tier),
            Some(crate::sandbox::SandboxTier::Sandbox)
        );
        assert!(!session
            .computer_use_full_access
            .load(std::sync::atomic::Ordering::Relaxed));
        // Automatic approval still has a model reviewer, so it keeps the card.
        session.set_sandbox_policy(crate::sandbox::SandboxPolicy {
            tier: crate::sandbox::SandboxTier::Sandbox,
            model_reviewer: true,
        });
        assert!(!session
            .computer_use_full_access
            .load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn compact_empty_messages_returns_zero() {
        let session = make_test_session("s1");
        let result = session.compact("").unwrap();
        assert_eq!(result["messagesRemoved"], 0);
    }

    // ── coverage batch: hydrate/switch/scheduler-worker arms ───────────────

    #[test]
    fn hydrated_scheduler_keeps_injected_global_budget() {
        let original = make_test_session("hydrate-budget-source");
        let manager = original.session_manager.clone();
        manager
            .save(&crate::session::Session::snapshot(
                "hydrate-budget".into(),
                original.cwd.clone(),
                "mock".into(),
                "budget".into(),
                String::new(),
                vec![crate::session::SessionEntry::new_user(
                    "user",
                    serde_json::json!("saved"),
                )],
            ))
            .unwrap();
        let mut session = ServerSession::new_with_queue_budget(
            "hydrate-budget".into(),
            original.agent_loop.clone(),
            manager,
            &original.cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            original.model_registry.clone(),
            Arc::new(crate::runtime::GlobalQueueBudget::new(1, 100_000)),
        );
        session.switch_session_metadata("hydrate-budget").unwrap();
        session
            .scheduler
            .accept(
                "first",
                Some("first"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({}),
            )
            .unwrap();
        let error = session
            .scheduler
            .accept(
                "second",
                Some("second"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({}),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            crate::runtime::RunQueueError::GlobalQueueFull { limit: 1 }
        ));
    }

    #[test]
    fn construction_with_locked_loop_uses_fresh_counters() {
        let loop_ = Arc::new(tokio::sync::RwLock::new(Loop::new(
            Arc::new(EmptyProvider),
            "mock",
        )));
        let _guard = loop_.try_write().unwrap();
        let cwd = test_workspace();
        let session = ServerSession::new_with_queue_budget(
            "locked".to_string(),
            loop_.clone(),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
            Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
        );
        // Counters could not be cloned from the locked loop → fresh zeros.
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    #[test]
    fn switch_session_restores_rich_session_info() {
        let cwd = test_workspace();
        let session_dir = std::path::Path::new(&cwd).join("sessions");
        let manager = Arc::new(Manager::new(session_dir));
        let info = crate::session::SessionEntry::session_info(
            serde_json::json!({
                "cwd": cwd,
                "model": "deepseek/deepseek-chat",
                "session_name": "restored name",
                "created_by": "desktop",
                "creator_id": "desktop-device-1",
                "source_meta": {"threadId": "thread-1"},
                "thinking_level": "low",
                "auto_compaction": false,
                "tokens_in": 111,
                "tokens_out": 222,
                "tokens_cache_r": 33,
                "tokens_cache_w": 44,
                "last_prompt_tokens": 555,
                "total_cost": 0.75,
            }),
            "deepseek/deepseek-chat".to_string(),
            "low".to_string(),
        );
        let snapshot = crate::session::Session::snapshot(
            "rich".to_string(),
            cwd.clone(),
            "deepseek/deepseek-chat".to_string(),
            "restored name".to_string(),
            String::new(),
            vec![
                info,
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        manager.save(&snapshot).unwrap();

        let mut session = ServerSession::new(
            "rich".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            manager.clone(),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        session.switch_session("rich").unwrap();
        assert_eq!(session.model, "deepseek/deepseek-chat");
        assert_eq!(session.session_name, "restored name");
        // The restored model declares no levels, so the stored `low` clamps to
        // the provider default.
        assert_eq!(session.thinking_level, "default");
        assert_eq!(session.created_by, "desktop");
        assert_eq!(session.creator_id, "desktop-device-1");
        assert_eq!(session.source_meta["threadId"], "thread-1");
        assert!(!session.auto_compaction);
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            111
        );
        assert!((*session.cumulative_cost.lock() - 0.75).abs() < f64::EPSILON);
        assert!(!session.messages.read().is_empty());
    }

    #[test]
    fn list_sessions_reads_summaries() {
        let session = make_persistent_test_session("lister");
        let snapshot = crate::session::Session::snapshot(
            "lister".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": "mock"}),
                    "mock".to_string(),
                    "low".to_string(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        session.session_manager.save(&snapshot).unwrap();
        let listed = session.list_sessions().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], "lister");
    }

    #[test]
    fn concurrent_fault_cancellation_is_durable_idempotent_and_fenced_from_new_work() {
        let session = make_persistent_test_session("concurrent-fault");
        let lease = session.runtime.begin(Some("lost-run"), None).unwrap();
        let saved = crate::session::Session::snapshot(
            session.session_id.clone(),
            session.cwd.clone(),
            "mock".into(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd":session.cwd,"model":"mock"}),
                    "mock".into(),
                    String::new(),
                ),
                crate::session::SessionEntry::run_started("lost-run", lease.epoch),
            ],
        );
        session.session_manager.save(&saved).unwrap();
        assert!(session
            .runtime
            .mark_persistence_degraded(&lease, "injected failure"));
        let gate = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    gate.wait();
                    session.abort_run(Some("lost-run")).unwrap();
                });
            }
        });
        let saved = session.session_manager.load(&session.session_id).unwrap();
        let terminals = saved
            .entries
            .iter()
            .filter(|entry| entry.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL)
            .count();
        assert_eq!(terminals, 1);
        assert!(session.runtime.snapshot().is_none());
        let next = session.runtime.begin(Some("new-run"), None).unwrap();
        assert!(session.abort_run(Some("lost-run")).is_err());
        assert_eq!(session.runtime.snapshot().unwrap().run_id, next.run_id);
        session.runtime.begin_finalizing(&next);
        session.runtime.finish(&next);
    }

    #[test]
    fn recover_persistence_degraded_rejects_healthy_run() {
        let mut session = make_test_session("healthy");
        session
            .runtime
            .begin(Some("run-ok"), Some("request-ok"))
            .unwrap();
        let error = session.recover_persistence_degraded().unwrap_err();
        assert!(error.to_string().contains("not persistence_degraded"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn recover_persistence_degraded_bails_while_task_slot_occupied() {
        let _sink = tracing_sink();
        let mut session = make_persistent_test_session("recover-occupied");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session
            .broadcaster
            .configure_journal(session.session_id.clone(), &session.session_manager)
            .unwrap();
        // A session file on disk so the recovery append has somewhere to
        // land (recover_with_entries refuses a not-yet-created transcript).
        let saved = crate::session::Session::snapshot(
            "recover-occupied".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": session.cwd, "model": "mock"}),
                "mock".to_string(),
                String::new(),
            )],
        );
        session.session_manager.save(&saved).unwrap();
        // Begin a run whose task slot stays occupied, then degrade it: the
        // control-plane lease matches, but the runtime refuses recovery
        // while the task is alive.
        let lease = session
            .runtime
            .begin(Some("run-stuck"), Some("req-stuck"))
            .unwrap();
        let hold = std::sync::Arc::new(tokio::sync::Notify::new());
        let task_hold = hold.clone();
        session
            .runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        // Drive the current-thread executor so the spawned task is polled
        // (reaching its notify await) before we degrade the lease.
        tokio::task::yield_now().await;
        assert!(session
            .runtime
            .mark_persistence_degraded(&lease, "disk full"));
        let error = session.recover_persistence_degraded().unwrap_err();
        assert!(error.to_string().contains("task has not exited"), "{error}");
        assert!(
            session
                .session_manager
                .run_terminal("recover-occupied", "run-stuck")
                .unwrap()
                .is_none(),
            "a live task must never receive a fabricated terminal marker"
        );
        hold.notify_one();
        // Let the spawned task wake, run to completion, and release the slot
        // before the tempdir is torn down.
        tokio::task::yield_now().await;
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    #[test]
    fn set_thinking_level_persists_to_disk_session() {
        let mut session = make_persistent_test_session("think");
        let snapshot = crate::session::Session::snapshot(
            "think".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": session.cwd, "model": "mock"}),
                "mock".to_string(),
                "low".to_string(),
            )],
        );
        session.session_manager.save(&snapshot).unwrap();

        session.set_thinking_level("high");
        let loaded = session.session_manager.load("think").unwrap();
        let info = loaded
            .entries
            .iter()
            .rev()
            .find(|e| e.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
            .and_then(|e| e.content.clone())
            .unwrap();
        assert_eq!(info["thinking_level"], "high");
    }

    /// Persist a session's in-memory transcript, so `compact` (which rehydrates from the
    /// journal) sees exactly the messages the test put there.
    fn persist_transcript(session: &ServerSession) {
        let messages = session.messages.read().clone();
        let mut entries = vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": session.cwd, "model": session.model}),
            session.model.clone(),
            session.thinking_level.clone(),
        )];
        entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            ))
            .unwrap();
    }

    #[test]
    fn manual_compaction_sends_the_prompt_a_session_turn_sends() {
        // Providers cache on the request prefix, so `/compact`'s summary request has to
        // carry the same system prompt the session's turns send. Passing a bare base prompt
        // when a turn sent something longer (which is what this path used to do, and what
        // the post-checkpoint guidance made possible) shares no prefix with the turn that
        // already paid for those tokens, and the whole conversation is billed again.
        let mut session = make_test_session("compact-cache-prefix");
        let captured = Arc::new(parking_lot::Mutex::new(Vec::new()));
        {
            let mut loop_ = session.agent_loop.try_write().unwrap();
            loop_.provider = Arc::new(PromptCapturingSummaryProvider(captured.clone()));
            loop_.tools = vec![crate::tools::shell_tool()];
        }
        session.model = "glm-4.5v".to_string();
        let base = |session: &ServerSession| {
            session
                .build_system_prompt(
                    &session.cwd,
                    session.agent_loop.try_read().unwrap().tools.clone(),
                    &session.model,
                    &session.thinking_level,
                    session.no_context_files,
                )
                .0
        };
        {
            let mut messages = session.messages.write();
            for (role, text) in [
                ("user", "investigate the retry helper"),
                (
                    "assistant",
                    "read src/retry.rs; the counter is retry_budget_remaining",
                ),
            ] {
                messages.push(crate::types::AgentMessage {
                    role: role.to_string(),
                    content: vec![crate::types::ContentBlock::text(text)],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        persist_transcript(&session);

        // The session's system prompt is the base prompt at every point now that the
        // post-checkpoint recall guidance is gone, so the manual summary request must equal
        // it whether a checkpoint exists or not. This still pins the manual path to the same
        // prompt a turn sends, which is what keeps its prefix cacheable.
        session.compact("").unwrap();
        let first = captured.lock().clone();
        assert_eq!(first.len(), 1, "the first compaction must call the model");
        assert_eq!(first[0], base(&session));

        let persisted = session.session_manager.load(&session.session_id).unwrap();
        assert!(
            crate::session::latest_context_checkpoint(&persisted.entries).is_some(),
            "the first compaction must persist a checkpoint"
        );
        let mut next = crate::types::AgentMessage::new_user(
            "user",
            serde_json::json!("now report the exact counter name"),
        );
        next.ensure_journal_entry_id();
        session
            .session_manager
            .append_entries(
                &session.session_id,
                &[crate::session::agent_message_to_entry(&next)],
            )
            .unwrap();
        session.compact("").unwrap();
        let prompts = captured.lock().clone();
        assert_eq!(
            prompts.len(),
            2,
            "the second compaction must call the model"
        );
        assert_eq!(prompts[1], base(&session));
        assert_eq!(
            prompts[0], prompts[1],
            "the prompt must not change with a checkpoint"
        );
    }

    /// A journal with two requests on a cheap model and one on one priced 100×
    /// higher, plus the model switch between them.
    fn seed_switching_cost_journal(session: &ServerSession) {
        let storage = session.session_manager.storage().unwrap();
        let usage = |prompt: i64, idx: i64| {
            serde_json::json!({
                "run_id": "run-1",
                "epoch": 1,
                "idx": idx,
                "event_type": "usage",
                "data": serde_json::json!({
                    "type": "usage",
                    "usage": { "prompt_tokens": prompt, "completion_tokens": 0 }
                })
                .to_string(),
            })
        };
        storage
            .append_event(&session.session_id, usage(1_000_000, 0))
            .unwrap();
        storage
            .append_event(
                &session.session_id,
                serde_json::json!({
                    "run_id": "run-1",
                    "epoch": 1,
                    "idx": 1,
                    "event_type": "model_changed",
                    "data": serde_json::json!({"model": "test/pricey"}).to_string(),
                }),
            )
            .unwrap();
        storage
            .append_event(&session.session_id, usage(1_000_000, 2))
            .unwrap();
    }

    fn two_priced_models() -> Arc<parking_lot::RwLock<crate::models::Registry>> {
        let model = |id: &str, input: f64| crate::models::Model {
            id: id.to_string(),
            name: id.to_string(),
            provider: "test".to_string(),
            api: "chat".to_string(),
            base_url: "https://example.test".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            cost: crate::models::Cost {
                input,
                ..Default::default()
            },
            ..Default::default()
        };
        Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![model("cheap", 1.0), model("pricey", 100.0)],
                r#"{"test":{"type":"api_key","key":"key"}}"#,
            ),
        ))
    }

    #[test]
    fn a_journal_with_rows_it_cannot_read_still_prices_the_rows_it_can() {
        // The replay walks rows written by older builds and by the platform, so
        // an unreadable row must be skipped rather than abort the whole replay:
        // one malformed event must not turn a session with real spend into a
        // session reported as free.
        let mut session = make_legacy_test_session("noisy-cost-journal");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": session.model}),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        let storage = session.session_manager.storage().unwrap();
        let row = |idx: i64, payload: serde_json::Value| {
            serde_json::json!({
                "run_id": "run-1",
                "epoch": 1,
                "idx": idx,
                "event_type": payload["event_type"],
                "data": payload["data"],
            })
        };
        // A priced request this replay must keep.
        storage
            .append_event(
                &session.session_id,
                serde_json::json!({
                    "run_id": "run-1",
                    "epoch": 1,
                    "idx": 0,
                    "event_type": "usage",
                    "data": serde_json::json!({
                        "type": "usage",
                        "usage": {"prompt_tokens": 1_000_000, "completion_tokens": 0}
                    })
                    .to_string(),
                }),
            )
            .unwrap();
        // A switch to a model with no prices on file: its requests contribute
        // nothing rather than being billed at the previous model's rate.
        storage
            .append_event(
                &session.session_id,
                row(
                    1,
                    serde_json::json!({
                        "event_type": "model_changed",
                        "data": serde_json::json!({"model": "ghost/unpriced"}).to_string()
                    }),
                ),
            )
            .unwrap();
        for (idx, payload) in [
            // A usage frame with no usage body.
            (
                2,
                serde_json::json!({
                    "event_type": "usage",
                    "data": serde_json::json!({"type": "usage"}).to_string()
                }),
            ),
            // `data` arriving as a non-object value.
            (
                3,
                serde_json::json!({
                    "event_type": "usage",
                    "data": serde_json::json!("a bare string")
                }),
            ),
            // A well-formed usage frame from the unpriced model: it must be
            // skipped by the price lookup, not billed at the old rate.
            (
                4,
                serde_json::json!({
                    "event_type": "usage",
                    "data": serde_json::json!({
                        "type": "usage",
                        "usage": {"prompt_tokens": 1_000_000, "completion_tokens": 0}
                    })
                    .to_string()
                }),
            ),
            // An event type this build does not price.
            (
                5,
                serde_json::json!({
                    "event_type": "future_metric",
                    "data": serde_json::json!({"prompt_tokens": 5}).to_string()
                }),
            ),
            // A row whose `data` field is absent entirely.
            (6, serde_json::json!({"event_type": "usage"})),
        ] {
            let payload = if idx == 6 {
                // No `data` key at all, rather than a null one.
                serde_json::json!({
                    "run_id": "run-1",
                    "epoch": 1,
                    "idx": idx,
                    "event_type": payload["event_type"],
                })
            } else {
                row(idx, payload)
            };
            storage.append_event(&session.session_id, payload).unwrap();
        }

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        // Read the split before the assertion: the message is built only on
        // failure, so an argument written inline is never evaluated by a run
        // that passes.
        let replayed = *(session.cumulative_cost_split.lock());
        assert!(
            (replayed.input - 1.0).abs() < 1e-9,
            "the readable request must still be priced: {replayed:?}"
        );
    }

    #[test]
    fn a_replayed_cost_split_still_applies_when_its_cache_write_fails() {
        // Caching the replayed split is an optimisation: a session whose store
        // cannot take the cache row must still open with the correct split, and
        // must not be left claiming a cache it never wrote.
        let mut session = make_legacy_test_session("replay-persist-failure");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": session.model}),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        seed_switching_cost_journal(&session);
        session.persistence.close().unwrap();

        let id = session.session_id.clone();
        session
            .switch_session(&id)
            .expect("a failed cache write must not fail the session open");
        let replayed = *(session.cumulative_cost_split.lock());
        assert!(
            (replayed.input - 101.0).abs() < 1e-9,
            "the replayed split applies even when it cannot be cached: {replayed:?}"
        );
        // Nothing was cached: the store still has no split for this session, so
        // the next open replays the journal again rather than trusting a row that
        // was never written.
        let stored = session.session_manager.load(&id).unwrap();
        let info = stored.get_session_info().unwrap();
        assert!(info.get("cost_split").is_none(), "{info}");
        assert!(info.get("cost_split_complete").is_none(), "{info}");
    }

    #[test]
    fn a_failed_setting_write_still_applies_in_memory_and_is_not_swallowed() {
        // The live session must not be blocked by a store it cannot update, but a
        // failed durable write must not be reported as success either: the value
        // stays changed in memory and the disk keeps what it had.
        let mut session = make_test_session("auto-compaction-persist-failure");
        let info = crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd":session.cwd,"model":session.model}),
            session.model.clone(),
            session.thinking_level.clone(),
        );
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![info],
            ))
            .unwrap();
        session.session_manager.test_execute("CREATE TRIGGER refuse_metadata BEFORE INSERT ON entries WHEN NEW.entry_type='session_info' BEGIN SELECT RAISE(ABORT,'injected metadata write failure'); END");
        assert!(session.auto_compaction);
        session.set_auto_compaction(false);
        assert!(
            !session.auto_compaction,
            "the live toggle must apply even when its write fails"
        );
        // The failed publication leaves the original metadata intact, so a
        // reload keeps the default rather than a half-written toggle.
        let stored = session.session_manager.load(&session.session_id).unwrap();
        let persisted = stored
            .entries
            .iter()
            .rev()
            .find(|entry| entry.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.clone())
            .unwrap();
        assert!(persisted.get("auto_compaction").is_none(), "{persisted}");
    }

    #[test]
    fn a_legacy_session_prices_its_journal_instead_of_its_totals() {
        // A session recorded before the split was accumulated carries token
        // totals but no per-category amounts. Pricing those totals at the model
        // it happens to run now would bill the cheap request's million tokens at
        // the expensive model's rate; the journal says which model served each
        // request, so replaying it costs ¥101 rather than ¥200.
        let mut session = make_legacy_test_session("legacy-cost-split");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": session.model}),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        seed_switching_cost_journal(&session);

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        let split = *session.cumulative_cost_split.lock();
        assert!((split.input - 101.0).abs() < 1e-9, "{split:?}");
        assert!(
            (split.input - 200.0).abs() > 1.0,
            "the second model's rate must not apply to the first request: {split:?}"
        );

        // Cached on disk: a reload must not have to replay again, and must keep
        // the same figures.
        let stored = session.session_manager.load(&id).unwrap();
        let reloaded = stored.get_session_info().unwrap();
        assert!((reloaded["cost_split"]["input"].as_f64().unwrap() - 101.0).abs() < 1e-9);
        session.switch_session(&id).unwrap();
        assert!((session.cumulative_cost_split.lock().input - 101.0).abs() < 1e-9);
    }

    #[test]
    fn a_partial_split_is_replaced_by_the_journal() {
        // A split that began mid-session — the first build to accumulate one
        // started counting wherever a session happened to be at the time, so the
        // session's earlier spend is missing from it. Trusting it understates the
        // session (a real one reported ¥0.91 of rows against a ¥9.32 total), so
        // the journal decides instead.
        let mut session = make_legacy_test_session("partial-cost-split");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({
                        "cwd": session.cwd,
                        "model": session.model,
                        // Covers only the tail of the session.
                        "cost_split": {"input": 3.0, "output": 0.0,
                                       "cache_read": 0.0, "cache_write": 0.0},
                    }),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        seed_switching_cost_journal(&session);

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        let replayed = *(session.cumulative_cost_split.lock());
        assert!(
            (replayed.input - 101.0).abs() < 1e-9,
            "the journal covers the whole session: {replayed:?}"
        );
        // Marked complete, so the next load keeps it instead of replaying again.
        let stored = session.session_manager.load(&id).unwrap();
        assert_eq!(
            stored.get_session_info().unwrap()["cost_split_complete"],
            serde_json::Value::Bool(true)
        );
        session.switch_session(&id).unwrap();
        assert!((session.cumulative_cost_split.lock().input - 101.0).abs() < 1e-9);
    }

    #[test]
    fn a_recorded_cost_split_is_kept_as_is() {
        // Sessions written by the current agent carry their own split; loading
        // one must not overwrite it with a replay.
        let mut session = make_legacy_test_session("recorded-cost-split");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({
                        "cwd": session.cwd,
                        "model": session.model,
                        "cost_split": {"input": 7.5, "output": 0.25,
                                       "cache_read": 0.0, "cache_write": 0.0},
                        "cost_split_complete": true,
                    }),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        // A journal that would replay to something else entirely.
        seed_switching_cost_journal(&session);

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        let split = *session.cumulative_cost_split.lock();
        assert!((split.input - 7.5).abs() < 1e-9, "{split:?}");
        assert!((split.output - 0.25).abs() < 1e-9, "{split:?}");
    }

    #[test]
    fn manual_compaction_charges_the_summary_to_the_session() {
        let mut session = make_test_session("manual-summary-usage");
        session
            .tokens_in
            .store(100, std::sync::atomic::Ordering::Relaxed);
        session
            .tokens_out
            .store(20, std::sync::atomic::Ordering::Relaxed);
        *session.cumulative_cost.lock() = 0.125;
        // A split accumulated by earlier requests: the manual compaction writes it
        // with the other counters, and a restart must restore it as it was.
        *session.cumulative_cost_split.lock() = crate::models::CostSplit {
            input: 0.5,
            output: 0.25,
            cache_read: 0.125,
            cache_write: 0.0625,
            ..Default::default()
        };
        session.set_model("glm-4.5v").unwrap();
        session.agent_loop.try_write().unwrap().provider =
            Arc::new(UsageSummaryProvider(FinishReason::Stop));
        let mut messages = vec![
            crate::types::AgentMessage::new_user("user", serde_json::json!("keep my requirement")),
            crate::types::AgentMessage::new_user("assistant", serde_json::json!("verified answer")),
        ];
        for message in &mut messages {
            message.ensure_journal_entry_id();
        }
        let mut entries = vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd":session.cwd,"model":session.model,"tokens_in":100,"tokens_out":20,"total_cost":0.125,"cost_split_complete":true}),
            session.model.clone(),
            session.thinking_level.clone(),
        )];
        entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            ))
            .unwrap();
        *session.messages.write() = messages;
        session.compact("").unwrap();
        // The summary is a model request, so it is billed to the session on top of
        // whatever the session had already spent (the provider reports 100 in, 20 out
        // and 0.125 credit per call). Reporting zero here would hide the real cost.
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            200,
            "the summary request's input tokens must be charged"
        );
        assert_eq!(
            session
                .tokens_out
                .load(std::sync::atomic::Ordering::Relaxed),
            40,
            "the summary request's output tokens must be charged"
        );
        assert_eq!(*session.cumulative_cost.lock(), 0.25);
        let stored = session.session_manager.load(&session.session_id).unwrap();
        let info = stored
            .entries
            .iter()
            .rev()
            .find(|e| e.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
            .unwrap()
            .content
            .as_ref()
            .unwrap();
        assert_eq!(info["tokens_in"], 200);
        assert_eq!(info["tokens_out"], 40);
        assert_eq!(info["tokens_reasoning"], 7);
        assert_eq!(info["tokens_cache_r"], 80);
        assert_eq!(info["tokens_cache_w"], 10);
        assert_eq!(info["total_cost"], 0.25);
        let charged = *session.cumulative_cost_split.lock();
        assert!(
            charged.input >= 0.5
                && charged.output >= 0.25
                && charged.cache_read >= 0.125
                && charged.cache_write >= 0.0625,
            "the summary request must add to the accumulated split, not replace it: {charged:?}"
        );
        for (field, amount) in [
            ("input", charged.input),
            ("output", charged.output),
            ("cache_read", charged.cache_read),
            ("cache_write", charged.cache_write),
        ] {
            assert_eq!(info["cost_split"][field].as_f64().unwrap(), amount);
        }
        let mut restarted = ServerSession::new(
            session.session_id.clone(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(FailingProvider),
                "mock",
            ))),
            session.session_manager.clone(),
            &session.cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            session.model_registry.clone(),
        );
        restarted.switch_session(&session.session_id).unwrap();
        assert_eq!(*restarted.cumulative_cost.lock(), 0.25);
        assert_eq!(restarted.get_session_stats()["providerCredits"], 0.125);
        assert_eq!(restarted.get_session_stats()["creditsPartial"], true);
        assert_eq!(
            restarted.get_session_stats()["tokens"]["reasoningTokens"],
            7
        );
        assert_eq!(
            *restarted.cumulative_cost_split.lock(),
            charged,
            "a restart must keep the accumulated split"
        );
        assert_eq!(
            restarted
                .tokens_in
                .load(std::sync::atomic::Ordering::Relaxed),
            200
        );
        assert_eq!(
            restarted
                .tokens_out
                .load(std::sync::atomic::Ordering::Relaxed),
            40
        );
        assert_eq!(
            restarted
                .tokens_cache_r
                .load(std::sync::atomic::Ordering::Relaxed),
            80
        );
        assert_eq!(
            restarted
                .tokens_cache_w
                .load(std::sync::atomic::Ordering::Relaxed),
            10
        );
        // A durable replay must not charge this model request for a second time.
        restarted.agent_loop.try_write().unwrap().provider = Arc::new(FailingProvider);
        assert_eq!(restarted.compact("").unwrap()["reused"], true);
        assert_eq!(*restarted.cumulative_cost.lock(), 0.25);
        let stored = restarted.session_manager.load(&session.session_id).unwrap();
        assert_eq!(stored.get_session_info().unwrap()["total_cost"], 0.25);
    }

    /// A provider that reports tokens without an authoritative `credit_cost`
    /// (an unpriced gateway) must still be charged from the model's own rates —
    /// both the session totals and the per-category split — instead of being
    /// recorded as a free call.
    #[test]
    fn manual_summary_without_a_reported_price_is_priced_from_the_model_rates() {
        let mut session = make_test_session("manual-summary-estimated-cost");
        {
            let mut registry = session.model_registry.write();
            registry.test_insert(crate::models::Model {
                id: "priced".to_string(),
                name: "priced".to_string(),
                provider: "test".to_string(),
                api: "openai-completions".to_string(),
                base_url: "http://127.0.0.1:1/v1".to_string(),
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                context_window: 1_000_000,
                max_tokens: 4_096,
                cost: crate::models::Cost {
                    input: 1_000.0,
                    output: 2_000.0,
                    cache_read: 500.0,
                    cache_write: 250.0,
                },
                ..Default::default()
            });
        }
        session.model = "test/priced".to_string();
        session.agent_loop.try_write().unwrap().provider = Arc::new(EstimatedCostSummaryProvider);
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        persist_transcript(&session);
        session.compact("").unwrap();

        // Rates are per 1M tokens, and prompt_tokens already contains the cached
        // subset: 10 uncached in, 20 out, 80 cache-read, 10 cache-write.
        let expected = 10.0 / 1_000_000.0 * 1_000.0
            + 20.0 / 1_000_000.0 * 2_000.0
            + 80.0 / 1_000_000.0 * 500.0
            + 10.0 / 1_000_000.0 * 250.0;
        assert_eq!(
            session.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
            100,
            "the unpriced request's tokens must still be charged"
        );
        let charged = *session.cumulative_cost.lock();
        assert!(
            (charged - expected).abs() < 1e-12,
            "the request was not priced from the model rates: {charged}"
        );
        let split = *session.cumulative_cost_split.lock();
        assert!((split.input - 0.01).abs() < 1e-12, "{split:?}");
        assert!((split.output - 0.04).abs() < 1e-12, "{split:?}");
        assert!((split.cache_read - 0.04).abs() < 1e-12, "{split:?}");
        assert!((split.cache_write - 0.0025).abs() < 1e-12, "{split:?}");
        let stored = session.session_manager.load(&session.session_id).unwrap();
        let info = stored.get_session_info().unwrap();
        assert!(
            (info["total_cost"].as_f64().unwrap() - expected).abs() < 1e-12,
            "the estimate must be what the session persisted: {info}"
        );
    }

    /// A session recorded before the split was persisted rebuilds it from the
    /// journal on load, and the rebuilt split must add up to what the session
    /// was actually charged — including the compaction summary, which is a
    /// billed request of its own.
    ///
    /// The summary is charged from an observer (`record_summary_usage`) and used
    /// to reach the counters only through it; if it never reaches the journal,
    /// `replay_cost_split` cannot price it, and the result is cached with
    /// `cost_split_complete = true`, so the understatement never heals (h1-C2).
    #[test]
    fn a_replayed_cost_split_accounts_for_a_compaction_summary() {
        assert_replayed_split_includes_a_compaction_summary("replayed-summary-split", false);
    }

    /// The records that need the replay are the older ones, which also exist in
    /// the legacy (pre-canonical) journal layout — the repair must hold there too.
    #[test]
    fn a_replayed_legacy_cost_split_accounts_for_a_compaction_summary() {
        assert_replayed_split_includes_a_compaction_summary("replayed-summary-split-legacy", true);
    }

    fn assert_replayed_split_includes_a_compaction_summary(id: &str, legacy: bool) {
        let mut session = make_test_session_with_format(id, legacy);
        {
            let mut registry = session.model_registry.write();
            registry.test_insert(crate::models::Model {
                id: "priced".to_string(),
                name: "priced".to_string(),
                provider: "test".to_string(),
                api: "openai-completions".to_string(),
                base_url: "http://127.0.0.1:1/v1".to_string(),
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                context_window: 1_000_000,
                max_tokens: 4_096,
                cost: crate::models::Cost {
                    input: 1_000.0,
                    output: 2_000.0,
                    cache_read: 500.0,
                    cache_write: 250.0,
                },
                ..Default::default()
            });
        }
        session.model = "test/priced".to_string();
        // Reports 100 in / 20 out / 80 cache-read / 10 cache-write and no
        // `credit_cost`, so the session's own total is exactly the sum of the
        // per-category split: any gap between them is a request the split lost.
        session.agent_loop.try_write().unwrap().provider = Arc::new(EstimatedCostSummaryProvider);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
        }
        persist_transcript(&session);
        if legacy {
            // Opening the persisted historical fixture upgrades it and binds
            // the current writer before a new compaction request is admitted.
            session
                .broadcaster
                .configure_journal(&session.session_id, &session.session_manager)
                .unwrap();
            assert!(session.broadcaster.uses_segmented_storage());
        }
        session.compact("").unwrap();

        let total = |split: crate::models::CostSplit| {
            split.input + split.output + split.cache_read + split.cache_write
        };
        let charged = *session.cumulative_cost.lock();
        let live = *session.cumulative_cost_split.lock();
        assert!(
            charged > 0.0,
            "the summary request must be charged to the session: {live:?}"
        );
        assert!(
            (total(live) - charged).abs() < 1e-12,
            "the live split must add up to the charge: {live:?} against {charged}"
        );

        // The record the replay exists for: same counters, no persisted split —
        // what an agent older than the per-request split wrote.
        let mut stored = session.session_manager.load(&session.session_id).unwrap();
        for entry in stored
            .entries
            .iter_mut()
            .filter(|entry| entry.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
        {
            if let Some(object) = entry
                .content
                .as_mut()
                .and_then(|content| content.as_object_mut())
            {
                object.remove("cost_split");
                object.remove("cost_split_complete");
            }
        }
        session.session_manager.save(&stored).unwrap();

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        let replayed = *session.cumulative_cost_split.lock();
        assert_eq!(
            *session.cumulative_cost.lock(),
            charged,
            "the total is authoritative and must survive the reload"
        );
        assert!(
            (total(replayed) - charged).abs() < 1e-12,
            "the replayed split must cover every request the session paid for, \
             the compaction summary included: {replayed:?} against {charged}"
        );
    }

    #[test]
    fn manual_summary_usage_includes_charged_retry_attempts() {
        struct RetrySummaryProvider(std::sync::atomic::AtomicBool);
        #[async_trait::async_trait]
        impl LLMProvider for RetrySummaryProvider {
            async fn stream_model(
                &self,
                request: ModelRequest,
            ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
                if self.0.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    return UsageSummaryProvider(FinishReason::Stop)
                        .stream_model(request)
                        .await;
                }
                let (tx, rx) = mpsc::channel(2);
                tx.try_send(ModelStreamEvent::Usage(crate::types::Usage {
                    prompt_tokens: 50,
                    completion_tokens: 5,
                    credit_cost: Some(0.0625),
                    ..Default::default()
                }))
                .unwrap();
                tx.try_send(ModelStreamEvent::Error {
                    message: "connection reset".into(),
                })
                .unwrap();
                Ok(ReceiverStream::new(rx))
            }
        }
        let mut session = make_test_session("manual-summary-retry");
        session.model = "glm-4.5v".into();
        session.agent_loop.try_write().unwrap().provider = Arc::new(RetrySummaryProvider(
            std::sync::atomic::AtomicBool::new(false),
        ));
        let mut message =
            crate::types::AgentMessage::new_user("user", serde_json::json!("keep this request"));
        message.ensure_journal_entry_id();
        *session.messages.write() = vec![message];
        persist_transcript(&session);
        session.compact("").unwrap();
        let stored = session.session_manager.load(&session.session_id).unwrap();
        let info = stored.get_session_info().unwrap();
        assert_eq!(info["tokens_in"], 150);
        assert_eq!(info["tokens_out"], 25);
        assert_eq!(info["total_cost"], 0.1875);
        assert_eq!(*session.cumulative_cost.lock(), 0.1875);
        let cp = crate::session::latest_context_checkpoint(&stored.entries).unwrap();
        let usage = cp.summary_outcome.unwrap().attempt_usage;
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0].prompt_tokens, 50);
        assert_eq!(usage[1].prompt_tokens, 100);
    }

    #[test]
    fn manual_summary_usage_survives_cancellation_and_fallback() {
        use std::sync::atomic::Ordering;
        for reason in [FinishReason::Cancelled, FinishReason::Length] {
            let mut session = make_test_session("manual-summary-failure");
            session.model = "glm-4.5v".into();
            session.agent_loop.try_write().unwrap().provider =
                Arc::new(UsageSummaryProvider(reason.clone()));
            let mut messages = vec![
                crate::types::AgentMessage::new_user("user", serde_json::json!("requirement")),
                crate::types::AgentMessage::new_user("assistant", serde_json::json!("answer")),
            ];
            for message in &mut messages {
                message.ensure_journal_entry_id();
            }
            *session.messages.write() = messages;
            persist_transcript(&session);
            let mut events = session.broadcaster.subscribe();
            let result = session.compact("");
            let stored = session.session_manager.load(&session.session_id).unwrap();
            let checkpoint = crate::session::latest_context_checkpoint(&stored.entries);
            if reason == FinishReason::Cancelled {
                assert!(result.unwrap_err().to_string().contains("cancelled"));
                assert!(
                    checkpoint.is_none(),
                    "a cancelled summary must never commit a checkpoint"
                );
                assert!(session
                    .agent_loop
                    .try_read()
                    .unwrap()
                    .active_checkpoint
                    .lock()
                    .is_none());
                let mut failed = false;
                while let Ok(event) = events.try_recv() {
                    assert_ne!(event.event_type, "compaction_committed");
                    failed |= event.event_type == "compaction_failed";
                }
                assert!(failed);
            } else {
                let result = result.unwrap();
                let checkpoint = checkpoint.unwrap();
                assert_eq!(checkpoint.algorithm_version, "deterministic-evidence-v1");
                let outcome = &result["summaryOutcome"];
                assert_eq!(outcome["status"], "evidence_only");
                assert!(outcome["fallback_reason"]
                    .as_str()
                    .unwrap()
                    .contains("provider length limit"));
                assert_eq!(outcome["attempt_usage"][0]["credit_cost"], 0.125);
                assert_eq!(
                    serde_json::to_value(&checkpoint.summary_outcome).unwrap(),
                    *outcome
                );
                let committed = std::iter::from_fn(|| events.try_recv().ok())
                    .find(|e| e.event_type == "compaction_committed")
                    .unwrap();
                let data: serde_json::Value = serde_json::from_str(&committed.data).unwrap();
                assert_eq!(data["summary_outcome"], *outcome);
                session.agent_loop.try_write().unwrap().provider = Arc::new(FailingProvider);
                let reused = session.compact("").unwrap();
                assert_eq!(reused["reused"], true);
                assert_eq!(reused["summaryOutcome"], *outcome);
            }
            let info = stored.get_session_info().unwrap();
            assert_eq!(info["tokens_in"], 100);
            assert_eq!(info["tokens_out"], 20);
            assert_eq!(info["tokens_cache_r"], 80);
            assert_eq!(info["tokens_cache_w"], 10);
            assert_eq!(info["total_cost"], 0.125);
            assert_eq!(session.tokens_in.load(Ordering::Relaxed), 100);
            assert_eq!(*session.cumulative_cost.lock(), 0.125);
            session.switch_session(&session.session_id.clone()).unwrap();
            assert_eq!(*session.cumulative_cost.lock(), 0.125);
        }
    }

    #[test]
    fn manual_compaction_summarises_then_replays_without_calling_the_model_again() {
        let mut session = make_test_session("compact");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.agent_loop.try_write().unwrap().provider =
            Arc::new(CountingSummaryProvider(calls.clone()));
        let mut events = session.broadcaster.subscribe();
        session.model = "glm-4.5v".to_string(); // 64k catalog window
        session
            .last_prompt_tokens
            .store(50_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for i in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("question {i}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("answer {i}")),
                        crate::types::ContentBlock::tool_call(
                            format!("read-{i}"),
                            "read",
                            serde_json::json!({"path":"large.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("read-{i}"),
                        format!("tool result {i} ").repeat(2000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
            let mut entries = vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": session.cwd, "model": session.model}),
                session.model.clone(),
                session.thinking_level.clone(),
            )];
            entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
            let snapshot = crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            );
            session.session_manager.save(&snapshot).unwrap();
        }
        // The standalone slash command must work even if this recovered
        // session has not filled its in-memory message cache yet.
        session.messages.write().clear();
        let result = session.compact("").unwrap();
        assert!(result["checkpointId"].as_str().is_some());
        assert!(result["messagesRemoved"].as_i64().unwrap() > 0);
        assert!(result["summary"].is_string());
        let started = events.try_recv().unwrap();
        let committed = events.try_recv().unwrap();
        assert_eq!(started.event_type, "compaction_started");
        assert_eq!(committed.event_type, "compaction_committed");
        let started_data: serde_json::Value = serde_json::from_str(&started.data).unwrap();
        let committed_data: serde_json::Value = serde_json::from_str(&committed.data).unwrap();
        assert_eq!(started_data["operation_id"], committed_data["operation_id"]);
        assert_eq!(result["summaryOutcome"]["status"], "generated");
        assert_eq!(committed_data["summary_outcome"], result["summaryOutcome"]);
        // The first pass asks the model for exactly one handoff summary; the replay
        // must reuse the recorded checkpoint and ask for nothing.
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "manual compaction must consult the summary model once"
        );
        let summary = result["summary"].as_str().unwrap();
        assert!(
            summary.contains("Deterministic tool-evidence index"),
            "the deterministic evidence index must still be present"
        );
        assert!(
            summary.contains("Model handoff summary"),
            "the model summary must be committed beside the evidence index"
        );
        let repeated = session.compact("").unwrap();
        assert_eq!(repeated["checkpointId"], result["checkpointId"]);
        assert_eq!(repeated["reused"], true);
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "a replayed compaction must not summarise again"
        );
        assert_eq!(
            session
                .session_manager
                .load(&session.session_id)
                .unwrap()
                .entries
                .iter()
                .filter(|e| e.entry_type == crate::session::ENTRY_TYPE_COMPACTION)
                .count(),
            1
        );
        // Fresh runtime, no in-memory request cache and a provider that fails
        // if called. The previously retained tail must NOT be compressed again.
        let mut restarted = ServerSession::new(
            session.session_id.clone(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(FailingProvider),
                "mock",
            ))),
            session.session_manager.clone(),
            &session.cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            session.model_registry.clone(),
        );
        restarted.model = session.model.clone();
        let restored = restarted.compact("").unwrap();
        assert_eq!(restored["checkpointId"], result["checkpointId"]);
        assert_eq!(restored["reused"], true);
        assert_eq!(restored["summaryOutcome"], result["summaryOutcome"]);
    }

    #[test]
    fn repeated_manual_compaction_after_restart_uses_persisted_checkpoint() {
        let mut session = make_test_session("compact-restart");
        session.agent_loop.try_write().unwrap().provider = Arc::new(SummaryProvider);
        session.model = "glm-4.5v".to_string();
        {
            let mut messages = session.messages.write();
            for (role, text) in [
                ("user", "test the tools"),
                ("assistant", "I will test them"),
                ("user", "continue"),
                ("assistant", "all tool tests passed"),
            ] {
                messages.push(crate::types::AgentMessage {
                    role: role.to_string(),
                    content: vec![crate::types::ContentBlock::text(text)],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
            let mut entries = vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": session.cwd, "model": session.model}),
                session.model.clone(),
                session.thinking_level.clone(),
            )];
            entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
            let snapshot = crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                entries,
            );
            session.session_manager.save(&snapshot).unwrap();
        }
        let first = session.compact("").unwrap();
        assert!(first["checkpointId"].as_str().is_some());

        // Simulate an Agent restart: construct a fresh ServerSession against
        // the same persisted JSONL, with an empty in-memory message cache and a
        // provider that would fail if a second summary request were attempted.
        // The durable checkpoint must be enough to recognize a consecutive
        // manual compaction as a clean no-op across process boundaries.
        let mut restarted = ServerSession::new(
            session.session_id.clone(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(FailingProvider),
                "mock",
            ))),
            session.session_manager.clone(),
            &session.cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            session.model_registry.clone(),
        );
        restarted.model = session.model.clone();
        let persisted = restarted
            .session_manager
            .load(&restarted.session_id)
            .unwrap();
        let persisted_checkpoint =
            crate::session::latest_context_checkpoint(&persisted.entries).unwrap();
        let restored_messages =
            crate::session::entries_to_agent_messages(&persisted.entries, false);
        let restored_prompt = crate::compaction::project_prompt_context(
            &restored_messages,
            Some(&persisted_checkpoint),
            None,
            64_000,
        );
        assert_eq!(restored_prompt.messages.len(), 5);
        assert_eq!(restored_prompt.messages[0].message.text(), "test the tools");
        assert_eq!(
            restored_prompt.messages[3].message.text(),
            "all tool tests passed"
        );
        assert_eq!(
            restored_prompt.messages[4]
                .message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("internal_context_checkpoint")),
            Some(&serde_json::Value::Bool(true)),
        );
        let mut restarted_events = restarted.broadcaster.subscribe();
        let repeated = restarted.compact("").unwrap();
        assert_eq!(repeated["alreadyCompacted"], true);
        assert_eq!(repeated["messagesRemoved"], 0);
        assert!(restarted_events.try_recv().is_err());
    }

    #[tokio::test]
    async fn model_context_downshift_defers_compaction_until_llm_preflight() {
        let mut session = make_test_session("model-downshift");
        let model = |id: &str, context_window: i32| crate::models::Model {
            id: id.to_string(),
            name: id.to_string(),
            provider: "test".to_string(),
            api: "openai-completions".to_string(),
            base_url: "http://127.0.0.1:1/v1".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            context_window,
            max_tokens: 4_096,
            ..Default::default()
        };
        {
            let mut registry = session.model_registry.write();
            registry.test_insert(model("large", 200_000));
            registry.test_insert(model("small", 32_000));
        }
        session.model = "test/large".to_string();
        {
            let mut loop_ = session.agent_loop.try_write().unwrap();
            loop_.model = "large".to_string();
            loop_.provider = Arc::new(SummaryProvider);
        }
        session
            .last_prompt_tokens
            .store(100_000, std::sync::atomic::Ordering::Relaxed);
        {
            let mut messages = session.messages.write();
            for index in 0..5 {
                messages.push(crate::types::AgentMessage::new_user(
                    "user",
                    serde_json::json!(format!("history question {index}")),
                ));
                messages.push(crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::text(format!("history answer {index}")),
                        crate::types::ContentBlock::tool_call(
                            format!("call-{index}"),
                            "read",
                            serde_json::json!({"path":"history.rs"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                });
                messages.push(crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        format!("call-{index}"),
                        format!("history {index} ").repeat(4_000),
                        false,
                    )],
                    ..Default::default()
                });
            }
            for message in messages.iter_mut() {
                message.ensure_journal_entry_id();
            }
            let mut entries = vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": session.cwd, "model": session.model}),
                session.model.clone(),
                session.thinking_level.clone(),
            )];
            entries.extend(messages.iter().map(crate::session::agent_message_to_entry));
            session
                .session_manager
                .save(&crate::session::Session::snapshot(
                    session.session_id.clone(),
                    session.cwd.clone(),
                    session.model.clone(),
                    String::new(),
                    String::new(),
                    entries,
                ))
                .unwrap();
        }

        session.set_model("test/small").unwrap();

        let loaded = session.session_manager.load(&session.session_id).unwrap();
        assert!(
            crate::session::latest_context_checkpoint(&loaded.entries).is_none(),
            "selecting a model must not compact history before an LLM request"
        );
        assert_eq!(session.model, "test/small");
        assert_eq!(session.agent_loop.try_read().unwrap().model, "small");

        // The first actual request under the selected model performs the
        // threshold check and commits the checkpoint before calling the model.
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.agent_loop.try_write().unwrap().provider = Arc::new(SummaryProvider);
        let lease = session
            .prompt("next interaction", &[], &[], Some("run-after-switch"), None)
            .unwrap();
        // Liveness only: this asserts the run reaches a terminal state, and an
        // instrumented parallel run of the whole crate can take far longer
        // than the 2 s that flaked here (observed `Elapsed(())` under llvm-cov).
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(lease.run_id, "run-after-switch");

        let loaded = session.session_manager.load(&session.session_id).unwrap();
        let checkpoint = crate::session::latest_context_checkpoint(&loaded.entries).unwrap();
        assert_eq!(
            checkpoint.trigger,
            crate::compaction::CompactionTrigger::ModelContextDownshift
        );
        assert_eq!(
            checkpoint.phase,
            Some(crate::compaction::CompactionPhase::PreTurn)
        );
        assert_eq!(checkpoint.context_window, 32_000);
    }

    #[test]
    fn execute_shell_captures_stderr() {
        let session = make_test_session("stderr");
        std::fs::create_dir_all(&session.cwd).unwrap();
        let result = session
            .execute_shell(
                "echo out; echo err 1>&2",
                future_rpc::command_policy::SHELL_EXECUTION_TIMEOUT,
            )
            .unwrap();
        let output = result["output"].as_str().unwrap();
        assert!(output.contains("out"), "{output}");
        assert!(output.contains("err"), "{output}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scheduler_worker_starts_queued_run_after_completion() {
        use crate::{
            llm::schema::{FinishReason, ModelRequest, ModelStreamEvent},
            types::LLMProvider,
        };
        use tokio_stream::wrappers::ReceiverStream;

        struct GateProvider {
            gate: Arc<tokio::sync::Notify>,
            calls: std::sync::atomic::AtomicUsize,
        }
        #[async_trait::async_trait]
        impl LLMProvider for GateProvider {
            async fn stream_model(
                &self,
                _request: ModelRequest,
            ) -> anyhow::Result<ReceiverStream<ModelStreamEvent>> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.calls.load(std::sync::atomic::Ordering::SeqCst) == 1 {
                    self.gate.notified().await;
                }
                let (tx, rx) = mpsc::channel(2);
                let _ = tx.try_send(ModelStreamEvent::TextDelta {
                    id: "text".into(),
                    text: "reply".to_string(),
                });
                let _ = tx.try_send(ModelStreamEvent::Finish {
                    reason: FinishReason::Stop,
                    usage: None,
                });
                drop(tx);
                Ok(ReceiverStream::new(rx))
            }
        }

        let gate = Arc::new(tokio::sync::Notify::new());
        let provider = Arc::new(GateProvider {
            gate: gate.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let cwd = test_workspace();
        std::fs::create_dir_all(&cwd).unwrap();
        let session = Arc::new(parking_lot::RwLock::new(ServerSession::new(
            "chain".to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(provider, "mock"))),
            Arc::new(Manager::new(test_session_dir())),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        )));
        ServerSession::ensure_scheduler_worker(&session);
        // First prompt starts (gated); second queues behind it.
        session
            .write()
            .prompt("first", &[], &[], None, None)
            .unwrap();
        let ack = session
            .write()
            .enqueue_prompt(
                "second",
                &[],
                &[],
                None,
                "req-2",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
        assert_eq!(ack.accepted_state, crate::runtime::RunAcceptedState::Queued);
        // Release the first run; the completion wake starts the second.
        gate.notify_one();
        for _ in 0..500 {
            let count = session
                .read()
                .messages
                .read()
                .iter()
                .filter(|m| m.role == "assistant")
                .count();
            if count >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let assistant_count = session
            .read()
            .messages
            .read()
            .iter()
            .filter(|m| m.role == "assistant")
            .count();
        assert_eq!(assistant_count, 2, "both runs completed");
    }
    /// A session whose pricing journal cannot be read still opens: the replayed
    /// cost split falls back to the default rather than failing the switch,
    /// because a damaged event table must not make the whole session unusable —
    /// and the fallback is a whole default, never a partially-read figure a
    /// client could be shown.
    #[test]
    fn a_session_whose_pricing_journal_is_unreadable_opens_with_a_default_split() {
        let mut session = make_legacy_test_session("cost-unreadable");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        // A record with no cached split puts the load on the *replay* path: a
        // complete cached split would be trusted and the journal never read.
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": session.model}),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        session
            .session_manager
            .storage()
            .unwrap()
            .append_event(
                &session.session_id,
                serde_json::json!({
                    "run_id": "run-1", "epoch": 1, "idx": 0, "event_type": "usage",
                    "data": serde_json::json!({
                        "type": "usage",
                        "usage": { "prompt_tokens": 1_000_000, "completion_tokens": 0 }
                    })
                    .to_string(),
                }),
            )
            .unwrap();
        // The event table is gone: reading is now an error, not an empty result.
        session
            .session_manager
            .prepare_session(&session.session_id)
            .unwrap();
        session
            .session_manager
            .test_execute("DROP TABLE run_pricing");

        let id = session.session_id.clone();
        session
            .switch_session(&id)
            .expect("a damaged pricing journal must not fail the session open");
        let split = *session.cumulative_cost_split.lock();
        assert_eq!(
            split,
            crate::models::CostSplit::default(),
            "an unreadable journal yields the default split, never a partial one: {split:?}"
        );
    }

    /// The two journal shapes the replay must accept beyond its own wire format:
    /// `data` carried as an **object** (rows written by an older build, where
    /// `data` was not yet a JSON string) and an event type it does not price
    /// (skipped, not mistaken for a usage row).
    #[test]
    fn the_replay_reads_object_style_data_and_ignores_unpriced_event_types() {
        let mut session = make_legacy_test_session("object-style-cost-journal");
        session.model = "test/cheap".to_string();
        session.model_registry = two_priced_models();
        session
            .session_manager
            .seed_legacy_fixture(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                session.model.clone(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": session.cwd, "model": session.model}),
                    session.model.clone(),
                    session.thinking_level.clone(),
                )],
            ))
            .unwrap();
        let storage = session.session_manager.storage().unwrap();
        storage
            .append_event(
                &session.session_id,
                serde_json::json!({
                    "run_id": "run-1", "epoch": 1, "idx": 0, "event_type": "text_chunk",
                    "data": serde_json::json!({"text": "hello"}).to_string(),
                }),
            )
            .unwrap();
        storage
            .append_event(
                &session.session_id,
                serde_json::json!({
                    "run_id": "run-1", "epoch": 1, "idx": 1, "event_type": "usage",
                    "data": {
                        "type": "usage",
                        "usage": { "prompt_tokens": 1_000_000, "completion_tokens": 0 }
                    },
                }),
            )
            .unwrap();

        let id = session.session_id.clone();
        session.switch_session(&id).unwrap();
        let split = *session.cumulative_cost_split.lock();
        // `test/cheap` prices input at 1.0 per token.
        assert!(
            (split.input - 1.0).abs() < 1e-9,
            "the object-style usage row is priced like any other: {split:?}"
        );
    }

    /// A session with `runs` queued behind one active run, each with its durable
    /// receipt — the state the shutdown path finds on a busy session.
    ///
    /// The active run is what keeps `flush_cancelled_receipts_when_idle` from
    /// finishing the receipts immediately, so the recorded `cancel_requested`
    /// state stays observable.
    fn session_with_queued_receipts(
        id: &str,
        runs: &[&str],
        ephemeral: bool,
    ) -> (ServerSession, Arc<Manager>) {
        let cwd = test_workspace();
        let manager = Arc::new(Manager::new(std::path::Path::new(&cwd).join("sessions")));
        let mut session = ServerSession::new(
            id.to_string(),
            Arc::new(tokio::sync::RwLock::new(Loop::new(
                Arc::new(EmptyProvider),
                "mock",
            ))),
            manager.clone(),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        session.set_ephemeral(ephemeral).unwrap();
        std::fs::create_dir_all(&session.cwd).unwrap();
        session
            .runtime
            .begin(Some("run-active"), Some("request-active"))
            .unwrap();
        for (index, run) in runs.iter().enumerate() {
            let request = format!("request-{run}");
            session
                .scheduler
                .accept(
                    &request,
                    Some(run),
                    crate::runtime::BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"message": run}),
                )
                .unwrap();
            let mut user = crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!(format!("queued {run}")),
            );
            user.meta = Some(serde_json::json!({"run_id": run}));
            manager
                .record_queued_receipt(
                    id,
                    &request,
                    &crate::runtime::RunAck::queued(run.to_string(), index as u64 + 1, 1),
                    "fingerprint",
                    &serde_json::json!({"message": run}),
                    &user,
                )
                .unwrap();
        }
        (session, manager)
    }

    /// Every queued run of one session is recorded in a single write.
    ///
    /// One receipt write per session is what the shutdown path needs: a busy
    /// session owns many queued runs, and a transaction per run is what made
    /// cancelling them overrun its stage budget.
    #[test]
    fn cancelling_every_queued_run_records_all_receipts_in_one_write() {
        let runs = ["run-a", "run-b", "run-c"];
        let (mut session, manager) = session_with_queued_receipts("batch-cancel", &runs, false);
        let cancelled =
            session.cancel_all_queued_runs(crate::runtime::QueuedCancellationReason::Cancelled);
        assert_eq!(cancelled.len(), runs.len());
        session.persistence.barrier().unwrap();
        assert_eq!(
            manager
                .storage()
                .unwrap()
                .receipt_statuses(&session.session_id),
            vec!["cancel_requested"; runs.len()],
            "every queued receipt must be marked cancel_requested"
        );
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    /// A batch that cannot be recorded records nothing.
    ///
    /// This is what one transaction buys, and it is the difference a test can
    /// see: with a single row refusing, a per-run loop would already have
    /// committed the rows before it, leaving the journal half-cancelled. Here all
    /// three receipts stay `queued`, so a restart recovers all three inputs.
    #[test]
    fn a_refused_batch_leaves_every_receipt_queued() {
        let runs = ["run-a", "run-b", "run-c"];
        let (mut session, manager) = session_with_queued_receipts("batch-refused", &runs, false);
        manager.test_execute(
            "CREATE TRIGGER refuse_run_b BEFORE UPDATE ON queued_run_receipts
                 WHEN NEW.run_id='run-b' BEGIN SELECT RAISE(ABORT,'injected'); END",
        );
        // The in-memory queue is still cancelled; only the durable record fails.
        let cancelled =
            session.cancel_all_queued_runs(crate::runtime::QueuedCancellationReason::Cancelled);
        assert_eq!(cancelled.len(), runs.len());
        session.persistence.barrier().unwrap();
        assert_eq!(
            manager
                .storage()
                .unwrap()
                .receipt_statuses(&session.session_id),
            vec!["queued"; runs.len()],
            "a refused batch must not commit any of its rows"
        );
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    /// An ephemeral session keeps no durable receipt of a cancellation.
    #[test]
    fn an_ephemeral_session_records_no_cancellation() {
        let runs = ["run-a", "run-b"];
        let (mut session, manager) = session_with_queued_receipts("batch-ephemeral", &runs, true);
        let cancelled =
            session.cancel_all_queued_runs(crate::runtime::QueuedCancellationReason::Cancelled);
        assert_eq!(cancelled.len(), runs.len());
        assert_eq!(
            manager
                .storage()
                .unwrap()
                .receipt_statuses(&session.session_id),
            vec!["queued"; runs.len()],
            "an ephemeral session writes no receipt"
        );
        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    /// A stop that arrives while the run is still inside startup's recovery
    /// delay has nothing live to interrupt, so it has to be written down — and a
    /// stop naming a run that already settled must not write a second terminal.
    #[tokio::test]
    async fn a_stop_is_durable_before_recovery_and_a_noop_after_a_settled_run() {
        let mut session = make_persistent_test_session("stop-before-recovery");
        std::fs::create_dir_all(&session.cwd).unwrap();
        session.set_auto_retry(false);
        // An empty conversation exists on disk; its run began before the crash
        // and never committed a terminal.
        session
            .session_manager
            .save(&crate::session::Session::snapshot(
                session.session_id.clone(),
                session.cwd.clone(),
                "mock".to_string(),
                String::new(),
                String::new(),
                Vec::new(),
            ))
            .unwrap();
        session
            .session_manager
            .append_entries(
                &session.session_id,
                &[crate::session::SessionEntry::run_started("crashed-run", 99)],
            )
            .unwrap();
        assert_eq!(
            session
                .session_manager
                .resumable_run_id(&session.session_id)
                .unwrap(),
            Some("crashed-run".to_string())
        );
        assert!(
            session.runtime.snapshot().is_none(),
            "nothing is running yet: the recovery delay owns the run"
        );

        // The stop is recorded as a cancelled terminal, so recovery can no
        // longer start the run moments later.
        session.abort_run(None).unwrap();
        assert_eq!(
            session
                .session_manager
                .resumable_run_id(&session.session_id)
                .unwrap(),
            None,
            "a stopped run must not be resumable"
        );
        let loaded = session.session_manager.load(&session.session_id).unwrap();
        let terminal = loaded.entries.last().expect("terminal record");
        assert_eq!(terminal.entry_type, crate::session::ENTRY_TYPE_RUN_TERMINAL);
        let content = terminal.content.as_ref().expect("terminal content");
        assert_eq!(content["run_id"], "crashed-run");
        assert_eq!(content["state"], crate::session::RUN_STATE_CANCELLED);
        assert_eq!(content["error"], "Stopped by user before recovery");
        // Only one terminal was written for that run.
        let terminals = loaded
            .entries
            .iter()
            .filter(|entry| {
                entry.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL
                    && entry
                        .content
                        .as_ref()
                        .is_some_and(|content| content["run_id"] == "crashed-run")
            })
            .count();
        assert_eq!(terminals, 1);

        // A run that already settled needs no marker: the stop is a no-op and
        // does not append anything.
        session
            .prompt("first", &[], &[], Some("run-done"), None)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.runtime.snapshot().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let before = session
            .session_manager
            .load(&session.session_id)
            .unwrap()
            .entries
            .len();
        session.abort_run(Some("run-done")).unwrap();
        let after = session
            .session_manager
            .load(&session.session_id)
            .unwrap()
            .entries
            .len();
        assert_eq!(before, after, "a settled run gets no second terminal");

        let _ = std::fs::remove_dir_all(&session.cwd);
    }

    /// The idle-history release is a 30 s sleep, so it is driven on a paused
    /// clock: a session with no work and no subscribers drops its in-memory
    /// history, and a session that is still busy keeps it.
    #[tokio::test(start_paused = true)]
    async fn an_idle_session_releases_its_history_after_the_delay() {
        let session = make_persistent_test_session("idle-release");
        session
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("hi"),
            ));
        assert_eq!(session.messages.read().len(), 1);
        let shared = Arc::new(parking_lot::RwLock::new(session));
        schedule_idle_history_release(Arc::downgrade(&shared));
        // Let the spawned task reach its sleep before the clock moves: a timer
        // that has not been registered cannot be woken by .
        tokio::task::yield_now().await;
        tokio::time::advance(IDLE_HISTORY_RELEASE + std::time::Duration::from_secs(1)).await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert!(
            shared.read().messages.read().is_empty(),
            "an idle session must release its in-memory history"
        );
        assert!(!shared.read().history_loaded, "and mark it stale");

        // A session that is still active keeps its history.
        let busy = make_persistent_test_session("idle-release-busy");
        busy.messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("hi"),
            ));
        // A live SSE client is what "in use" means here.
        let _subscriber = busy.broadcaster.subscribe();
        let shared = Arc::new(parking_lot::RwLock::new(busy));
        schedule_idle_history_release(Arc::downgrade(&shared));
        tokio::task::yield_now().await;
        tokio::time::advance(IDLE_HISTORY_RELEASE + std::time::Duration::from_secs(1)).await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            shared.read().messages.read().len(),
            1,
            "a session with a started run must keep its history"
        );

        // Without a runtime the scheduling call is a no-op instead of a panic.
        let idle = make_persistent_test_session("idle-release-sync");
        idle.messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("hi"),
            ));
        let shared = Arc::new(parking_lot::RwLock::new(idle));
        std::thread::spawn({
            let weak = Arc::downgrade(&shared);
            move || schedule_idle_history_release(weak)
        })
        .join()
        .unwrap();
        assert_eq!(shared.read().messages.read().len(), 1);
    }

    /// A store that cannot settle cancelled receipts pauses the scheduler
    /// instead of starting the next queued run on top of them: the queue is left
    /// exactly as it was, and the next call (once the store recovers) dequeues.
    #[test]
    fn a_store_that_cannot_settle_cancelled_receipts_pauses_the_scheduler() {
        let session = make_persistent_test_session("pause-on-cancelled-receipts");
        let manager = session.session_manager.clone();
        // One cancelled receipt for this session, and two queued runs to dequeue.
        let ack = crate::runtime::RunAck::queued("cancelled-run".into(), 1, 1);
        let user: crate::session::SessionEntry = serde_json::from_value(serde_json::json!({
            "id":"u-cancelled","type":"user","role":"user",
            "timestamp":"2026-10-26T00:00:01Z","meta":{"run_id":"cancelled-run"},"content":"q"
        }))
        .unwrap();
        manager
            .record_queued_receipt(
                "pause-on-cancelled-receipts",
                "req-cancelled",
                &ack,
                "fingerprint",
                &serde_json::json!({}),
                &user,
            )
            .unwrap();
        manager
            .cancel_queued_receipt("pause-on-cancelled-receipts", "cancelled-run")
            .unwrap();
        for (request, run) in [("req-a", "run-a"), ("req-b", "run-b")] {
            session
                .scheduler
                .accept(
                    request,
                    Some(run),
                    crate::runtime::BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"message": request}),
                )
                .unwrap();
        }
        assert_eq!(session.scheduler.queued().len(), 2);
        let store = manager.storage().unwrap().clone();
        store
            .db
            .call(|db| {
                db.execute_batch(
                    "CREATE TRIGGER refuse_receipt_settle BEFORE UPDATE ON queued_run_receipts \
                     BEGIN SELECT RAISE(ABORT,'injected receipt settle failure'); END;",
                )?;
                Ok(())
            })
            .unwrap();
        let lease = crate::runtime::RunLease {
            run_id: "run-a".to_string(),
            epoch: 1,
            run_sequence: Some(0),
        };
        let mut session = session;
        session.on_scheduled_run_finished(&lease);
        assert_eq!(
            session.scheduler.queued().len(),
            2,
            "a paused scheduler must not dequeue"
        );
        assert!(session.scheduler.active().is_none());
        // A store that can settle them again lets the scheduler continue.
        store
            .db
            .call(|db| {
                db.execute_batch("DROP TRIGGER refuse_receipt_settle")?;
                Ok(())
            })
            .unwrap();
        session.on_scheduled_run_finished(&lease);
        assert!(
            session.scheduler.queued().len() < 2 || session.scheduler.active().is_some(),
            "the scheduler must continue once the store recovers"
        );
    }

    /// Cancelling a queued run marks its receipt first: if the store refuses
    /// that, the run stays queued and the client is told the store failed,
    /// instead of the queue forgetting an input whose receipt still says queued.
    #[test]
    fn cancelling_a_queued_run_keeps_it_when_the_receipt_cannot_be_marked() {
        let session = make_persistent_test_session("cancel-queued-run");
        let ack = session
            .scheduler
            .accept(
                "req-cancel",
                Some("run-cancel"),
                crate::runtime::BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"message": "cancel me"}),
            )
            .unwrap();
        assert_eq!(session.scheduler.queued().len(), 1);
        // The queued input has its durable receipt — that is the row the
        // cancellation has to mark.
        let user: crate::session::SessionEntry = serde_json::from_value(serde_json::json!({
            "id":"u-cancel","type":"user","role":"user",
            "timestamp":"2026-10-26T00:00:01Z","meta":{"run_id":"run-cancel"},"content":"cancel me"
        }))
        .unwrap();
        session
            .session_manager
            .record_queued_receipt(
                "cancel-queued-run",
                "req-cancel",
                &ack,
                "fingerprint",
                &serde_json::json!({}),
                &user,
            )
            .unwrap();
        let store = session.session_manager.storage().unwrap().clone();
        const REFUSE_CANCEL: &str =
            "CREATE TRIGGER refuse_receipt_cancel BEFORE UPDATE ON queued_run_receipts \
             BEGIN SELECT RAISE(ABORT,'injected receipt cancel failure'); END;";
        store
            .db
            .call(|db| Ok(db.execute_batch(REFUSE_CANCEL)?))
            .unwrap();
        let mut session = session;
        let error = session
            .cancel_queued_run(
                "run-cancel",
                crate::runtime::QueuedCancellationReason::Cancelled,
            )
            .unwrap_err();
        let unavailable = matches!(
            error,
            crate::runtime::RunQueueError::PersistenceUnavailable(_)
        );
        assert!(
            unavailable,
            "the cancellation must report the store failure: {error:?}"
        );
        assert_eq!(
            session.scheduler.queued().len(),
            1,
            "the run must stay queued when its receipt could not be marked"
        );
        // Once the store accepts the mark, the cancellation goes through.
        store
            .db
            .call(|db| {
                db.execute_batch("DROP TRIGGER refuse_receipt_cancel")?;
                Ok(())
            })
            .unwrap();
        let cancelled = session
            .cancel_queued_run(
                "run-cancel",
                crate::runtime::QueuedCancellationReason::Cancelled,
            )
            .unwrap();
        assert_eq!(cancelled.run_id, "run-cancel");
        assert!(session.scheduler.queued().is_empty());
    }

    /// The checkpoint fallback is for cold handles only: a directly scheduled
    /// run can arrive before history was ever loaded, so the first call reads the
    /// transcript and marks itself done, and every later call is a no-op.
    #[test]
    fn a_cold_handle_recovers_its_checkpoint_once_and_then_reports_itself_loaded() {
        use std::sync::atomic::Ordering;
        let mut session = make_persistent_test_session("checkpoint-once");
        // A handle starts with its checkpoint already resolved; the fallback is
        // what a stale handle uses after its cached history was released.
        assert!(session.checkpoint_loaded.load(Ordering::Acquire));
        session.mark_history_stale();
        assert!(!session.checkpoint_loaded.load(Ordering::Acquire));
        assert!(session.active_checkpoint.lock().is_none());
        let snapshot = crate::session::Session::snapshot(
            "checkpoint-once".to_string(),
            session.cwd.clone(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )],
        );
        session.session_manager.save(&snapshot).unwrap();

        session.ensure_checkpoint_loaded().unwrap();
        assert!(
            session.checkpoint_loaded.load(Ordering::Acquire),
            "the fallback marks itself loaded"
        );
        // This conversation carries no compaction checkpoint, so the recovery is
        // "none found" rather than an error, and the lock is explicitly reset.
        assert!(session.active_checkpoint.lock().is_none());

        // The second call must not read again: a checkpoint written afterwards is
        // deliberately not picked up on the hot path.
        session
            .session_manager
            .storage()
            .unwrap()
            .replace(
                "checkpoint-once",
                vec![serde_json::json!({
                    "id":"torn","type":"compaction","role":"system",
                    "timestamp":"2026-10-28T00:00:00Z",
                    "content":{"summary":"[checkpoint]"},
                })],
            )
            .unwrap();
        session.ensure_checkpoint_loaded().unwrap();
        assert!(
            session.active_checkpoint.lock().is_none(),
            "the once-only fallback did not re-read the transcript"
        );
    }
}
