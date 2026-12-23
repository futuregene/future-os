//! RPC types for FutureAgent communication — 1:1 port of `tui/src/rpc/types.ts`.
//!
//! The wire format is JSON (the agent's `RpcResponse.data`), so the typed
//! surface below mirrors the TS interfaces exactly — including the mixed
//! casing of `get_state`'s payload (camelCase for most sub-objects, snake_case
//! for `recentTerminalAcks` / `requestedRun`), which the TS types hard-code.

use serde::{Deserialize, Deserializer, Serialize};

/// Tolerate `null` for fields that the agent emits as `null` on fresh
/// sessions (e.g. `"extensions": null`) — TS reads `?? []` / `?.` everywhere;
/// this mirrors that (null → default).
pub(crate) fn de_null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let opt = Option::<T>::deserialize(d)?;
    Ok(opt.unwrap_or_default())
}

// ============================================================================
// RPC Command
// ============================================================================

/// `busyPolicy` values: "enqueue_if_busy" (default) | "enqueue_coalescing" |
/// "supersede_session".
pub const BUSY_ENQUEUE: &str = "enqueue_if_busy";

/// The policy the composer submits with: a submission behind a running turn
/// waits in the agent's queue, and at the turn boundary the run of prompts
/// waiting there is folded into **one** message and answered together — the
/// agent appends their texts in queue order (`start_next_scheduled`), so a burst
/// of supplements reads the way the reader wrote it, as one follow-up.
///
/// Folding is a boundary event, not a submission event: until the running turn
/// ends every request is its own row in `get_state.queuedRuns` — the band above
/// the composer lists it, cancels it and recalls it on its own — and the order
/// it folds in is the order it was queued in.
pub const BUSY_ENQUEUE_COALESCING: &str = "enqueue_coalescing";

/// `ThinkingLevel` — "off" | "minimal" | "low" | "medium" | "high" | "xhigh".
pub type ThinkingLevel = String;

// ============================================================================
// RPC Responses
// ============================================================================

/// `RunAck` from `rpc/types.ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunAck {
    pub run_id: String,
    pub run_epoch: i64,
    pub accepted_state: String, // "existing" | "running" | "queued"
    #[serde(default)]
    pub run_sequence: Option<i64>,
    #[serde(default)]
    pub queue_position: Option<i64>,
}

/// One page of display history, plus the continuation cursor a backward read
/// walks with (`hasMore` + `nextOffset`).
///
/// Rows stay untyped JSON: the chat renderer consumes the same block shape
/// whether it came from this pager or from a live event, and the agent only
/// ever sends the canonical camelCase projection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionEntriesPage {
    pub entries: Vec<serde_json::Value>,
    /// Older rows exist above this page (`before = next_offset` fetches them).
    pub has_more: bool,
    /// Exclusive backward cursor for the next older page.
    pub next_offset: i64,
}

impl SessionEntriesPage {
    /// Parse a history response payload: the pager's shape (`entries` +
    /// `hasMore`/`nextOffset`) or, as a fallback, the legacy whole-history
    /// `get_messages` shape (`messages`).
    ///
    /// The typed path omits `hasMore`/`nextOffset` on a page that ends the
    /// history (proto defaults, see `future_rpc::decode::response_data`), so
    /// both default to "nothing older". That is also the whole truth about a
    /// `messages` payload: an agent that predates the cursor serves the entire
    /// history in one response, so there is nothing older to fetch.
    pub fn from_value(value: &serde_json::Value) -> Self {
        let rows = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let entries = match rows("entries") {
            entries if !entries.is_empty() => entries,
            _ => rows("messages"),
        };
        Self {
            entries,
            has_more: value
                .get("hasMore")
                .or_else(|| value.get("has_more"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            next_offset: value
                .get("nextOffset")
                .or_else(|| value.get("next_offset"))
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
        }
    }

    /// [`Self::from_value`]'s inverse (always the pager's shape), for the
    /// app-side plumbing that carries a page between tasks as the same JSON the
    /// wire used.
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "entries": self.entries,
            "hasMore": self.has_more,
            "nextOffset": self.next_offset,
        })
    }
}

