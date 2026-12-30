// P1-1 + G-16 + G12 projection-only events: read from
//!
//!   registry.json    — known goals (id, objective, cwd, status, authority)
//!   <goal>/events.jsonl   — append-only event ledger (the canonical truth)
//!   <goal>/runs.jsonl     — run history (spend ledger)
//!   backups/<ts>/    — point-in-time snapshots (loopx backup / restore)
//!
//! Active state is a READ MODEL rebuilt by replaying the event ledger; the
//! projection-gap check detects when the active-state Next Action drifts from
//! the todo frontier (LoopX: state_projection_gap → self-repair). Appends are
//! guarded by an advisory file lock so concurrent processes cannot interleave
//! a line (LoopX: file_lock).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::state::{Goal, RunRecord, Todo, TodoStatus};
use crate::work_items::direction::DirectionProposal;

const REGISTRY_FILE: &str = "registry.json";
const EVENTS_FILE: &str = "events.jsonl";
const RUNS_FILE: &str = "runs.jsonl";
const NEXT_ACTION_FILE: &str = "next_action.txt";
/// When `next_action.txt` was written, as Unix seconds in the file's *content*.
///
/// Beside the projection rather than in it, because that file is read back
/// verbatim as the next-action text. It exists because the projection's
/// modification time is the file system's stamp, and a `next_action.txt` on a
/// share whose clock disagrees with this machine would otherwise date active
/// state by a clock the ledger never used (see `runtime::stale_latest_run`). The
/// content is written by the same process, from the same clock, as the ledger's
/// run records.
pub(crate) const NEXT_ACTION_STAMP_FILE: &str = "next_action.stamp";
const BACKUPS_DIR: &str = "backups";
const SCHEMA_FILE: &str = "schema.json";
/// Per-goal ledger read diagnostics (O1): written when the read path skips
/// lines carrying event kinds this binary does not know (a newer binary
/// wrote the ledger). Surfaced by `status` / `diagnose` / `store verify`.
const READ_DIAGNOSTICS_FILE: &str = "read_diagnostics.json";

// ── Event ledger ───────────────────────────────────────────────────────────

/// Current event-store schema version (G-6). Bumped whenever the event
/// surface changes shape; legacy ledgers carry `future_goal_event_store_v0` and
/// are migrated through [`crate::migration::migration_steps`] on read.
///
/// The `future_goal_` prefix is a frozen wire identifier that predates the
/// loop → goal rename; rewriting it would stop existing ledgers from
/// resolving, so it is deliberately left alone.
pub const EVENT_STORE_SCHEMA_VERSION: &str = "future_goal_event_store_v1";
/// The pre-G-3 ledger schema (plain `{"kind": ...}` lines, no event ids).
pub const LEGACY_EVENT_STORE_SCHEMA_VERSION: &str = "future_goal_event_store_v0";
/// Producer tag for ordinary kernel appends (reference default producer).
pub const DEFAULT_EVENT_PRODUCER: &str = "loopx.event_sourced_state";

/// The persisted ledger line (G-3): the event plus its content-derived id
/// and optional provenance. `#[serde(flatten)]` keeps the on-disk shape
/// `{"event_id": "...", "kind": "...", ...}` — the `kind` tag merges into
/// the same object, so legacy readers that ignore unknown fields still parse
/// new lines and new readers default `event_id` for legacy lines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredEvent {
    #[serde(default)]
    pub event_id: String,
    #[serde(default)]
    pub producer: Option<String>,
    /// G-3 backfill provenance (source file / section / line).
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub source_section: Option<String>,
    #[serde(default)]
    pub source_line: Option<u64>,
    /// G-4 privacy level of the event payload (`public_safe` /
    /// `local_private` / `private_pointer`).
    #[serde(default)]
    pub privacy: Option<String>,
    /// Reserved fencing token (schema reservation only — NOT enforced): a
    /// monotonically increasing per-ledger token a future fencing authority
    /// will issue to writers so a stale/zombie writer can be fenced off in a
    /// multi-replica deployment. Kernel appends never populate it and no
    /// validation rejects missing/regressing tokens yet; old ledger lines
    /// read as `None`, and `None` is omitted from serialization so the
    /// on-disk line shape is byte-identical to pre-reservation ledgers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fencing_token: Option<u64>,
    #[serde(flatten)]
    pub event: Event,
}

impl StoredEvent {
    /// The event id, falling back to a content-derived id for legacy lines
    /// that predate G-3 (stable across replays once migrated).
    pub fn effective_id(&self) -> String {
        if self.event_id.is_empty() {
            derive_event_id(&self.event)
        } else {
            self.event_id.clone()
        }
    }
}

/// FNV-1a 64-bit content digest (deterministic across processes and Rust
/// versions — the identity anchor for event ids). 16 hex chars.
pub fn content_digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Content-derived event id (G-3): `evt-<digest16>` over the canonical event
/// JSON — identical events produce identical ids (idempotency), differing
/// content under the same id is a conflict (StateEventConflictError).
pub fn derive_event_id(event: &Event) -> String {
    let json = serde_json::to_string(event).unwrap_or_default();
    format!("evt-{}", &content_digest(json.as_bytes())[..16])
}

/// Same derivation over a raw ledger line (used by the migration path where
/// the line has not been parsed into a typed [`Event`] yet).
pub fn derive_event_id_from_value(value: &serde_json::Value) -> String {
    let json = serde_json::to_string(value).unwrap_or_default();
    format!("evt-{}", &content_digest(json.as_bytes())[..16])
}

/// Strip the envelope fields so fingerprints compare event CONTENT only
/// (idempotent re-append must ignore producer/source/privacy differences).
fn event_part(value: &serde_json::Value) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if let Some(obj) = value.as_object() {
        for (key, value) in obj {
            if !matches!(
                key.as_str(),
                "event_id"
                    | "producer"
                    | "source_ref"
                    | "source_section"
                    | "source_line"
                    | "privacy"
                    // Fencing tokens are writer metadata, not event content:
                    // a re-append that differs only in the token stays an
                    // idempotent no-op (same envelope rule as `producer`).
                    | "fencing_token"
            ) {
                map.insert(key.clone(), value.clone());
            }
        }
    }
    serde_json::Value::Object(map)
}

/// Fingerprint of an event line (event content only).
pub fn event_fingerprint(value: &serde_json::Value) -> String {
    serde_json::to_string(&event_part(value)).unwrap_or_default()
}

// Variants carry whole todos/run records; the ledger is append-only JSONL so
// the size difference is irrelevant at runtime.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    GoalStarted {
        goal_id: String,
        ts: u64,
    },
    TodoAdded {
        goal_id: String,
        todo: Todo,
        ts: u64,
    },
    TodoCompleted {
        goal_id: String,
        todo_id: String,
        no_follow_up: bool,
        successor_ids: Vec<String>,
        evidence: Option<String>,
        ts: u64,
    },
    TodoSuperseded {
        goal_id: String,
        todo_id: String,
        ts: u64,
    },
    /// Field-level todo update (the reference: `todo update` — text / status /
    /// evidence / note / priority / resume-when / blocks). Done must go through
    /// `todo complete` (closure-intent contract).
    TodoUpdated {
        goal_id: String,
        todo_id: String,
        text: Option<String>,
        status: Option<String>,
        evidence: Option<String>,
        note: Option<String>,
        priority: Option<String>,
        resume_when: Option<String>,
        /// Replace the blocking set (`--blocks a,b`); `Some([])` clears it.
        /// Absent (`None`) leaves the current blocking set untouched. Old
        /// events serialized without this field deserialize as `None`.
        #[serde(default)]
        blocks: Option<Vec<String>>,
        /// Completion acceptance contract (`--acceptance "a,b"`); `Some("")`
        /// clears it, absent leaves it untouched. See `Todo::acceptance`.
        #[serde(default)]
        acceptance: Option<String>,
        /// Expected owner (`--owner X`); `Some("")` clears the assignment,
        /// absent leaves it untouched. See `Todo::owner`.
        #[serde(default)]
        owner: Option<String>,
        /// Absolute deadline (Unix **millis**) that the writer resolved for a
        /// numeric deferral (`resume_when = "defer:N"`).
        ///
        /// The deadline belongs to the write, not to the read: resolving
        /// `defer:N` against read time inside the replay fold re-arms it on
        /// every read, so the todo never becomes due (bug h3-C1). Lines
        /// written before this field existed (`None`) resolve `defer:N`
        /// against their own `ts` instead — also a fixed instant, so replay
        /// stays deterministic either way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_at_ms: Option<u64>,
        ts: u64,
    },
    /// Stop automation while retaining state (the reference: goal cancel).
    GoalCancelled {
        goal_id: String,
        reason: String,
        ts: u64,
    },
    GateResolved {
        goal_id: String,
        todo_id: String,
        decision: String,
        note: Option<String>,
        ts: u64,
    },
    GapSatisfied {
        goal_id: String,
        gap_id: String,
        ts: u64,
    },
    RunRecorded {
        goal_id: String,
        record: RunRecord,
        ts: u64,
    },
    /// Claim/lease: an agent owns this slice until lease_expires_at.
    TodoClaimed {
        goal_id: String,
        todo_id: String,
        agent_id: String,
        lease_expires_at: u64,
        /// Pid of the claiming run process (lease liveness — see Todo.holder_pid).
        holder_pid: Option<u32>,
        ts: u64,
    },
    /// Register an agent peer for the goal (LoopX: coordination.registered_agents).
    /// `workspaces` is the P0-1 workspace-guard declaration (normalized
    /// absolute paths the agent writes into; empty = undeclared/fail-open).
    /// Old events without the field deserialize as empty.
    AgentRegistered {
        goal_id: String,
        agent_id: String,
        #[serde(default)]
        workspaces: Vec<String>,
        ts: u64,
    },
    /// Onboard an agent with declared capabilities (descriptive metadata —
    /// kept on the event for recipe/agent-list surfaces; the runnability
    /// gate is gone). Old events without the field deserialize as empty.
    AgentOnboarded {
        goal_id: String,
        agent_id: String,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default)]
        workspaces: Vec<String>,
        ts: u64,
    },
    /// Bind a worker's agent session to its agent-id BEFORE the run starts
    /// prompting. This is the authoritative agent→session mapping for
    /// `worker stop`/`worker list`, recorded before the first `prompt` so a
    /// prompt/parse failure (or a client SIGKILL) cannot orphan the turn
    /// beyond reach — the `.live.jsonl` run_header, written only after a
    /// prompt ack returns a run_id, cannot see such orphans.
    WorkerSessionBound {
        goal_id: String,
        agent_id: String,
        session_id: String,
        ts: u64,
    },
    /// P0-1: advisory write-lock record — an agent with declared workspaces
    /// claimed a todo and now occupies its workspace set. `forced` marks a
    /// claim that overrode a live workspace conflict via `--force`.
    /// Projection-only: occupancy is derived from profiles + live leases;
    /// this event is the audit trail (agent list / history / todo-event).
    WorkspaceLockAcquired {
        goal_id: String,
        agent_id: String,
        todo_id: String,
        paths: Vec<String>,
        forced: bool,
        ts: u64,
    },
    /// Replan acknowledgment with frontier-delta kinds (vision patch /
    /// no-follow-up / successor…). Clearing a replan obligation requires a
    /// frontier-changing delta (LoopX: replan ACK contract).
    ReplanAcked {
        goal_id: String,
        delta_kinds: Vec<String>,
        ts: u64,
    },
    /// Execution profile update (outcome floor threshold, …).
    ProfileSet {
        goal_id: String,
        outcome_floor_streak_threshold: u32,
        ts: u64,
    },
    /// Authority declaration update (write scope + approval gates).
    AuthoritySet {
        goal_id: String,
        write_scope: Vec<String>,
        requires_approval: Vec<String>,
        ts: u64,
    },
    /// Archive a todo (LoopX: archive_state "archived").
    TodoArchived {
        goal_id: String,
        todo_id: String,
        ts: u64,
    },
    /// G-8: a monitor poll was executed (decision-path writeback). `result`
    /// is `changed` (material transition — monitor closes) or `no_change`
    /// (unchanged — consecutive counter advances, no spend); `no_change_count`
    /// is the resulting counter so replay is exact and idempotent.
    MonitorPolled {
        goal_id: String,
        todo_id: String,
        result: String,
        no_change_count: u32,
        ts: u64,
    },
    /// O3: idle-turn detection — a turn ended with no write-class tool
    /// (write/edit/shell) started inside the no-progress window. Detection +
    /// bookkeeping only (no auto-injection): orchestrators nudge via a `todo
    /// update` picked up at the next turn. `agent_id` is `None` for anonymous runs.
    TurnNoProgress {
        goal_id: String,
        todo_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        /// Seconds since the last write-class tool start (turn start when none).
        idle_secs: u64,
        /// Total tool calls observed this turn (all classes).
        tool_calls_total: u32,
        ts: u64,
    },
    /// G-3: a quota slot was spent (reference QUOTA_SPENT). Recorded alongside
    /// the run ledger; `source` mirrors the slot-accounting spend source
    /// (`run` / `agent` / `heartbeat`) and `slots` the count spent (1 per
    /// bounded turn; monitor no-change polls never spend).
    QuotaSpent {
        goal_id: String,
        run_id: String,
        todo_id: String,
        source: String,
        slots: u32,
        ts: u64,
    },
    /// G-3: evidence attached to a todo independently of completion (LoopX
    /// EVIDENCE_ATTACHED).
    EvidenceAttached {
        goal_id: String,
        todo_id: String,
        evidence: String,
        ts: u64,
    },
    /// G-13: lease renewed by the current owner (extends `lease_expires_at`).
    TodoRenewed {
        goal_id: String,
        todo_id: String,
        agent_id: String,
        lease_expires_at: u64,
        ts: u64,
    },
    /// G-13: lease released early by its owner (claim cleared).
    TodoReleased {
        goal_id: String,
        todo_id: String,
        agent_id: String,
        ts: u64,
    },
    /// G-13: lease expired without renewal (claim cleared; a steal re-claims
    /// the slice via a fresh TodoClaimed).
    TodoExpired {
        goal_id: String,
        todo_id: String,
        ts: u64,
    },
    /// P0-2①: post-delivery outcome signal — `delivered` (pending
    /// verification) → `verified` / `failed` / `rework` (the three terminal
    /// resolutions). Recorded automatically when an advancement todo
    /// completes, and manually via `delivery record`. `delivered_turn` is the
    /// run-turn counter at delivery time (0 = recorded without run context).
    DeliveryOutcomeRecorded {
        goal_id: String,
        todo_id: String,
        outcome: String,
        note: Option<String>,
        delivered_turn: u32,
        /// Per-todo outcome sequence number (1-based, from the read model at
        /// append time). Distinguishes cycles: a re-delivery after
        /// failed/rework would otherwise content-collide with the earlier
        /// `delivered` event (same todo/turn/note within one second) and be
        /// swallowed by the G-3 idempotent-append dedupe.
        #[serde(default)]
        seq: u32,
        ts: u64,
    },
    /// A worker's best-effort mid-run progress note (`future goal report`).
    /// Deliberately NOT a state transition: no gate, no supervisor
    /// notification, and the kernel never acts on it. Projection-only —
    /// `apply` ignores it, so it never touches the kanban; consumption is the
    /// supervisor's `supervisor events` projection (or a ledger tail). The
    /// message is free text bounded by the caller (see `cmd_report`);
    /// agent_id/todo_id are advisory (may be empty) and not validated against
    /// claims. Idempotency follows the standard content-derived event id: an
    /// identical re-report within the same second is a no-op, while distinct
    /// moments (different `ts`) always append — each report is a separate
    /// milestone, not a retry of the same one.
    ProgressReported {
        goal_id: String,
        #[serde(default)]
        agent_id: String,
        #[serde(default)]
        todo_id: String,
        message: String,
        ts: u64,
    },
    /// A supervisor-facing intervention note (todo completed / failed / infra
    /// stop / user-gate ask / dead-holder). Written to the ledger FIRST and
    /// THEN pushed to the supervisor session, so an active (busy) supervisor
    /// that never drains the prompt still sees the note by polling
    /// `supervisor events` — the notification is durable even when the push
    /// is lost or delayed. `kind` mirrors the push channel (`completed` /
    /// `failed` / `infra_stopped` / `ask_user` / `host_died`); `dedup_key` is
    /// the same idempotency key the prompt push uses, so re-notification
    /// across runs can be correlated. Projection-only — `apply` ignores it
    /// (a note never mutates the kanban; consumption is the supervisor
    /// projection). Distinct notes always append (audit trail); an identical
    /// note within the same second is a content-derived no-op.
    SupervisorNote {
        goal_id: String,
        #[serde(default)]
        todo_id: String,
        note_kind: String,
        message: String,
        #[serde(default)]
        dedup_key: String,
        ts: u64,
    },
    /// P0-2②: outcome_followthrough fired — a delivered-but-unverified work
    /// item aged past the turn threshold, so a follow-up todo was
    /// auto-created (the followup itself is the TodoAdded event; this event
    /// stamps the source delivery so the follow-through fires exactly once).
    FollowthroughCreated {
        goal_id: String,
        source_todo_id: String,
        followup_todo_id: String,
        turns_overdue: u32,
        ts: u64,
    },
    DecisionSummaryRecorded {
        goal_id: String,
        summary: crate::quota::decision_summary::DecisionSummary,
        ts: u64,
    },
    /// P1-1③: heartbeat receipt — the per-turn heartbeat packet was issued
    /// to a host executor with this decision (LoopX `heartbeat_receipt.py`).
    /// `turn_instance_id` anchors the receipt the way LoopX keys on
    /// (goal, agent, run/turn instance); `todo_id` is the selected todo when
    /// the turn had one. Projection-only (audit trail).
    HeartbeatReceiptRecorded {
        goal_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        turn_instance_id: String,
        #[serde(default)]
        todo_id: Option<String>,
        decision: String,
        #[serde(default)]
        reason_code: String,
        ts: u64,
    },
    /// P1-1③: scheduler ack — the host scheduler acknowledged the cadence
    /// hint it applied (LoopX `scheduler_ack.py`). Recorded via
    /// `scheduler ack`; `source` identifies the acking surface
    /// (`scheduler_cli`, `codex_app`, …). Projection-only (audit trail).
    SchedulerAcked {
        goal_id: String,
        agent_id: String,
        action: String,
        #[serde(default)]
        cadence_class: String,
        #[serde(default)]
        rrule: Option<String>,
        source: String,
        ts: u64,
    },
    /// P1-3①: scheduler heartbeat — every `scheduler tick` lands one (LoopX
    /// automation_liveness heartbeat). `rrule` is the cadence in effect
    /// after the tick. Folded into `goal.scheduler_heartbeats`; the
    /// liveness check compares now against the latest heartbeat per
    /// (goal, agent).
    SchedulerTicked {
        goal_id: String,
        agent_id: String,
        action: String,
        #[serde(default)]
        rrule: Option<String>,
        ts: u64,
    },
    /// P1-3①: automation liveness breach alert — the tick heartbeat went
    /// silent past the threshold. Folded into `goal.liveness_alerts`; the
    /// attention projection escalates the goal to the operator until a
    /// fresh heartbeat recovers the automation.
    AutomationLivenessAlert {
        goal_id: String,
        agent_id: String,
        elapsed_secs: u64,
        threshold_secs: u64,
        consecutive: u32,
        ts: u64,
    },
    /// P1-2③: projection self-healing audit — a read model drifted past
    /// the repair threshold and was rebuilt from its source of truth
    /// (`projection` = `run_index`: rescan of the run files on disk,
    /// non-destructive with a backup). Recorded by both the automatic
    /// run-path hook and `store verify --repair`. Projection-only: replay
    /// ignores it; the drift/rebuild counters make the repair auditable
    /// from the ledger (history / todo-event / status).
    ProjectionRepaired {
        goal_id: String,
        projection: String,
        drift_count: usize,
        missing_rows: usize,
        stale_rows: usize,
        duplicate_rows: usize,
        rows_written: usize,
        backup_path: String,
        ts: u64,
    },
    /// G13 ②: replan rule set updated — the goal's explicit rule set (full
    /// replace; latest wins). `rule_ids` empty ⇒ reset to the default rule
    /// set. Folded into `Goal::replan_rule_set` on replay.
    ReplanRuleSetUpdated {
        goal_id: String,
        rule_set_version: String,
        #[serde(default)]
        rule_ids: Vec<String>,
        ts: u64,
    },
    /// A supervisor (orchestrator agent) registered its session id for this
    /// goal — the target workers enqueue their intervention reports to. Latest
    /// wins; folded into `Goal::supervisor_session_id` on replay.
    SupervisorRegistered {
        goal_id: String,
        session_id: String,
        ts: u64,
    },
    /// A supervisor issued a mid-turn steering instruction: interrupt the
    /// running worker and follow the new instruction. `agent_id` `None`
    /// broadcasts to every worker of this goal. Folded into
    /// `Goal::pending_steer` (latest wins) on replay.
    WorkerSteered {
        goal_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        instruction: String,
        ts: u64,
    },
    /// A run client drained a `WorkerSteered` instruction into a turn
    /// envelope. Clears the goal's `pending_steer` on replay so a NEW run
    /// (whose in-memory steer cursor starts at zero) never re-injects the
    /// stale instruction into its first turn. `agent_id` mirrors the steer's
    /// targeting; `None` broadcasts consumed every matching broadcast steer.
    SteerConsumed {
        goal_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        steer_ts: u64,
        ts: u64,
    },
    /// Recipient-scoped steering, replacing the legacy single-slot projection.
    ControlIssued {
        goal_id: String,
        instruction: crate::agents::control::Instruction,
        ts: u64,
    },
    ControlAcknowledged {
        goal_id: String,
        instruction_id: String,
        agent_id: Option<String>,
        ts: u64,
    },
    /// Immutable outbox batch: retries reuse exactly the same key and payload.
    SupervisorBatchPrepared {
        goal_id: String,
        batch_id: String,
        session_id: String,
        note_keys: Vec<String>,
        message: String,
        ts: u64,
    },
    SupervisorBatchDelivered {
        goal_id: String,
        batch_id: String,
        ts: u64,
    },
    /// An operator asked a worker to STOP: interrupt any in-flight turn and
    /// exit the run loop at the next turn boundary (unlike `WorkerSteered`,
    /// which drains an instruction and keeps running). `agent_id` `None`
    /// broadcasts to every worker of this goal. Projection-only: the run
    /// client tails the ledger for it; replay ignores it.
    WorkerStopped {
        goal_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        ts: u64,
    },
    /// Exploration node (`TaskClass::Scout`): a scout proposed directions. The
    /// proposal itself rides the event (candidates, acceptance criteria,
    /// kill-when), so the direction ledger is rebuildable from the ledger
    /// alone — see [`crate::work_items::direction::DirectionLedger`] and
    /// [`Store::direction_ledger`]. Projection-only for goal state: replay
    /// leaves the todo kanban untouched (a proposal is not work until it is
    /// accepted).
    DirectionProposed {
        goal_id: String,
        proposal: DirectionProposal,
        ts: u64,
    },
    /// The operator accepted a direction proposal (the todo(s) that realise it
    /// are separate `TodoAdded` events carrying `origin_proposal`).
    DirectionAccepted {
        goal_id: String,
        proposal_id: String,
        ts: u64,
    },
    /// The operator rejected a direction proposal, with the reason it was
    /// rejected. `reason` is required: an unexplained rejection cannot be
    /// re-evaluated later, so the constructor
    /// ([`Event::direction_rejected`]) refuses an empty one.
    DirectionRejected {
        goal_id: String,
        proposal_id: String,
        reason: String,
        ts: u64,
    },
    /// A direction proposal expired at `deadline` (epoch secs) without a
    /// decision — the exploration budget ran out. Expiry frees the direction
    /// for a later re-proposal (`DirectionStatus::is_live`).
    DirectionExpired {
        goal_id: String,
        proposal_id: String,
        deadline: u64,
        ts: u64,
    },
}