// ============================================================================
// RPC State
// ============================================================================

/// `RpcSessionState` from `rpc/types.ts`. CamelCase keys on the wire
/// (`get_state` data), except `recentTerminalAcks` / `requestedRun` which the
/// TS types declare with snake_case keys.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcSessionState {
    #[serde(default)]
    pub agent_instance_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_level: String,
    #[serde(default)]
    pub is_streaming: bool,
    #[serde(default)]
    pub is_compacting: bool,
    #[serde(default)]
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub session_name: Option<String>,
    #[serde(default)]
    pub explicit_session: bool,
    #[serde(default)]
    pub auto_compaction_enabled: bool,
    #[serde(default)]
    pub query_count: i64,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub permission_level: Option<String>,
    /// The session's approval mode — the agent's `SandboxPolicy::mode()`
    /// ("manual" | "sandbox" | "auto" | "off"), absent when the session never
    /// set a policy (fully open, distinct from an explicit "off").
    #[serde(default)]
    pub sandbox_tier: Option<String>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub skills: Vec<String>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub context_files: Vec<String>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub context_tokens: Option<i64>,
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub context_percent: Option<f64>,
    #[serde(default)]
    pub usage: future_rpc::message::SessionUsage,
    #[serde(default)]
    pub active_run: Option<ActiveRunState>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub queued_runs: Vec<QueuedRunState>,
    #[serde(default)]
    pub queued_count: Option<i64>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub recent_terminal_acks: Vec<RecentTerminalAck>,
    #[serde(default)]
    pub requested_run: Option<RunTerminalState>,
    /// Approvals the agent still holds for this session (`get_state`'s
    /// `pendingApprovals`, proto field 39). The agent parks the run until a
    /// decision arrives, so a reconnect without these would strand the run:
    /// the card would never reappear and nothing but another client could
    /// free it.
    #[serde(default, deserialize_with = "de_null_default")]
    pub pending_approvals: Vec<PendingApprovalState>,
}

/// `PendingApprovalState` — one entry of `get_state`'s `pendingApprovals`,
/// the same payload the `approval_request` stream event carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApprovalState {
    #[serde(alias = "approval_request_id")]
    pub approval_request_id: String,
    #[serde(default, alias = "tool_id")]
    pub tool_id: String,
    #[serde(default, alias = "tool_name")]
    pub tool_name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, alias = "risk_level")]
    pub risk_level: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    /// The agent's curated action view (command, paths, writes, targets).
    #[serde(default)]
    pub action: Option<serde_json::Value>,
    #[serde(default, alias = "requested_action")]
    pub requested_action: Option<serde_json::Value>,
    #[serde(default, alias = "sandbox_boundary")]
    pub sandbox_boundary: Option<serde_json::Value>,
    #[serde(default, alias = "save_suggestion")]
    pub save_suggestion: Option<serde_json::Value>,
}

/// `RecentTerminalAck` — camelCase wire keys on the wire today: the #384
/// typed-RPC decoder (`decode.rs`) emits `runId` / `runSequence` /
/// `clientRequestId` (`TerminalAck` in `packages/rpc`). The snake_case
/// aliases keep pre-#384 agents working — their JSON `data` string carried
/// `run_id` / `run_sequence` / `client_request_id` (as the TS type
/// hard-coded). Without the camelCase rename every `get_state` after the
/// session's first terminal ack failed to parse, freezing the footer at its
/// last good value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentTerminalAck {
    #[serde(alias = "run_id")]
    pub run_id: String,
    #[serde(alias = "run_sequence")]
    pub run_sequence: i64,
    #[serde(alias = "client_request_id")]
    pub client_request_id: String,
    /// "terminal" | "cancelled" | "failed".
    pub state: String,
    /// e.g. "superseded".
    pub reason: String,
}