impl Event {
    fn goal_id(&self) -> &str {
        match self {
            Event::GoalStarted { goal_id, .. }
            | Event::TodoAdded { goal_id, .. }
            | Event::TodoCompleted { goal_id, .. }
            | Event::TodoSuperseded { goal_id, .. }
            | Event::TodoUpdated { goal_id, .. }
            | Event::GoalCancelled { goal_id, .. }
            | Event::GateResolved { goal_id, .. }
            | Event::GapSatisfied { goal_id, .. }
            | Event::RunRecorded { goal_id, .. }
            | Event::TodoClaimed { goal_id, .. }
            | Event::AgentRegistered { goal_id, .. }
            | Event::AgentOnboarded { goal_id, .. }
            | Event::WorkspaceLockAcquired { goal_id, .. }
            | Event::ReplanAcked { goal_id, .. }
            | Event::ProfileSet { goal_id, .. }
            | Event::AuthoritySet { goal_id, .. }
            | Event::TodoArchived { goal_id, .. }
            | Event::MonitorPolled { goal_id, .. }
            | Event::TurnNoProgress { goal_id, .. }
            | Event::QuotaSpent { goal_id, .. }
            | Event::EvidenceAttached { goal_id, .. }
            | Event::TodoRenewed { goal_id, .. }
            | Event::TodoReleased { goal_id, .. }
            | Event::TodoExpired { goal_id, .. }
            | Event::DeliveryOutcomeRecorded { goal_id, .. }
            | Event::ProgressReported { goal_id, .. }
            | Event::SupervisorNote { goal_id, .. }
            | Event::FollowthroughCreated { goal_id, .. }
            | Event::DecisionSummaryRecorded { goal_id, .. }
            | Event::HeartbeatReceiptRecorded { goal_id, .. }
            | Event::SchedulerAcked { goal_id, .. }
            | Event::SchedulerTicked { goal_id, .. }
            | Event::AutomationLivenessAlert { goal_id, .. }
            | Event::ProjectionRepaired { goal_id, .. }
            | Event::ReplanRuleSetUpdated { goal_id, .. }
            | Event::SupervisorRegistered { goal_id, .. }
            | Event::WorkerSteered { goal_id, .. }
            | Event::SteerConsumed { goal_id, .. }
            | Event::ControlIssued { goal_id, .. }
            | Event::ControlAcknowledged { goal_id, .. }
            | Event::SupervisorBatchPrepared { goal_id, .. }
            | Event::SupervisorBatchDelivered { goal_id, .. }
            | Event::WorkerStopped { goal_id, .. }
            | Event::WorkerSessionBound { goal_id, .. }
            | Event::DirectionProposed { goal_id, .. }
            | Event::DirectionAccepted { goal_id, .. }
            | Event::DirectionRejected { goal_id, .. }
            | Event::DirectionExpired { goal_id, .. } => goal_id,
        }
    }

    // ── Direction proposal ledger (exploration node) ────────────────────

    /// A scout (or an operator) proposed directions for this goal.
    pub fn direction_proposed(proposal: DirectionProposal, ts: u64) -> Event {
        Event::DirectionProposed {
            goal_id: proposal.goal_id.clone(),
            proposal,
            ts,
        }
    }

    /// Accept a direction proposal.
    pub fn direction_accepted(goal_id: &str, proposal_id: &str, ts: u64) -> Event {
        Event::DirectionAccepted {
            goal_id: goal_id.to_string(),
            proposal_id: proposal_id.to_string(),
            ts,
        }
    }

    /// Reject a direction proposal. Fails closed on an empty `reason`: a
    /// rejection nobody explained cannot be re-evaluated, and the ledger keeps
    /// the explanation as the record of why the route was dropped.
    pub fn direction_rejected(
        goal_id: &str,
        proposal_id: &str,
        reason: &str,
        ts: u64,
    ) -> Result<Event> {
        if reason.trim().is_empty() {
            bail!("direction rejection of `{proposal_id}` requires a non-empty reason");
        }
        Ok(Event::DirectionRejected {
            goal_id: goal_id.to_string(),
            proposal_id: proposal_id.to_string(),
            reason: reason.to_string(),
            ts,
        })
    }

    /// Expire a direction proposal at `deadline` (epoch secs).
    pub fn direction_expired(goal_id: &str, proposal_id: &str, deadline: u64, ts: u64) -> Event {
        Event::DirectionExpired {
            goal_id: goal_id.to_string(),
            proposal_id: proposal_id.to_string(),
            deadline,
            ts,
        }
    }
}

/// Event timestamp (every variant carries `ts`). Used by the P1-2②
/// decision-freshness stamp; 0 when the field is absent (defensive — the
/// schema guarantees it). Derived via serde so new variants never strand
/// this accessor.
pub fn event_ts(event: &Event) -> u64 {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("ts").and_then(|t| t.as_u64()))
        .unwrap_or(0)
}

// ── Store ──────────────────────────────────────────────────────────────────

/// Outcome of an atomic claim: whether the claim was appended, and
/// whether it stole an expired/dead holder's lease (for audit output).
pub struct AtomicClaimOutcome {
    pub claimed: bool,
    pub stolen: bool,
}

// One hot ledger per Store: bounded across goals, never authoritative. Compare
// the exact prefix, not mtime/length (restore and same-size edits are legal).
#[derive(Default)]
struct LedgerCache {
    dir: PathBuf,
    schema: String,
    raw: String,
    lines: usize,
    seen: std::collections::HashMap<String, String>,
    skipped: Vec<(usize, String)>,
    events: Vec<StoredEvent>,
    snapshot: Option<Box<Snapshot>>,
}

struct Snapshot {
    seed: RegistryEntry,
    goal: Goal,
    folded: usize,
    max_ts: Option<u64>,
}

// Advisory only: detached writers are observed through the file stamp too.
static CHANGES: std::sync::LazyLock<tokio::sync::broadcast::Sender<PathBuf>> =
    std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(64).0);

pub(crate) fn subscribe_changes() -> tokio::sync::broadcast::Receiver<PathBuf> {
    CHANGES.subscribe()
}

pub struct Store {
    cache: std::sync::Mutex<LedgerCache>,
    root: PathBuf,
    /// In-memory registry: goal_id → (objective, cwd).
    registry: Vec<RegistryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub goal_id: String,
    pub objective: String,
    pub cwd: String,
    pub status: String,
    pub created_at: u64,
}

fn valid_goal_id(id: &str) -> bool {
    !id.is_empty()
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Safe read-path mapping for legacy or untrusted IDs. Writers reject unsafe
/// IDs; readers must never traverse outside the state root either.
pub(crate) fn goal_path_segment(id: &str) -> String {
    if valid_goal_id(id) {
        return id.to_string();
    }
    format!(
        "%{}",
        id.as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

/// Resolved state root for a project directory: `FUTURE_GOAL_ROOT` when set,
/// otherwise `<project>/.future/goal/`.
///
/// This is the single rule for "where does goal state live". Every path that is
/// derived from a project directory must come through here, or it silently
/// picks a different directory than the ledger when the override is in use.
///
/// Callers acting on a specific *goal* should not derive a root from the goal's
/// own cwd: pass `Store::root_path()` instead. The ledger, the run records and
/// `ACTIVE_GOAL_STATE.md` are all written under the store's root, which is
/// fixed when the store opens. A goal created with `--cwd DIR` from a different
/// process directory records `DIR` as its cwd while its state still lands under
/// the store root, so a cwd-derived path would look in a directory that holds
/// nothing.
pub fn state_root_for(project: &Path) -> String {
    if let Ok(root) = std::env::var("FUTURE_GOAL_ROOT") {
        return root;
    }
    project
        .join(".future")
        .join("goal")
        .to_string_lossy()
        .into_owned()
}

/// Serializes tests that mutate the process-global `FUTURE_GOAL_ROOT`.
///
/// Unit tests share one process, so a test that sets or clears the override
/// must hold this for as long as it depends on the value.
#[cfg(test)]
pub(crate) fn state_root_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    pub fn open(root: &str) -> Result<Self> {
        let root = PathBuf::from(root);
        fs::create_dir_all(&root)?;
        let registry = load_registry(&root)?;
        Ok(Self {
            root,
            registry,
            cache: Default::default(),
        })
    }

    pub fn goal_dir(&self, goal_id: &str) -> PathBuf {
        self.root.join("goals").join(goal_path_segment(goal_id))
    }

    fn ensure_goal_dir(&self, goal_id: &str) -> Result<PathBuf> {
        anyhow::ensure!(valid_goal_id(goal_id), "goal id must be a nonempty filename component (ASCII letters, digits, '.', '_' or '-')");
        let dir = self.goal_dir(goal_id);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    // ── Registry ────────────────────────────────────────────────────────

    pub fn registered(&self, goal_id: &str) -> bool {
        self.registry.iter().any(|g| g.goal_id == goal_id)
    }

    pub fn register(&mut self, goal: &Goal) -> Result<()> {
        anyhow::ensure!(
            valid_goal_id(&goal.goal_id),
            "invalid goal id: must be a filename component"
        );
        if !self.registered(&goal.goal_id) {
            self.registry.push(RegistryEntry {
                goal_id: goal.goal_id.clone(),
                objective: goal.objective.clone(),
                cwd: crate::agents::workspace_guard::normalize_workspace_path(&goal.cwd),
                status: "active".to_string(),
                created_at: goal.created_at,
            });
            self.save_registry()?;
        }
        Ok(())
    }

    fn save_registry(&self) -> Result<()> {
        let path = self.root.join(REGISTRY_FILE);
        let json = serde_json::to_string_pretty(&self.registry)?;
        fs::write(&path, json).context("write registry")?;
        Ok(())
    }

    pub fn root_path(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    pub fn registry(&self) -> &[RegistryEntry] {
        &self.registry
    }

    // ── Event ledger (canonical truth) ──────────────────────────────────

    /// Append an event with a content-derived id (G-3). Returns the event id.
    /// Idempotent: appending an event whose content already exists under the
    /// same id is a no-op (reference AppendOnlyStateEventStore.append); appending
    /// the same id with DIFFERENT content fails closed with a conflict.
    pub fn append(&mut self, event: Event) -> Result<String> {
        self.append_with_meta(event, None, None, None, None, None, None)
    }

    /// Append an event with optional explicit id + provenance (G-3 backfill
    /// and G-4 privacy stamps). `event_id` is content-derived when None.
    #[allow(clippy::too_many_arguments)]
    pub fn append_with_meta(
        &mut self,
        event: Event,
        event_id: Option<String>,
        producer: Option<String>,
        source_ref: Option<String>,
        source_section: Option<String>,
        source_line: Option<u64>,
        privacy: Option<String>,
    ) -> Result<String> {
        #[cfg(test)]
        crate::store::write_fault::maybe_fail(&event)?;
        let goal_id = event.goal_id().to_string();
        if !self.registered(&goal_id) {
            bail!("goal `{goal_id}` is not registered — register before appending events");
        }
        let dir = self.ensure_goal_dir(&goal_id)?;
        let event_id = event_id.unwrap_or_else(|| derive_event_id(&event));
        let stored = StoredEvent {
            event_id: event_id.clone(),
            producer,
            source_ref,
            source_section,
            source_line,
            privacy,
            fencing_token: None,
            event,
        };
        let line = format!("{}\n", serde_json::to_string(&stored)?);
        append_event_locked(dir.join(EVENTS_FILE), &line, &event_id, |_| Ok(()))
            .context("append event")?;
        self.ensure_schema_stamp(&goal_id)?;
        let _ = CHANGES.send(dir);
        Ok(event_id)
    }

    /// Validate CLI dependency edits against the latest ledger under the append
    /// lock. Raw append remains available for replay/import of legacy events.
    pub fn append_todo_change(&mut self, event: Event) -> Result<String> {
        let goal_id = event.goal_id();
        let entry = self
            .registry
            .iter()
            .find(|g| g.goal_id == goal_id)
            .context("goal is not registered")?;
        let dir = self.ensure_goal_dir(goal_id)?;
        let from = self
            .goal_schema_version(goal_id)
            .unwrap_or_else(|| LEGACY_EVENT_STORE_SCHEMA_VERSION.to_string());
        let event_id = derive_event_id(&event);
        let stored = StoredEvent {
            event_id: event_id.clone(),
            producer: None,
            source_ref: None,
            source_section: None,
            source_line: None,
            privacy: None,
            fencing_token: None,
            event,
        };
        let line = format!("{}\n", serde_json::to_string(&stored)?);
        append_event_locked(dir.join(EVENTS_FILE), &line, &event_id, |text| {
            let mut goal = Goal::new(&entry.goal_id, &entry.objective, &entry.cwd);
            for stored in parse_ledger(&dir, &from, text)? {
                apply(&mut goal, stored.event);
            }
            let changed_id = match &stored.event {
                Event::TodoAdded { todo, .. } => Some(todo.id.as_str()),
                Event::TodoUpdated {
                    todo_id,
                    blocks: Some(_),
                    ..
                } => Some(todo_id.as_str()),
                Event::TodoUpdated { .. } => None,
                _ => bail!("expected a todo add/update event"),
            };
            apply(&mut goal, stored.event.clone());
            if let Some(id) = changed_id {
                crate::work_items::task_graph::validate_dependency_change(&goal, id)
                    .map_err(anyhow::Error::msg)?;
            }
            Ok(())
        })?;
        self.ensure_schema_stamp(&entry.goal_id)?;
        let _ = CHANGES.send(dir);
        Ok(event_id)
    }

    /// Read the raw ledger lines (no migration transforms) — for verification.
    pub fn raw_ledger_lines(&self, goal_id: &str) -> Result<Vec<String>> {
        let path = self.goal_dir(goal_id).join(EVENTS_FILE);
        if !path.exists() {
            return Ok(vec![]);
        }
        Ok(fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.to_string())
            .collect())
    }

    /// Atomically claim `todo_id` for `agent_id`: lease-state check and the
    /// claim append happen under the SAME exclusive file lock, closing the
    /// decide→claim TOCTOU race between concurrent `run --agent-id` processes
    /// (previously both could pass the free-lease check and the last claim
    /// won in the ledger → the same todo got executed twice).
    pub fn try_claim_todo(
        &self,
        goal_id: &str,
        todo_id: &str,
        agent_id: &str,
        lease_secs: u64,
    ) -> Result<AtomicClaimOutcome> {
        self.try_claim_todo_with_pid(goal_id, todo_id, agent_id, lease_secs, None)
    }

    /// Bind liveness only when the caller is the long-lived execution host.
    /// Manual CLI claims have no host PID and remain valid until expiry.
    pub fn try_claim_todo_with_pid(
        &self,
        goal_id: &str,
        todo_id: &str,
        agent_id: &str,
        lease_secs: u64,
        holder_pid: Option<u32>,
    ) -> Result<AtomicClaimOutcome> {
        self.try_claim_todo_with_workspace(
            goal_id, todo_id, agent_id, lease_secs, holder_pid, false,
        )
    }

    /// Workspace check, lease claim and effective-write-set audit share one lock.
    /// Force bypasses workspace conflicts only, never ownership or lease checks.
    pub fn try_claim_todo_with_workspace(
        &self,
        goal_id: &str,
        todo_id: &str,
        agent_id: &str,
        lease_secs: u64,
        holder_pid: Option<u32>,
        force_workspace: bool,
    ) -> Result<AtomicClaimOutcome> {
        use std::io::{Read, Seek, SeekFrom, Write};
        let now = crate::state::now_epoch();
        // Normalize the TTL here (0 → default, >max → error) so every
        // caller gets identical expiry semantics to the non-atomic
        // task_lease path — previously a 0 default on the manual
        // `lease claim` path minted an already-expired lease.
        let lease_secs = crate::work_items::task_lease::normalize_ttl(lease_secs)?;
        let dir = self.ensure_goal_dir(goal_id)?;
        let path = dir.join(EVENTS_FILE);
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)?;
        file.lock_exclusive()?;
        let result = (|| -> Result<AtomicClaimOutcome> {
            // Use the canonical event fold under the claim lock. A separate
            // partial parser drifted from replay (renewal, owner and completion).
            let entry = self
                .registry
                .iter()
                .find(|g| g.goal_id == goal_id)
                .context("goal is not registered")?;
            let mut goal = Goal::new(goal_id, &entry.objective, &entry.cwd);
            let from = self
                .goal_schema_version(goal_id)
                .unwrap_or_else(|| LEGACY_EVENT_STORE_SCHEMA_VERSION.to_string());
            // Windows byte-range locks also exclude reads through a second
            // handle in this process. Read the snapshot through the handle
            // that owns the lock, then use the same canonical parser.
            file.seek(SeekFrom::Start(0))?;
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            for stored in parse_ledger(&dir, &from, &text)? {
                apply(&mut goal, stored.event);
            }
            let todo = goal.todo(todo_id).context("unknown todo")?;
            if matches!(todo.status, TodoStatus::Done | TodoStatus::Superseded)
                || todo.owner.as_deref().is_some_and(|owner| owner != agent_id)
            {
                return Ok(AtomicClaimOutcome {
                    claimed: false,
                    stolen: false,
                });
            }
            let lease = todo
                .claimed_by
                .clone()
                .zip(todo.lease_expires_at)
                .map(|(holder, expiry)| (holder, expiry, todo.holder_pid));
            if let Some((holder, exp, holder_pid)) = &lease {
                if *exp > now && holder != agent_id {
                    // Lease liveness: a dead holder's claim is reclaimed
                    // automatically (mirrors the task_lease steal path).
                    let holder_dead = holder_pid
                        .map(|p| !crate::compat::pid_alive(p))
                        .unwrap_or(false);
                    if !holder_dead {
                        return Ok(AtomicClaimOutcome {
                            claimed: false,
                            stolen: false,
                        });
                    }
                }
            }
            if !Path::new(&goal.cwd).is_absolute()
                && goal.todos.iter().any(|t| {
                    (t.id == todo_id
                        || (t.claimed_by.is_some()
                            && t.lease_expires_at.is_some_and(|expiry| expiry > now)
                            && !matches!(t.status, TodoStatus::Done | TodoStatus::Superseded)))
                        && t.required_write_scope.iter().any(|scope| {
                            !scope.trim().is_empty() && !Path::new(scope.trim()).is_absolute()
                        })
                })
            {
                bail!("cannot resolve relative task write scopes: legacy goal cwd is not absolute; recreate the goal with an absolute --cwd and re-declare its write scopes");
            }
            let conflicts = crate::agents::workspace_guard::todo_workspace_conflicts(
                &goal, agent_id, todo, now,
            );
            if !conflicts.is_empty() && !force_workspace {
                bail!("workspace conflict — claiming would race a peer writing the same workspace:\n{}degrade to serial: retry after the holder releases its lease; declare disjoint --required-write-scope paths (goal-relative), or override only with proven disjoint writes (--force-workspace for run, --force for claim)",
                    crate::agents::workspace_guard::render_conflicts(&conflicts, now));
            }
            let paths = crate::agents::workspace_guard::todo_workspaces(&goal, agent_id, todo);
            // Steal when the prior lease belongs to another agent: a live
            // lease with a live holder already returned `claimed=false`
            // above, so reaching here means the lease lapsed or its holder
            // is dead. We do NOT append a TodoExpired marker — the fresh
            // TodoClaimed supersedes the old claim in replay order, and a
            // content-derived TodoExpired id would collide with any manual
            // expiry appended in the same second (idempotent dedup would
            // silently drop one of them).
            let stolen = lease
                .as_ref()
                .is_some_and(|(holder, _, _)| holder != agent_id);
            let expires_at = now + lease_secs;
            let event = Event::TodoClaimed {
                goal_id: goal_id.to_string(),
                todo_id: todo_id.to_string(),
                agent_id: agent_id.to_string(),
                lease_expires_at: expires_at,
                holder_pid,
                ts: now,
            };
            let stored = StoredEvent {
                event_id: derive_event_id(&event),
                producer: None,
                source_ref: None,
                source_section: None,
                source_line: None,
                privacy: None,
                fencing_token: None,
                event,
            };
            let mut line = format!("{}\n", serde_json::to_string(&stored)?);
            if !paths.is_empty() {
                let event = Event::WorkspaceLockAcquired {
                    goal_id: goal_id.to_string(),
                    agent_id: agent_id.to_string(),
                    todo_id: todo_id.to_string(),
                    paths,
                    forced: !conflicts.is_empty() && force_workspace,
                    ts: now,
                };
                let audit = StoredEvent {
                    event_id: derive_event_id(&event),
                    producer: None,
                    source_ref: None,
                    source_section: None,
                    source_line: None,
                    privacy: None,
                    fencing_token: None,
                    event,
                };
                line.push_str(&format!("{}\n", serde_json::to_string(&audit)?));
            }
            file.write_all(line.as_bytes())?;
            Ok(AtomicClaimOutcome {
                claimed: true,
                stolen,
            })
        })();
        let _ = file.unlock();
        if matches!(&result, Ok(outcome) if outcome.claimed) {
            let _ = CHANGES.send(dir);
        }
        result
    }

    /// The parsed ledger (G-3/G-6 read path): legacy lines are migrated
    /// in-memory to the current schema and get a content-derived id.
    pub fn events(&self, goal_id: &str) -> Result<Vec<StoredEvent>> {
        Ok(self.ledger(goal_id)?.events.clone())
    }

    fn ledger(&self, goal_id: &str) -> Result<std::sync::MutexGuard<'_, LedgerCache>> {
        let dir = self.goal_dir(goal_id);
        let schema = self
            .goal_schema_version(goal_id)
            .unwrap_or_else(|| LEGACY_EVENT_STORE_SCHEMA_VERSION.to_string());
        let text = read_ledger_text(&dir.join(EVENTS_FILE))?;
        let mut cache = self.cache.lock().unwrap_or_else(|err| err.into_inner());
        if cache.dir != dir
            || cache.schema != schema
            || !text.starts_with(&cache.raw)
            || (text.len() != cache.raw.len() && !cache.raw.ends_with('\n'))
        {
            *cache = LedgerCache {
                dir,
                schema,
                ..Default::default()
            };
        }
        let suffix = &text[cache.raw.len()..];
        if let Err(err) = cache.extend(suffix) {
            // Never publish partial dedup/diagnostic state after a torn tail.
            *cache = LedgerCache::default();
            return Err(err);
        }
        cache.raw = text;
        write_read_diagnostics(&cache.dir, &cache.skipped);
        Ok(cache)
    }

    /// The goal's direction proposal ledger (exploration node): every
    /// `direction_*` event folded into
    /// [`DirectionLedger`](crate::work_items::direction::DirectionLedger).
    ///
    /// This is a projection over the event stream, NOT part of `Goal` — a
    /// proposal never changes goal state, so the ledger is read where it is
    /// needed (propose/accept/reject/expire, status) instead of being carried
    /// in every replayed `Goal`.
    pub fn direction_ledger(
        &self,
        goal_id: &str,
    ) -> Result<crate::work_items::direction::DirectionLedger> {
        let events = self.events(goal_id)?;
        Ok(crate::work_items::direction::DirectionLedger::from_events(
            events.iter().map(|stored| &stored.event),
        ))
    }

    /// Ledger read diagnostics (O1): the sidecar written by the last ledger
    /// read when unknown-kind lines were skipped, or `None` when the ledger
    /// read clean. Surfaced by `status` / `diagnose` / `store verify`.
    pub fn ledger_read_diagnostics(&self, goal_id: &str) -> Option<serde_json::Value> {
        read_diagnostics(&self.goal_dir(goal_id))
    }

    /// Verify the ledger for id/conflict integrity (G-3): duplicate event
    /// ids with identical content are counted (idempotent duplicates); a
    /// duplicate id with DIFFERENT content is a conflict (fail closed).
    pub fn verify(&self, goal_id: &str) -> Result<LedgerReport> {
        let dir = self.goal_dir(goal_id);
        let schema = self
            .goal_schema_version(goal_id)
            .unwrap_or_else(|| LEGACY_EVENT_STORE_SCHEMA_VERSION.to_string());
        verify_ledger(&dir, goal_id, &schema)
    }

    // ── Schema stamp (G-6) ───────────────────────────────────────────────

    pub fn goal_schema_version(&self, goal_id: &str) -> Option<String> {
        let path = self.goal_dir(goal_id).join(SCHEMA_FILE);
        let text = fs::read_to_string(path).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let raw = value
            .get("event_store_schema_version")
            .and_then(|v| v.as_str())?;
        // Normalize the pre-rename schema tokens (legacy goals stamped with
        // `loopx_event_store_v0/v1` load transparently).
        Some(match raw {
            "loopx_event_store_v1" => EVENT_STORE_SCHEMA_VERSION.to_string(),
            "loopx_event_store_v0" => LEGACY_EVENT_STORE_SCHEMA_VERSION.to_string(),
            other => other.to_string(),
        })
    }

    fn ensure_schema_stamp(&self, goal_id: &str) -> Result<()> {
        let dir = self.ensure_goal_dir(goal_id)?;
        let path = dir.join(SCHEMA_FILE);
        if path.exists() {
            return Ok(());
        }
        let payload = serde_json::json!({
            "event_store_schema_version": EVENT_STORE_SCHEMA_VERSION,
            "created_at": crate::state::now_epoch(),
        });
        fs::write(path, serde_json::to_string_pretty(&payload)? + "\n")
            .context("write schema stamp")?;
        Ok(())
    }

    /// Rebuild active goal state by replaying the event ledger (LoopX:
    /// canonical event/state → active state is a reconstructible read model).
    pub fn replay(&self, goal_id: &str) -> Result<Option<Goal>> {
        let Some(entry) = self.registry.iter().find(|g| g.goal_id == goal_id) else {
            return Ok(None);
        };
        let path = self.goal_dir(goal_id).join(EVENTS_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let mut goal = self.ledger(goal_id).context("read ledger")?.project(entry);
        // Restore Next Action (active-state field kept alongside the ledger).
        let na_path = self.goal_dir(goal_id).join(NEXT_ACTION_FILE);
        if na_path.exists() {
            goal.next_action = Some(
                fs::read_to_string(&na_path)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            );
        }
        // Restore run history.
        let runs_path = self.goal_dir(goal_id).join(RUNS_FILE);
        if runs_path.exists() {
            let text = fs::read_to_string(&runs_path).unwrap_or_default();
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(r) = serde_json::from_str::<RunRecord>(line) {
                    goal.history.push(r);
                }
            }
        }
        Ok(Some(goal))
    }

    // ── Active-state projections ────────────────────────────────────────

    pub fn set_next_action(&self, goal_id: &str, next_action: &str) -> Result<()> {
        let dir = self.ensure_goal_dir(goal_id)?;
        fs::write(dir.join(NEXT_ACTION_FILE), next_action).context("write next_action")?;
        // The projection's own clock, so nothing downstream has to read a file
        // system's modification time to know when active state last moved.
        // Written second: a crash between the two leaves a stamp older than the
        // text, which can only under-report a touch, never invent one.
        fs::write(
            dir.join(NEXT_ACTION_STAMP_FILE),
            crate::state::now_epoch().to_string(),
        )
        .context("write next_action stamp")?;
        Ok(())
    }

    pub fn append_run(&self, goal_id: &str, record: &RunRecord) -> Result<()> {
        let dir = self.ensure_goal_dir(goal_id)?;
        let mut line = serde_json::to_string(record)?;
        line.push('\n');
        append_locked(dir.join(RUNS_FILE), line.as_bytes()).context("append run")?;
        Ok(())
    }

    // ── Backup / restore (LoopX: state_backup / state_migration SOP) ────

    /// Snapshot one goal's state files into backups/<ts>/ (events + runs +
    /// next_action + schema stamp + scheduler-state). Point-in-time restore
    /// uses the same files. G-10: the scheduler state directory is included
    /// so a restore does not silently reset progression (P1 risk:
    /// replay/backup interaction). G-6: the schema stamp travels with the
    /// backup so a restore rolls the schema version back in time with it.
    pub fn backup_goal(&self, goal_id: &str) -> Result<String> {
        let dir = self.goal_dir(goal_id);
        if !dir.join(EVENTS_FILE).exists() {
            bail!("goal {goal_id} has no state to back up");
        }
        let ts = crate::state::now_epoch();
        let dest = self.root.join(BACKUPS_DIR).join(format!("{ts}-{goal_id}"));
        fs::create_dir_all(&dest)?;
        for file in [
            EVENTS_FILE,
            RUNS_FILE,
            NEXT_ACTION_FILE,
            NEXT_ACTION_STAMP_FILE,
            SCHEMA_FILE,
        ] {
            let src = dir.join(file);
            if src.exists() {
                fs::copy(&src, dest.join(file))?;
            }
        }
        copy_dir_if_present(&dir.join("scheduler-state"), &dest.join("scheduler-state"))?;
        // Registry snapshot (goal entry).
        self.registry
            .iter()
            .find(|g| g.goal_id == goal_id)
            .map(|entry| -> Result<()> {
                let json = serde_json::to_string_pretty(entry)?;
                fs::write(dest.join("registry-entry.json"), json)?;
                Ok(())
            })
            .transpose()?;
        Ok(dest.to_string_lossy().into_owned())
    }

    /// Restore a goal from a backup directory (overwrites current state files).
    pub fn restore_goal(&self, goal_id: &str, backup_dir: &str) -> Result<()> {
        let src = PathBuf::from(backup_dir);
        if !src.join(EVENTS_FILE).exists() {
            bail!("backup at {backup_dir} has no events.jsonl");
        }
        let dest = self.ensure_goal_dir(goal_id)?;
        for file in [
            EVENTS_FILE,
            RUNS_FILE,
            NEXT_ACTION_FILE,
            NEXT_ACTION_STAMP_FILE,
            SCHEMA_FILE,
        ] {
            let s = src.join(file);
            if s.exists() {
                fs::copy(&s, dest.join(file))?;
            } else if file == NEXT_ACTION_STAMP_FILE {
                // A backup taken before the stamp existed: the current goal's
                // stamp belongs to text this restore is about to replace, so it
                // is dropped rather than left to date the restored projection.
                // The reader then falls back to the file system's own stamp.
                let _ = fs::remove_file(dest.join(file));
            }
        }
        copy_dir_if_present(&src.join("scheduler-state"), &dest.join("scheduler-state"))?;
        Ok(())
    }

    /// Remove a goal entirely: registry entry + per-goal state directory.
    /// Irreversible — callers must gate with `--force`.
    pub fn delete_goal(&mut self, goal_id: &str) -> Result<()> {
        let before = self.registry.len();
        self.registry.retain(|g| g.goal_id != goal_id);
        if self.registry.len() == before {
            bail!("goal `{goal_id}` not found in registry");
        }
        self.save_registry()?;
        let dir = self.goal_dir(goal_id);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }

    pub fn backups(&self, goal_id: &str) -> Vec<String> {
        let dir = self.root.join(BACKUPS_DIR);
        let Ok(entries) = fs::read_dir(&dir) else {
            return vec![];
        };
        entries
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .ends_with(&format!("-{goal_id}"))
            })
            .map(|e| e.path().to_string_lossy().into_owned())
            .collect()
    }
}