/// `QueuedRunState` — camelCase wire keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunState {
    pub run_id: String,
    pub run_sequence: i64,
    pub client_request_id: String,
    #[serde(default)]
    pub state: String,
    pub queue_position: i64,
    pub accepted_at: String,
    pub display_text: String,
}

/// `ActiveRunState` — camelCase wire keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRunState {
    pub run_id: String,
    pub epoch: i64,
    #[serde(default)]
    pub run_sequence: Option<i64>,
    /// "starting" | "running" | "cancelling" | "cancellation_stuck" |
    /// "persistence_degraded" | "finalizing".
    pub state: String,
    pub last_event_idx: i64,
}

/// Canonical durable run outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTerminalState {
    pub run_id: String,
    pub status: String,
    pub usage: future_rpc::message::MessageUsage,
    pub duration_ms: Option<i64>,
    pub error: Option<String>,
}

/// The agent's acknowledgement of a manual compaction (`compact`).
///
/// It carries no token counts: the compaction runs on the agent's own worker
/// after this answer, and the numbers arrive with `compaction_committed` on
/// the event stream. `operation_id` is the id every event of this compaction
/// names, so a client watching a session can tell its own operation's
/// terminal event from an older one's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactAck {
    #[serde(default)]
    pub operation_id: String,
    #[serde(default)]
    pub accepted: bool,
}

// ============================================================================
// Session Summary (from list_sessions)
// ============================================================================

/// `SessionSummary` from `rpc/types.ts`.
///
/// Comparable, so the rail can tell a poll that changed nothing (no repaint)
/// from one that moved a row, an age or a run's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub cwd: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub updated_at_ms: i64,
    /// When the session was created — the rail orders conversations newest
    /// first by this. Defaults to 0 for an agent that predates the stamp; the
    /// rail then falls back to `updated_at_ms`.
    #[serde(default, deserialize_with = "de_null_default")]
    pub created_at_ms: i64,
    #[serde(default, deserialize_with = "de_null_default")]
    pub model: String,
    #[serde(default)]
    pub session_name: Option<String>,
    #[serde(default)]
    pub parent_session_id: Option<String>,
    #[serde(default)]
    pub is_streaming: Option<bool>,
    // extra field carried by list_sessions (first message preview)
    #[serde(default)]
    pub first_message: Option<String>,
    /// How many user turns the session has taken.
    ///
    /// A session is listed from the moment a client creates it, before its
    /// first prompt, and zero is how the agent says "opened, never spoken in"
    /// — the rail drops those rows (see `workbench::live::is_conversation`).
    /// Optional because a peer that predates the field omits it, and an absent
    /// count is "unknown", not zero: the rail must not hide a whole history
    /// because an older agent left the field out.
    #[serde(default)]
    pub query_count: Option<i64>,
}

// ============================================================================
// Model Info (from list_models)
// ============================================================================

/// Port of `ModelInfo` from `rpc/types.ts` (from list_models).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    /// Display name (was "name").
    pub label: String,
    pub provider: String,
    /// Was "image".
    #[serde(default)]
    pub supports_images: bool,
    /// Default thinking level for this model.
    #[serde(default)]
    pub thinking_level: String,
    /// The levels this model offers, in display order, starting with
    /// `"default"` (which means "send no thinking/effort parameter"). Every
    /// other entry is a wire value sent verbatim (`"off"` = explicit disable,
    /// arbitrary strings allowed).
    ///
    /// `None` when the payload omits the field entirely: an agent that predates
    /// `thinkingLevels`, whose models fall back to the legacy six levels. A
    /// current agent always sends a non-empty list, so `Some([])` never occurs
    /// and is treated as the implicit `default` alone.
    #[serde(default)]
    pub thinking_levels: Option<Vec<String>>,
    /// The level a conversation starts at on this model, already clamped to
    /// [`Self::thinking_levels`] by the agent. `"default"` on a current agent;
    /// absent on an older one.
    #[serde(default)]
    pub default_thinking_level: Option<String>,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub is_default: bool,
}