/// Append under an advisory lock so concurrent processes cannot interleave
/// a line in the middle of an event/run (LoopX: file_lock).
///
/// The handle must be opened with **read** access: on Windows `fs2`'s
/// `lock_exclusive` is `LockFileEx`, which requires `GENERIC_READ` on the
/// handle. An append-only (`FILE_APPEND_DATA`-only) handle makes `LockFileEx`
/// fail with `ERROR_ACCESS_DENIED` (5) on *every* call — which is exactly why
/// `append_run` always failed on Windows with `Error: append run` and the
/// `runs.jsonl` audit history was silently dropped. POSIX `fcntl` has no such
/// requirement, so this bug is Windows-only. (`append_event_locked` already
/// opens with `read(true)`, which is why event appends never hit it.)
fn append_locked(path: PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)?;
    file.lock_exclusive()?;
    let result = {
        let mut f = &file;
        f.write_all(bytes)
    };
    let _ = FileExt::unlock(&file);
    result
}

/// Append one event line under the advisory lock with G-3 idempotency +
/// conflict detection (reference `AppendOnlyStateEventStore.append` →
/// `StateEventConflictError`): the same event id with identical content is
/// skipped (idempotent replay/backfill re-run); the same id with different
/// content fails closed.
fn append_event_locked(
    path: PathBuf,
    line: &str,
    event_id: &str,
    validate: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)?;
    file.lock_exclusive()?;
    let result = (|| -> Result<()> {
        // Read through the locked handle (required by Windows byte-range locks).
        file.seek(SeekFrom::Start(0))?;
        let mut existing = String::new();
        file.read_to_string(&mut existing)?;
        let new_value: serde_json::Value = serde_json::from_str(line).context("serialize event")?;
        let new_fingerprint = event_fingerprint(&new_value);
        for existing_line in existing.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(existing_line) else {
                continue;
            };
            let existing_id = value.get("event_id").and_then(|v| v.as_str()).unwrap_or("");
            if existing_id != event_id {
                continue;
            }
            if event_fingerprint(&value) == new_fingerprint {
                // Idempotent re-append (same event content) — nothing to do.
                return Ok(());
            }
            bail!("conflicting event_id `{event_id}` — same id, different content (StateEventConflictError)");
        }
        validate(&existing)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    })();
    let _ = FileExt::unlock(&file);
    result
}

/// Classify a [`StoredEvent`] deserialization failure as an unknown `kind`
/// variant (O1). Relies purely on serde's error text plus a non-empty `kind`
/// string present in the line — no hand-maintained kind list, so a kind added
/// by a newer binary is tolerated without shipping a new enum here.
fn is_unknown_kind_error(value: &serde_json::Value, err: &serde_json::Error) -> Option<String> {
    let kind = value.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if kind.is_empty() {
        return None;
    }
    err.to_string()
        .contains("unknown variant")
        .then(|| kind.to_string())
}

/// Persist (or clear) the ledger read diagnostics sidecar (O1). Best-effort:
/// a failed write must never take down the read path. `skipped` holds
/// (1-based line number, kind) pairs for lines skipped as unknown-kind.
fn write_read_diagnostics(dir: &Path, skipped: &[(usize, String)]) {
    let path = dir.join(READ_DIAGNOSTICS_FILE);
    if skipped.is_empty() {
        let _ = fs::remove_file(&path);
        return;
    }
    let mut kinds: Vec<&str> = skipped.iter().map(|(_, k)| k.as_str()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let note = format!(
        "{} unknown-kind event(s) skipped — binary older than ledger, please upgrade",
        skipped.len()
    );
    let payload = serde_json::json!({
        "skipped_unknown_kinds": skipped.len(),
        "skipped_lines": skipped.iter().map(|(l, _)| *l).collect::<Vec<_>>(),
        "unknown_kinds": kinds,
        "note": note,
    });
    let _ = fs::write(
        path,
        serde_json::to_string_pretty(&payload).unwrap_or_default(),
    );
}

/// Read the ledger read diagnostics sidecar, if present.
pub fn read_diagnostics(dir: &Path) -> Option<serde_json::Value> {
    let text = fs::read_to_string(dir.join(READ_DIAGNOSTICS_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Read the ledger file, tolerating the transient lock a concurrent appender
/// holds over it.
///
/// Windows byte-range locks are mandatory: while another process holds the
/// claim/append lock, an unlocked read here fails with
/// `ERROR_LOCK_VIOLATION`. That window is milliseconds wide, so retry briefly
/// with backoff. A read that still fails is an error — silently replaying an
/// EMPTY ledger made concurrent CLI runs report a registered agent as
/// "not registered" and an existing todo as "unknown".
fn read_ledger_text(path: &Path) -> Result<String> {
    let mut delay = std::time::Duration::from_millis(5);
    loop {
        match fs::read_to_string(path) {
            Ok(text) => return Ok(text),
            // Removed between the existence check and the read → empty ledger.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) if retryable_read_lock(&e) && delay <= std::time::Duration::from_secs(1) => {
                std::thread::sleep(delay);
                delay *= 2;
            }
            Err(e) => return Err(e).context("read ledger"),
        }
    }
}

/// Is this read failure the transient lock a concurrent appender holds?
/// Windows byte-range locks are mandatory (`ERROR_LOCK_VIOLATION`); POSIX
/// `flock` is advisory, so an unlocked read never races there.
fn retryable_read_lock(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        const ERROR_LOCK_VIOLATION: i32 = 33;
        error.raw_os_error() == Some(ERROR_LOCK_VIOLATION)
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

fn parse_ledger(dir: &Path, from_schema: &str, text: &str) -> Result<Vec<StoredEvent>> {
    let mut cache = LedgerCache {
        schema: from_schema.to_owned(),
        ..Default::default()
    };
    cache.extend(text)?;
    write_read_diagnostics(dir, &cache.skipped);
    Ok(cache.events)
}

impl LedgerCache {
    // Only fold ledger state. Next action, history and read time are volatile
    // overlays added to a clone. Legacy zero creation time needs a fresh seed.
    fn project(&mut self, entry: &RegistryEntry) -> Goal {
        if self.snapshot.as_ref().is_some_and(|s| {
            entry.created_at == 0
                || s.seed.created_at != entry.created_at
                || s.seed.objective != entry.objective
                || s.seed.cwd != entry.cwd
                || s.seed.goal_id != entry.goal_id
        }) {
            self.snapshot = None;
        }
        let snap = self.snapshot.get_or_insert_with(|| {
            let mut goal = Goal::new(&entry.goal_id, &entry.objective, &entry.cwd);
            if entry.created_at > 0 {
                goal.created_at = entry.created_at;
            }
            Box::new(Snapshot {
                seed: entry.clone(),
                goal,
                folded: 0,
                max_ts: None,
            })
        });
        for stored in &self.events[snap.folded..] {
            let ts = event_ts(&stored.event);
            if ts > 0 {
                snap.max_ts = snap.max_ts.max(Some(ts));
            }
            apply(&mut snap.goal, stored.event.clone());
        }
        snap.folded = self.events.len();
        let mut goal = snap.goal.clone();
        goal.decision_freshness = Some(crate::state::DecisionFreshness {
            events_max_seq: snap.folded as u64,
            events_max_ts: snap.max_ts,
            read_at: crate::state::now_epoch(),
        });
        goal
    }

    // Both cold locked reads and warm reads use this parser. Keep duplicate
    // fingerprints and unknown-kind line numbers across suffix boundaries;
    // known malformed records and conflicting duplicates still fail closed.
    fn extend(&mut self, text: &str) -> Result<()> {
        let from_schema = &self.schema;
        let skipped = &mut self.skipped;
        let seen = &mut self.seen;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let line_number = self.lines;
            self.lines += 1;
            let mut value: serde_json::Value = serde_json::from_str(line)
                .context(format!("parse event line {}", line_number + 1))?;
            crate::migration::migrate_event_line(
                &mut value,
                from_schema,
                EVENT_STORE_SCHEMA_VERSION,
            )
            .context(format!("migrate event line {}", line_number + 1))?;
            let stored: StoredEvent = match serde_json::from_value(value.clone()) {
                Ok(stored) => stored,
                Err(err) => {
                    if let Some(kind) = is_unknown_kind_error(&value, &err) {
                        skipped.push((line_number + 1, kind));
                        continue;
                    }
                    return Err(anyhow::anyhow!(
                        "parse event line {}: {err}",
                        line_number + 1
                    ));
                }
            };
            let id = stored.effective_id();
            let fingerprint = event_fingerprint(
                &serde_json::to_value(&stored.event).unwrap_or(serde_json::Value::Null),
            );
            if let Some(prior) = seen.get(&id) {
                if prior != &fingerprint {
                    bail!(
                        "conflicting event_id `{id}` at line {} (StateEventConflictError)",
                        line_number + 1
                    );
                }
                continue; // identical duplicate — collapse
            }
            seen.insert(id, fingerprint);
            self.events.push(stored);
        }
        Ok(())
    }
}

/// Ledger integrity report (G-3 `store verify`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct LedgerReport {
    pub goal_id: String,
    pub schema_version: String,
    pub total_events: usize,
    pub unique_events: usize,
    pub idempotent_duplicates: usize,
    pub legacy_lines_without_id: usize,
    /// O1: lines whose `kind` this binary does not know (skipped by the read
    /// path, kept here so verify surfaces the tolerance surface).
    pub skipped_unknown_kinds: usize,
    pub unknown_kinds: Vec<String>,
    pub conflicts: Vec<String>,
    pub ok: bool,
}

/// Scan the ledger for duplicate ids / content conflicts (no migrations
/// applied — raw lines).
pub fn verify_ledger(dir: &Path, goal_id: &str, schema: &str) -> Result<LedgerReport> {
    let path = dir.join(EVENTS_FILE);
    if !path.exists() {
        return Ok(LedgerReport {
            goal_id: goal_id.to_string(),
            schema_version: schema.to_string(),
            total_events: 0,
            unique_events: 0,
            idempotent_duplicates: 0,
            legacy_lines_without_id: 0,
            skipped_unknown_kinds: 0,
            unknown_kinds: vec![],
            conflicts: vec![],
            ok: true,
        });
    }
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut by_id: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut idempotent_duplicates = 0usize;
    let mut legacy_lines_without_id = 0usize;
    let mut conflicts: Vec<String> = vec![];
    let mut total = 0usize;
    let mut skipped_unknown_kinds = 0usize;
    let mut unknown_kinds: Vec<String> = vec![];
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        total += 1;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            conflicts.push("unparsable line".to_string());
            continue;
        };
        // O1: count the lines the read path would tolerate-and-skip.
        if let Err(err) = serde_json::from_value::<StoredEvent>(value.clone()) {
            if let Some(kind) = is_unknown_kind_error(&value, &err) {
                skipped_unknown_kinds += 1;
                if !unknown_kinds.contains(&kind) {
                    unknown_kinds.push(kind);
                }
            }
        }
        let raw_id = value
            .get("event_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let id = if raw_id.is_empty() {
            legacy_lines_without_id += 1;
            derive_event_id_from_value(&value)
        } else {
            raw_id
        };
        let fingerprint = event_fingerprint(&value);
        match by_id.get(&id) {
            Some(prior) if prior == &fingerprint => idempotent_duplicates += 1,
            Some(_) => {
                if !conflicts.contains(&id) {
                    conflicts.push(id.clone());
                }
            }
            None => {
                by_id.insert(id, fingerprint);
            }
        }
    }
    let ok = conflicts.is_empty();
    unknown_kinds.sort();
    Ok(LedgerReport {
        goal_id: goal_id.to_string(),
        schema_version: schema.to_string(),
        total_events: total,
        unique_events: by_id.len(),
        idempotent_duplicates,
        legacy_lines_without_id,
        skipped_unknown_kinds,
        unknown_kinds,
        conflicts,
        ok,
    })
}