impl ModelInfo {
    /// `provider/id` when the provider is non-empty, else bare `id`
    /// (mirrors `item.provider ? \`${item.provider}/${item.id}\` : item.id` —
    /// an empty provider string is falsy in JS).
    pub fn full_id(&self) -> String {
        if self.provider.is_empty() {
            self.id.clone()
        } else {
            format!("{}/{}", self.provider, self.id)
        }
    }
}

// ============================================================================
// Agent Events
// ============================================================================

/// A single projected stream event (`AgentEvent` in grpc-client.ts). `data`
/// is the parsed `StreamEvent.data` payload (empty object when absent) —
/// the TS client spreads it over the envelope keys.
#[derive(Debug, Clone, Default)]
pub struct AgentEvent {
    pub r#type: String,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub epoch: i64,
    pub idx: i64,
    pub event_id: Option<String>,
    pub timestamp: Option<String>,
    pub projection_snapshot: bool,
    pub snapshot_cursor: i64,
    pub snapshot_events: Vec<ProjectedRunEvent>,
    pub data: serde_json::Value,
}

impl AgentEvent {
    /// `data.text` helper (text_chunk / tool_delta / agent_end payloads).
    pub fn text(&self) -> &str {
        self.data
            .get("text")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
    }
}

/// `ProjectedRunEvent` — one compressed event inside a projection snapshot.
#[derive(Debug, Clone)]
pub struct ProjectedRunEvent {
    pub r#type: String,
    pub data: String,
    pub idx: i64,
}