fn load_registry(root: &Path) -> Result<Vec<RegistryEntry>> {
    let path = root.join(REGISTRY_FILE);
    if !path.exists() {
        return Ok(vec![]);
    }
    let text = fs::read_to_string(&path)?;
    // Dual format: the native array, or the reference-compatible map
    // {"goals":[...]} written by earlier productized builds (fields id/repo
    // map onto goal_id/cwd).
    let v: serde_json::Value = serde_json::from_str(&text).context("parse registry")?;
    let items: Vec<serde_json::Value> = match &v {
        serde_json::Value::Array(a) => a.clone(),
        serde_json::Value::Object(m) => m
            .get("goals")
            .and_then(|g| g.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => bail!("registry is neither an array nor a {{goals:[...]}} object"),
    };
    items
        .into_iter()
        .map(|g| {
            let obj = g
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("registry entry is not an object"))?;
            let str_of = |k: &str, alt: &str| -> String {
                obj.get(k)
                    .or_else(|| obj.get(alt))
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            Ok(RegistryEntry {
                goal_id: str_of("goal_id", "id"),
                objective: str_of("objective", "objective"),
                cwd: str_of("cwd", "repo"),
                status: str_of("status", "status"),
                created_at: obj.get("created_at").and_then(|x| x.as_u64()).unwrap_or(0),
            })
        })
        .collect()
}

/// Copy a directory tree when present (used for the scheduler-state dir in
/// backup/restore — G-10).
fn copy_dir_if_present(src: &Path, dest: &Path) -> Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir_if_present(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn apply(goal: &mut Goal, event: Event) {
    match event {
        // `created_at` is a STATE field: the ledger is its canonical source, so
        // replay restores the creation time the goal was actually created at
        // instead of leaving `Goal::new`'s `now_epoch()` (the replay clock) in
        // place. Dropping this `ts` re-dated every replayed goal to "the moment
        // it was read", which drifts across seconds (and made
        // `decision_freshness.events_max_ts == created_at` fail by one second
        // on CI). `goal init` appends exactly one `GoalStarted` and `register`
        // is idempotent, so this is a stable assignment, not a race.
        Event::GoalStarted { ts, .. } => goal.created_at = ts,
        Event::TodoAdded { todo, ts, .. } => {
            let mut t = todo;
            // Assign the goal-relative index on replay too (identity/order).
            if t.index == 0 {
                goal.next_index += 1;
                t.index = goal.next_index;
            }
            goal.todos.push(t);
            // G13 ①: a new todo changes the frontier (segment reset marker).
            goal.frontier_change_ts.push(ts);
        }
        Event::TodoCompleted {
            todo_id,
            no_follow_up,
            successor_ids,
            evidence,
            ts,
            ..
        } => {
            // G13 ③: summary first — `complete` takes `successor_ids` by value.
            let summary = if no_follow_up {
                "no-follow-up".to_string()
            } else if !successor_ids.is_empty() {
                format!("successor {}", successor_ids.join(","))
            } else {
                "completed".to_string()
            };
            if let Some(t) = goal.todo_mut(&todo_id) {
                // Terminal-state guard: a todo superseded while a detached
                // run was in flight must not be resurrected to done by the
                // run's late TodoCompleted writeback (cancel/supersede wins
                // over an in-flight delivery — the kanban's terminal states
                // are monotonic). The run record itself is still kept.
                if t.status == TodoStatus::Superseded {
                    // Skip the status transition but keep the semantic fold.
                } else {
                    t.complete(no_follow_up, successor_ids);
                    // The event ts is authoritative for the completion stamp
                    // (wall-clock replay is second-granular; GateResolved already
                    // applies the same rule).
                    t.completed_at = Some(ts);
                    t.updated_at = ts;
                    if let Some(e) = evidence {
                        t.evidence = Some(e);
                    }
                }
            }
            // G13 ①: completion moves the frontier (segment reset marker).
            goal.frontier_change_ts.push(ts);
            // G13 ③: semantic history fold.
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_TODO_COMPLETED,
                Some(&todo_id),
                &summary,
                ts,
            );
        }
        Event::TodoSuperseded { todo_id, ts, .. } => {
            goal.supersede(&todo_id);
            goal.frontier_change_ts.push(ts);
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_TODO_SUPERSEDED,
                Some(&todo_id),
                "superseded",
                ts,
            );
        }
        Event::TodoUpdated {
            todo_id,
            text,
            status,
            evidence,
            note,
            priority,
            resume_when,
            resume_at_ms,
            blocks,
            acceptance,
            owner,
            ts,
            ..
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                if let Some(x) = text {
                    t.text = x;
                }
                if let Some(o) = owner {
                    t.owner = if o.trim().is_empty() { None } else { Some(o) };
                }
                if let Some(x) = evidence {
                    t.evidence = Some(x);
                }
                if let Some(x) = note {
                    t.note = Some(x);
                }
                if let Some(a) = acceptance {
                    t.acceptance = if a.trim().is_empty() { None } else { Some(a) };
                }
                if let Some(b) = blocks {
                    // `--blocks a,b` replaces the blocking set; `--blocks ""`
                    // clears it. Mirrors Todo::blocking()'s join encoding.
                    if b.is_empty() {
                        t.blocked_by_gate = None;
                    } else {
                        t.blocked_by_gate = Some(b.join(","));
                    }
                }
                if let Some(p) = priority.as_deref() {
                    t.priority = match p.to_uppercase().as_str() {
                        "P0" => crate::state::Priority::P0,
                        "P2" => crate::state::Priority::P2,
                        _ => crate::state::Priority::P1,
                    };
                }
                if let Some(rw) = resume_when {
                    t.resume_when_text = Some(rw.clone());
                    t.status = crate::state::TodoStatus::Deferred;
                    // A numeric deferral is a REAL deadline, anchored to the
                    // moment the event was WRITTEN — never to read time.
                    // Resolving `defer:N` as `now() + N` here made every read
                    // re-arm it, so the todo never became due and the goal
                    // could never reach terminal closure (bug h3-C1).
                    if let Some(at_ms) = resume_at_ms {
                        // Written by a current binary: the writer already
                        // resolved the instant.
                        t.resume_when = Some(crate::state::epoch_millis_as_time(at_ms));
                    } else if let Some(secs) = rw
                        .strip_prefix("defer:")
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        // Legacy line (no absolute deadline stored): resolve
                        // the relative value against the event's own `ts`,
                        // which is its write time — a fixed instant, so replay
                        // is deterministic and an old deferral is already due.
                        t.resume_when = Some(crate::state::epoch_millis_as_time(
                            ts.saturating_mul(1000)
                                .saturating_add(secs.saturating_mul(1000)),
                        ));
                    }
                }
                if let Some(st) = status.as_deref() {
                    match st {
                        "open" => t.status = crate::state::TodoStatus::Open,
                        "blocked" => t.status = crate::state::TodoStatus::Blocked,
                        "deferred" => t.status = crate::state::TodoStatus::Deferred,
                        "superseded" => t.status = crate::state::TodoStatus::Superseded,
                        _ => {}
                    }
                }
                t.updated_at = ts;
            }
        }
        Event::GoalCancelled { .. } => goal.status = "cancelled".to_string(),
        Event::GateResolved {
            goal_id: _,
            todo_id,
            decision,
            note,
            ts,
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                // Gate resolution: done WITHOUT a no-follow-up marker (LoopX
                // renders gate resolution without no_followup=).
                t.status = crate::state::TodoStatus::Done;
                t.decision = Some(decision);
                t.completed_at = Some(ts);
                t.updated_at = ts;
                if let Some(n) = note {
                    t.note = Some(n);
                }
            }
            // G13 ①: a resolved gate unblocks the frontier (segment reset).
            goal.frontier_change_ts.push(ts);
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_GATE_RESOLVED,
                Some(&todo_id),
                "gate resolved",
                ts,
            );
        }
        Event::GapSatisfied { gap_id, ts, .. } => {
            goal.satisfy_gap(&gap_id);
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_ACCEPTANCE_GAP_SATISFIED,
                None,
                &format!("acceptance gap {gap_id} satisfied"),
                ts,
            );
        }
        Event::RunRecorded { record, ts, .. } => {
            // run history itself is read from runs.jsonl; G13 ③ folds the
            // semantic summary from the event ledger.
            let summary = if record.evidence.trim().is_empty() {
                record.terminal_state.clone()
            } else {
                format!(
                    "{} — {}",
                    record.terminal_state,
                    crate::decision::truncate(&record.evidence, 120)
                )
            };
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_RUN_LANDED,
                Some(&record.todo_id),
                &summary,
                ts,
            );
            // O3: the LLM-zombie signal is a CONSECUTIVE streak of turns with no
            // write-class tool (`LLM_ZOMBIE_TURN_THRESHOLD`), so a turn that did
            // write breaks it. The ledger stays append-only — the projection
            // drops this todo's accumulated idle-turn records here, which is
            // what makes `goal.turn_no_progress` (and the count
            // `decision::stall` reads, and `status --format json`) the current
            // streak instead of a lifetime total that never decays.
            if record
                .tools
                .iter()
                .any(|tool| crate::agent_client::is_write_class_tool(tool))
            {
                goal.turn_no_progress
                    .retain(|np| np.todo_id != record.todo_id);
            }
        }
        Event::TodoClaimed {
            todo_id,
            agent_id,
            lease_expires_at,
            holder_pid,
            ..
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                t.claimed_by = Some(agent_id);
                t.lease_expires_at = Some(lease_expires_at);
                t.holder_pid = holder_pid;
            }
        }
        Event::AgentRegistered {
            agent_id,
            workspaces,
            ..
        } => {
            if !goal.registered_agents.iter().any(|a| a == &agent_id) {
                goal.registered_agents.push(agent_id.clone());
            }
            goal.agent_profiles.retain(|p| p.id != agent_id);
            goal.agent_profiles.push(crate::state::AgentProfile {
                id: agent_id,
                capabilities: vec![],
                workspaces,
            });
        }
        Event::AgentOnboarded {
            agent_id,
            capabilities,
            workspaces,
            ..
        } => {
            if !goal.registered_agents.iter().any(|a| a == &agent_id) {
                goal.registered_agents.push(agent_id.clone());
            }
            goal.agent_profiles.retain(|p| p.id != agent_id);
            goal.agent_profiles.push(crate::state::AgentProfile {
                id: agent_id,
                capabilities,
                workspaces,
            });
        }
        Event::WorkerSessionBound {
            agent_id,
            session_id,
            ..
        } => {
            // Latest binding wins; a worker that restarts and re-binds to a
            // fresh session overwrites its stale mapping so `worker stop`/
            // `worker list` never abort a dead session id.
            goal.worker_sessions.insert(agent_id, session_id);
        }
        // P0-1: advisory write-lock records are projection-only — occupancy
        // is derived from profiles + live leases; the event is the audit
        // trail (like the supervisor events below).
        Event::WorkspaceLockAcquired { .. } => {}
        Event::ReplanAcked {
            delta_kinds, ts, ..
        } => {
            goal.replan_ack = Some(crate::state::ReplanAck {
                recorded: true,
                delta_kinds: delta_kinds.clone(),
                at: ts,
            });
            // G13 ①: only frontier-changing acks reset outcome segments.
            let ack = goal.replan_ack.as_ref().expect("just recorded");
            if ack.has_frontier_delta() {
                goal.frontier_change_ts.push(ts);
            }
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_REPLAN_ACKED,
                None,
                &format!("delta kinds: {}", delta_kinds.join(",")),
                ts,
            );
        }
        Event::ProfileSet {
            outcome_floor_streak_threshold,
            ..
        } => {
            goal.execution_profile.outcome_floor_streak_threshold = outcome_floor_streak_threshold;
        }
        Event::AuthoritySet {
            write_scope,
            requires_approval,
            ..
        } => {
            goal.authority.write_scope = write_scope;
            goal.authority.requires_approval = requires_approval;
        }
        Event::TodoArchived { todo_id, ts, .. } => {
            goal.archive_todo(&todo_id);
            // G13 ①: archiving removes the todo from the frontier.
            goal.frontier_change_ts.push(ts);
        }
        Event::MonitorPolled {
            todo_id,
            result,
            no_change_count,
            ts,
            ..
        } => {
            // Mirror executor::writeback monitor handling exactly, using the
            // poll timestamp so replay is deterministic (not now()-relative).
            if let Some(m) = goal.todo_mut(&todo_id) {
                if result == "changed" {
                    m.consecutive_no_change = 0;
                    m.status = crate::state::TodoStatus::Done;
                } else {
                    m.consecutive_no_change = no_change_count;
                    // P1-3②: cadence-aware reschedule (the same derivation
                    // the run path uses) with the fixed G-8 backoff as the
                    // no-cadence fallback — replay stays exact.
                    let next_due = crate::scheduler::monitor_poll::next_poll_due_epoch(
                        ts,
                        m.monitor_cadence.as_deref(),
                    );
                    m.resume_when = Some(
                        std::time::SystemTime::UNIX_EPOCH
                            + std::time::Duration::from_secs(next_due),
                    );
                }
                m.updated_at = ts;
            }
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_MONITOR_POLL,
                Some(&todo_id),
                &result,
                ts,
            );
        }
        Event::QuotaSpent { slots, .. } => {
            goal.quota_spent_slots = goal.quota_spent_slots.saturating_add(slots);
        }
        Event::EvidenceAttached {
            todo_id,
            evidence,
            ts,
            ..
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                t.evidence = Some(evidence);
                t.updated_at = ts;
            }
        }
        Event::TodoRenewed {
            todo_id,
            agent_id,
            lease_expires_at,
            ts,
            ..
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                if t.claimed_by.is_none() {
                    t.claimed_by = Some(agent_id);
                }
                t.lease_expires_at = Some(lease_expires_at);
                t.updated_at = ts;
            }
        }
        Event::TodoReleased {
            todo_id,
            agent_id,
            ts,
            ..
        } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                if t.claimed_by.as_deref() == Some(agent_id.as_str()) {
                    t.claimed_by = None;
                    t.lease_expires_at = None;
                    t.updated_at = ts;
                }
            }
        }
        Event::TodoExpired { todo_id, ts, .. } => {
            if let Some(t) = goal.todo_mut(&todo_id) {
                if t.claimed_by.is_some() {
                    t.claimed_by = None;
                    t.lease_expires_at = None;
                    t.updated_at = ts;
                }
            }
        }
        // P0-2: delivery outcomes fold into the per-work-item delivery read
        // model (latest wins; transitions are validated at the command layer
        // before the event is appended).
        Event::DeliveryOutcomeRecorded {
            todo_id,
            outcome,
            note,
            delivered_turn,
            seq,
            ts,
            ..
        } => {
            goal.apply_delivery_outcome(&todo_id, &outcome, note, delivered_turn, seq, ts);
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_DELIVERY_OUTCOME,
                Some(&todo_id),
                &outcome,
                ts,
            );
        }
        Event::FollowthroughCreated {
            source_todo_id,
            followup_todo_id,
            ts,
            ..
        } => goal.apply_followthrough(&source_todo_id, &followup_todo_id, ts),
        // P1-3①: liveness heartbeat / alert fold into goal state (they ARE
        // the state the liveness check + attention escalation read).
        Event::SchedulerTicked { agent_id, ts, .. } => {
            let entry = goal.scheduler_heartbeats.entry(agent_id).or_insert(ts);
            *entry = (*entry).max(ts);
        }
        Event::AutomationLivenessAlert {
            agent_id,
            elapsed_secs,
            threshold_secs,
            consecutive,
            ts,
            ..
        } => goal.liveness_alerts.push(crate::state::LivenessAlert {
            agent_id,
            elapsed_secs,
            threshold_secs,
            consecutive,
            ts,
        }),
        // O3: idle-turn no-progress records fold into goal state — visible in
        // `status` so orchestrators can see the breach without replaying the
        // raw ledger. The vector is the current streak per todo (a productive
        // turn drops it, see the RunRecorded arm above).
        Event::TurnNoProgress {
            goal_id,
            todo_id,
            agent_id,
            idle_secs,
            tool_calls_total,
            ts,
        } => {
            let summary = format!("{}s idle after {} tool calls", idle_secs, tool_calls_total);
            goal.turn_no_progress
                .push(crate::state::TurnNoProgressRecord {
                    goal_id,
                    todo_id,
                    agent_id,
                    idle_secs,
                    tool_calls_total,
                    ts,
                });
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_TURN_NO_PROGRESS,
                None,
                &summary,
                ts,
            );
        }
        // G13 ②: replan rule set update — latest wins; empty ids reset to
        // the default rule set (the folded state never stores an empty list).
        Event::ReplanRuleSetUpdated {
            rule_set_version,
            rule_ids,
            ts,
            ..
        } => {
            // Empty ids on the wire = reset to the default rule set.
            goal.replan_rule_set = if rule_ids.is_empty() {
                None
            } else {
                Some(
                    crate::decision::goal_frontier::replan_rules::ReplanRuleSet {
                        schema_version: rule_set_version,
                        rule_ids,
                    },
                )
            };
            goal.record_semantic_event(
                crate::decision::goal_frontier::semantic_history::KIND_REPLAN_ACKED,
                None,
                "replan rule set updated",
                ts,
            );
        }
        // P1-1 + G-16 + G12 projection-only events: read from
        // the event log by their read models; goal state is unchanged on
        // replay.
        Event::DecisionSummaryRecorded { .. }
        | Event::HeartbeatReceiptRecorded { .. }
        | Event::SchedulerAcked { .. }
        | Event::ProjectionRepaired { .. } => {}
        Event::SupervisorRegistered { session_id, .. } => {
            goal.supervisor_session_id = Some(session_id);
        }
        Event::WorkerSteered {
            agent_id,
            instruction,
            ts,
            ..
        } => {
            goal.pending_steer = Some(crate::state::SteerInstruction {
                agent_id,
                instruction,
                ts,
            });
        }
        // A run client drained the steer into a turn envelope — clear it so
        // a NEW run (whose in-memory cursor starts at zero) never re-injects
        // the stale instruction into its first turn. Latest-wins: only clear
        // when the goal still holds the SAME steer episode (a newer steer may
        // have arrived between the drain and this event's replay).
        Event::SteerConsumed {
            agent_id, steer_ts, ..
        } => {
            let same_episode = goal
                .pending_steer
                .as_ref()
                .is_some_and(|s| s.ts == steer_ts && s.agent_id == agent_id);
            if same_episode {
                goal.pending_steer = None;
            }
        }
        // Projection-only: the run client tails the raw ledger for it; replay
        // deliberately ignores it (a stale stop must not kill future runs).
        Event::WorkerStopped { .. } => {}
        // Projection-only: a progress note is a statement, not a claim — it
        // never touches the kanban. Consumption is the supervisor projection.
        Event::ProgressReported { .. } => {}
        // Projection-only: a supervisor note is already folded into the
        // supervisor projection (and pushed to the supervisor session); it
        // never mutates the kanban.
        Event::SupervisorNote { .. }
        | Event::ControlIssued { .. }
        | Event::ControlAcknowledged { .. }
        | Event::SupervisorBatchPrepared { .. }
        | Event::SupervisorBatchDelivered { .. } => {}
        // Projection-only: the direction proposal ledger is its own read model
        // (`crate::work_items::direction::DirectionLedger`, built by
        // `Store::direction_ledger`). A proposal is not work, so replaying it
        // must never add, block or complete a todo — the todo that realises an
        // accepted direction arrives as its own `TodoAdded`.
        Event::DirectionProposed { .. }
        | Event::DirectionAccepted { .. }
        | Event::DirectionRejected { .. }
        | Event::DirectionExpired { .. } => {}
    }
}

// ── Projection gap check ───────────────────────────────────────────────────

/// reference `state_projection_gap_warning`: an executable Next Action with no
/// open agent todo (or a user-wait Next Action with no open user gate) means
/// the active-state projection drifted from the todo frontier. The kernel
/// should emit a self-repair obligation until the projection is re-synced.
pub fn projection_gap(goal: &Goal) -> Option<String> {
    let next_action = goal
        .next_action
        .as_deref()
        .filter(|na| !na.trim().is_empty())?;
    if next_action.contains("complete; no further") {
        return None;
    }
    let agent_open = goal.open_of(crate::state::TaskClass::Advancement).count();
    let user_open = goal.open_gates().count();
    if agent_open == 0 && !next_action.starts_with("[P1]") && !next_action.contains("waiting") {
        return Some(format!(
            "active-state Next Action `{next_action}` has no matching open agent todo"
        ));
    }
    if user_open == 0 && next_action.to_lowercase().contains("decide") {
        return Some(format!(
            "active-state Next Action `{next_action}` waits on a decision with no open user gate"
        ));
    }
    None
}

/// Test-only ledger write-fault interposition.
///
/// A ledger append fails in production only on real disk IO, so the `?` arms
/// that *propagate* that failure cannot be aimed from outside the process — and
/// a global wedge (a read-only ledger) panics first on an earlier
/// `.expect`-guarded append, never reaching the later propagation sites. A unit
/// test arms this hook to fail the next append of ONE event kind, which makes
/// those propagation arms reachable deterministically. The hook is compiled out
/// of every non-test build, so the shipped append path is unchanged.
#[cfg(test)]
pub(crate) mod write_fault {
    use std::cell::RefCell;

    thread_local! {
        static NEXT_KIND: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// An armed fault, disarmed when the guard drops so a panicking test cannot
    /// leak the arming into a later test that reuses the thread.
    pub(crate) struct Armed;

    impl Drop for Armed {
        fn drop(&mut self) {
            NEXT_KIND.with(|cell| *cell.borrow_mut() = None);
        }
    }

    /// Fail the next append whose event kind equals `kind` (the serde tag, e.g.
    /// `"todo_added"`).
    pub(crate) fn fail_next_append(kind: &str) -> Armed {
        NEXT_KIND.with(|cell| *cell.borrow_mut() = Some(kind.to_string()));
        Armed
    }

    /// Called by [`super::Store::append_with_meta`] before any write: returns
    /// the injected error when the arming names this event's kind. Consumes the
    /// arming either way, so only the first append after arming is affected.
    pub(crate) fn maybe_fail(event: &super::Event) -> anyhow::Result<()> {
        let Some(armed) = NEXT_KIND.with(|cell| cell.borrow_mut().take()) else {
            return Ok(());
        };
        if event_kind(event) == armed {
            anyhow::bail!("injected ledger write failure for `{armed}`");
        }
        Ok(())
    }

    fn event_kind(event: &super::Event) -> String {
        serde_json::to_value(event)
            .ok()
            .and_then(|value| {
                value
                    .get("kind")
                    .and_then(|kind| kind.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    fn projection(store: &Store) -> serde_json::Value {
        let mut goal = store.replay("g").unwrap().unwrap();
        goal.decision_freshness.as_mut().unwrap().read_at = 0;
        serde_json::to_value(goal).unwrap()
    }

    #[test]
    fn incremental_replay_matches_cold_with_external_appends_and_live_overlays() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_str().unwrap();
        let mut store = Store::open(root).unwrap();
        store.register(&Goal::new("g", "objective", ".")).unwrap();
        store
            .append(Event::GoalStarted {
                goal_id: "g".into(),
                ts: 42,
            })
            .unwrap();
        assert_eq!(store.replay("g").unwrap().unwrap().created_at, 42);
        let mut writer = Store::open(root).unwrap();
        for n in 1..=3 {
            let id = format!("t{n}");
            writer
                .append(Event::TodoAdded {
                    goal_id: "g".into(),
                    todo: Todo::advancement(&id, "work"),
                    ts: n,
                })
                .unwrap();
            writer.set_next_action("g", &id).unwrap();
            assert_eq!(store.events("g").unwrap().len(), n as usize + 1);
            // Reading events extends the parser but does not rebuild the snapshot.
            assert_eq!(
                store
                    .cache
                    .lock()
                    .unwrap()
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .folded,
                n as usize
            );
            assert_eq!(projection(&store), projection(&Store::open(root).unwrap()));
            let goal = store.replay("g").unwrap().unwrap();
            assert_eq!(goal.next_action.as_deref(), Some(id.as_str()));
            assert_eq!(goal.next_index as u64, n);
            assert_eq!(goal.decision_freshness.unwrap().events_max_ts, Some(42));
        }
        fs::remove_file(store.goal_dir("g").join(NEXT_ACTION_FILE)).unwrap();
        assert!(store.replay("g").unwrap().unwrap().next_action.is_none());
    }

    #[test]
    fn incremental_legacy_invalidation_diagnostics_and_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::open(tmp.path().to_str().unwrap()).unwrap();
        store.register(&Goal::new("g", "test", ".")).unwrap();
        let dir = store.ensure_goal_dir("g").unwrap();
        let path = dir.join(EVENTS_FILE);
        let legacy = r#"{"kind":"goal_started","goal_id":"g","ts":11}"#;
        fs::write(&path, format!("{legacy}\n")).unwrap();
        assert!(!store.events("g").unwrap()[0].event_id.is_empty());
        assert_eq!(store.replay("g").unwrap().unwrap().created_at, 11);
        let prefix = format!("{legacy}\n\n{{\"kind\":\"future_kind\"}}\n{legacy}\n");
        fs::write(&path, &prefix).unwrap();
        assert_eq!(store.events("g").unwrap().len(), 1);
        assert_eq!(
            read_diagnostics(&dir).unwrap()["skipped_lines"],
            serde_json::json!([2])
        );
        let line = r#"{"kind":"goal_started","goal_id":"g","ts":23,"event_id":"same"}"#;
        fs::write(&path, format!("{prefix}{line}\n")).unwrap();
        assert_eq!(store.replay("g").unwrap().unwrap().created_at, 23);
        fs::write(
            &path,
            format!("{prefix}{line}\n{}\n", line.replace("23", "24")),
        )
        .unwrap();
        assert!(store
            .events("g")
            .unwrap_err()
            .to_string()
            .contains("StateEventConflictError"));
        fs::write(&path, legacy).unwrap();
        assert_eq!(store.replay("g").unwrap().unwrap().created_at, 11);
        assert!(read_diagnostics(&dir).is_none());
        fs::write(&path, legacy.replace("11", "55")).unwrap();
        assert_eq!(store.replay("g").unwrap().unwrap().created_at, 55);
        fs::write(&path, format!("{legacy}{line}")).unwrap();
        assert!(store.events("g").is_err());
        fs::write(&path, legacy).unwrap();
        assert!(!store.events("g").unwrap()[0].event_id.is_empty());
        store.ensure_schema_stamp("g").unwrap();
        assert!(store.events("g").unwrap()[0].event_id.is_empty());
    }
}