/// `eventListeners` receive these (mirrors grpc-client.ts `EventListener`).
pub type EventListener = Box<dyn Fn(&AgentEvent) + Send + 'static>;

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            label: id.into(),
            provider: provider.into(),
            supports_images: false,
            thinking_level: "off".into(),
            thinking_levels: None,
            default_thinking_level: None,
            context_window: 128_000,
            is_default: false,
        }
    }

    /// `list_models` on a current agent: the declared list is default-first,
    /// with the effective default alongside it.
    #[test]
    fn model_info_parses_the_declared_thinking_levels() {
        let info: ModelInfo = serde_json::from_str(
            r#"{"id":"k3","label":"K3","provider":"future","thinkingLevel":"default",
                "thinkingLevels":["default","off","minimal","low","medium","high","xhigh","max"],
                "defaultThinkingLevel":"default","contextWindow":262144}"#,
        )
        .expect("parse");
        assert_eq!(info.thinking_level, "default");
        assert_eq!(
            info.thinking_levels,
            Some(
                ["default", "off", "minimal", "low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            )
        );
        assert_eq!(info.default_thinking_level.as_deref(), Some("default"));
    }

    /// An older agent omits both fields: the TUI must be able to tell that
    /// apart from a current agent that legitimately declares only `default`.
    #[test]
    fn model_info_tells_a_missing_level_list_apart_from_an_empty_one() {
        let legacy: ModelInfo = serde_json::from_str(
            r#"{"id":"k3","label":"K3","provider":"future","thinkingLevel":"high"}"#,
        )
        .expect("parse");
        assert_eq!(legacy.thinking_levels, None);
        assert_eq!(legacy.default_thinking_level, None);

        let declared: ModelInfo = serde_json::from_str(
            r#"{"id":"plain","label":"Plain","provider":"future","thinkingLevel":"default",
                "thinkingLevels":["default"],"defaultThinkingLevel":"default"}"#,
        )
        .expect("parse");
        assert_eq!(declared.thinking_levels, Some(vec!["default".to_string()]));
    }

    #[test]
    fn full_id_prepends_provider() {
        assert_eq!(model("openai", "gpt-4o").full_id(), "openai/gpt-4o");
    }

    #[test]
    fn full_id_with_empty_provider_is_bare_id() {
        assert_eq!(model("", "local-model").full_id(), "local-model");
    }

    #[test]
    fn get_state_parses_real_payload_with_camel_case_terminal_acks() {
        // Mirrors the real agent payload after #384 typed-RPC: camelCase
        // everywhere, including TerminalAck keys (decode.rs emits runId /
        // runSequence / clientRequestId).
        let json = r#"{
            "model": "deepseek-v4-pro",
            "thinkingLevel": "high",
            "isStreaming": true,
            "sessionId": "s1",
            "explicitSession": true,
            "autoCompactionEnabled": false,
            "queryCount": 3,
            "activeRun": {"runId": "r1", "epoch": 2, "state": "running", "lastEventIdx": 10},
            "queuedRuns": [{"runId": "r2", "runSequence": 3, "clientRequestId": "c", "state": "queued", "queuePosition": 1, "acceptedAt": "2026-08-07T00:00:00Z", "displayText": "hi"}],
            "recentTerminalAcks": [{"runId": "r0", "runSequence": 1, "clientRequestId": "x", "state": "terminal", "reason": "superseded"}]
        }"#;
        let state: RpcSessionState = serde_json::from_str(json).expect("parse");
        assert_eq!(state.model.as_deref(), Some("deepseek-v4-pro"));
        assert_eq!(state.thinking_level, "high");
        assert!(state.is_streaming);
        assert_eq!(state.session_id, "s1");
        assert!(state.explicit_session);
        assert!(!state.auto_compaction_enabled);
        assert_eq!(state.query_count, 3);
        let active = state.active_run.expect("active run");
        assert_eq!(active.run_id, "r1");
        assert_eq!(active.last_event_idx, 10);
        assert_eq!(state.queued_runs.len(), 1);
        assert_eq!(state.queued_runs[0].queue_position, 1);
        assert_eq!(state.recent_terminal_acks.len(), 1);
        assert_eq!(state.recent_terminal_acks[0].run_id, "r0");
        assert_eq!(state.recent_terminal_acks[0].reason, "superseded");
    }

    #[test]
    fn get_state_accepts_legacy_snake_case_terminal_acks() {
        // Pre-#384 agents sent the JSON `data` string with snake_case ack
        // keys; the aliases must keep those decodable too.
        let json = r#"{
            "thinkingLevel": "high",
            "recentTerminalAcks": [{"run_id": "r0", "run_sequence": 1, "client_request_id": "x", "state": "terminal", "reason": "superseded"}]
        }"#;
        let state: RpcSessionState = serde_json::from_str(json).expect("parse");
        assert_eq!(state.recent_terminal_acks.len(), 1);
        assert_eq!(state.recent_terminal_acks[0].run_id, "r0");
        assert_eq!(state.recent_terminal_acks[0].run_sequence, 1);
        assert_eq!(state.recent_terminal_acks[0].client_request_id, "x");
    }

    // ─── Wire-contract tests ────────────────────────────────────────────
    //
    // Every typed payload the TUI consumes is pinned to the decoder's REAL
    // output shape here. The wire JSON is built by serializing
    // `future_rpc::payloads` / `payloads_ext` structs — the very types
    // `decode::response_data` produces — instead of a hand-written mock
    // string. A hand-written mock is exactly what let the
    // camelCase/snake_case drift through: the mock asserted a shape the real
    // decoder never emitted. If a future refactor changes the decoder's
    // casing or field set, these structs change and this test fails loudly
    // (rather than freezing the footer silently).

    #[test]
    fn get_state_wire_round_trip_parses_into_client_state() {
        use future_rpc::payloads::{
            GetStatePayload, QueuedRunAttachment, QueuedRunState, RunStateSnapshot, TerminalAck,
        };
        let payload = GetStatePayload {
            agent_instance_id: "agent_x".into(),
            model: "future/deepseek-flash".into(),
            image_support: false,
            thinking_level: "high".into(),
            is_streaming: true,
            is_compacting: false,
            session_file: None,
            session_id: Some("s1".into()),
            session_name: Some("hi".into()),
            explicit_session: true,
            auto_compaction_enabled: true,
            query_count: 3,
            version: "0.0.2".into(),
            cwd: "/tmp".into(),
            skills: vec![],
            context_files: vec![],
            extensions: None,
            context_window: 1_000_000,
            context_tokens: 42_000,
            context_percent: 4.2,
            catalogue_fetched_at: Some(1_786_060_800),
            usage: future_rpc::message::SessionUsage {
                input_tokens: 123_456,
                output_tokens: 789,
                cache_read_tokens: 100_000,
                cache_write_tokens: 0,
                reasoning_tokens: None,
                cost_cny: 0.1234,
                cost_input_cny: 0.01,
                cost_output_cny: 0.02,
                cost_cache_read_cny: 0.09,
                cost_cache_write_cny: 0.0,
                ..Default::default()
            },
            permission_level: "all".into(),
            parent_session_id: None,
            created_by: "tui".into(),
            source_meta: serde_json::Value::Null,
            active_run: Some(RunStateSnapshot {
                run_id: "run_1".into(),
                epoch: Some(3),
                run_sequence: Some(3),
                state: "running".into(),
                last_event_idx: Some(99),
            }),
            queued_runs: vec![QueuedRunState {
                run_id: "run_2".into(),
                run_sequence: 4,
                client_request_id: "c2".into(),
                state: "queued".into(),
                queue_position: 1,
                accepted_at: "2026-08-07T00:00:00Z".into(),
                display_text: "hi".into(),
                attachments: vec![QueuedRunAttachment {
                    path: "/tmp/queued.png".into(),
                    kind: "image".into(),
                    name: "queued.png".into(),
                    size: 2048,
                }],
                // The TUI draws a queued row from its text alone; an answer
                // card is a desktop/mobile affordance, so this fixture carries
                // none (which is also what an older Agent reports).
                choice: None,
            }],
            recent_terminal_acks: vec![TerminalAck {
                run_id: "run_0".into(),
                run_sequence: 1,
                client_request_id: "c0".into(),
                state: "terminal".into(),
                reason: "superseded".into(),
            }],
            queued_count: 1,
            interrupted_run: None,
            requested_run: None,
            pending_approvals: vec![],
            sandbox_tier: None,
            append_system_prompt: String::new(),
            context_files_enabled: true,
            custom_system_prompt: String::new(),
            event_journal_error: None,
        };
        // `decode::response_data` returns exactly this serialization.
        let wire = serde_json::to_value(&payload).expect("serialize decoder output");
        let state: RpcSessionState =
            serde_json::from_value(wire).expect("TUI must parse the decoder's get_state output");
        assert_eq!(state.usage.cost_cny, 0.1234);
        assert_eq!(state.usage.input_tokens, 123_456);
        assert_eq!(state.recent_terminal_acks.len(), 1);
        assert_eq!(state.recent_terminal_acks[0].run_id, "run_0");
        assert_eq!(state.recent_terminal_acks[0].run_sequence, 1);
        assert_eq!(state.recent_terminal_acks[0].reason, "superseded");
        assert_eq!(state.active_run.as_ref().map(|a| a.epoch), Some(3));
        assert_eq!(
            state.active_run.as_ref().map(|a| a.last_event_idx),
            Some(99)
        );
        assert_eq!(state.queued_runs[0].display_text, "hi");
        assert_eq!(state.queued_runs[0].queue_position, 1);
    }

    #[test]
    fn prompt_ack_wire_round_trip_parses_into_client_run_ack() {
        use future_rpc::payloads_ext::{RunAcceptedState, RunAck as WireAck};
        let wire = serde_json::to_value(WireAck {
            run_id: "run_1".into(),
            run_epoch: 3,
            accepted_state: RunAcceptedState::Running,
            run_sequence: Some(3),
            queue_position: None,
        })
        .expect("serialize");
        let ack: RunAck = serde_json::from_value(wire).expect("TUI must parse prompt ack");
        assert_eq!(ack.run_id, "run_1");
        assert_eq!(ack.run_epoch, 3);
        assert_eq!(ack.accepted_state, "running");
        assert_eq!(ack.run_sequence, Some(3));
        assert_eq!(ack.queue_position, None);
    }

    #[test]
    fn list_sessions_wire_round_trip_parses_into_client_summary() {
        use future_rpc::payloads::SessionSummaryPayload;
        let wire = serde_json::to_value(SessionSummaryPayload {
            id: "s1".into(),
            session_name: Some("hi".into()),
            model: "future/deepseek-flash".into(),
            cwd: "/tmp".into(),
            updated_at_ms: 1786060800000,
            created_at_ms: 1786030800000,
            parent_session_id: None,
            first_message: None,
            query_count: 3,
            is_streaming: true,
        })
        .expect("serialize");
        let summary: SessionSummary =
            serde_json::from_value(wire).expect("TUI must parse list_sessions rows");
        assert_eq!(summary.id, "s1");
        assert_eq!(summary.created_at_ms, 1786030800000);
        assert_eq!(summary.session_name.as_deref(), Some("hi"));
        assert_eq!(summary.is_streaming, Some(true));
        assert_eq!(summary.query_count, Some(3));
    }

    /// The rail drops a session the agent reports as never spoken in, so the
    /// count it decides by has to survive the wire — and a peer that omits it
    /// must read as "unknown", not as zero, or an older agent's whole history
    /// would be filtered out.
    #[test]
    fn a_summary_without_a_query_count_is_unknown_not_empty() {
        let summary: SessionSummary = serde_json::from_str(
            r#"{"id":"s1","sessionName":"hi","model":"m","cwd":"/tmp","updatedAtMs":1}"#,
        )
        .expect("parse");
        assert_eq!(summary.query_count, None);
        let empty: SessionSummary = serde_json::from_str(
            r#"{"id":"s2","sessionName":null,"model":"m","cwd":"/tmp","updatedAtMs":1,"queryCount":0}"#,
        )
        .expect("parse");
        assert_eq!(empty.query_count, Some(0));
    }

    #[test]
    fn missing_get_state_fields_default() {
        let state: RpcSessionState =
            serde_json::from_str(r#"{"thinkingLevel": "off"}"#).expect("parse");
        assert_eq!(state.session_id, "");
        assert_eq!(state.query_count, 0);
        assert!(state.queued_runs.is_empty());
        assert!(state.active_run.is_none());
        assert_eq!(state.usage.cost_cny, 0.0);
    }

    fn agent_event_with_data(data: serde_json::Value) -> AgentEvent {
        AgentEvent {
            r#type: "text_chunk".into(),
            session_id: None,
            run_id: None,
            epoch: 0,
            idx: 0,
            event_id: None,
            timestamp: None,
            projection_snapshot: false,
            snapshot_cursor: 0,
            snapshot_events: Vec::new(),
            data,
        }
    }

    #[test]
    fn agent_event_text_reads_data_text() {
        let ev = agent_event_with_data(serde_json::json!({"text": "hello"}));
        assert_eq!(ev.text(), "hello");
    }

    #[test]
    fn agent_event_text_defaults_to_empty() {
        let ev = agent_event_with_data(serde_json::json!({}));
        assert_eq!(ev.text(), "");
        // Non-string text is not returned either.
        let ev = agent_event_with_data(serde_json::json!({"text": 5}));
        assert_eq!(ev.text(), "");
    }
}
