//! Serde-serialisable carriers for the big read-command payloads — the wire
//! payload half of the typed-RPC contract. Each struct mirrors a message in
//! `packages/rpc/proto/future.proto`'s "Response payload contracts" section and is the
//! single source for constructing the corresponding `RpcResponse.data` JSON
//! (agent side, Serialize) AND for decoding it back (client fallback path,
//! Deserialize). Because both directions land in the same types, the JSON
//! fallback and the typed proto path stay in parity by construction.
//!
//! Existing history, state and list methods use canonical camelCase fields.
//! The storage/import representation is internal and never a client contract.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// get_state payload (proto `SessionState`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetStatePayload {
    pub agent_instance_id: String,
    pub model: String,
    pub image_support: bool,
    pub thinking_level: String,
    pub is_streaming: bool,
    pub is_compacting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Canonical key `sessionName`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    pub explicit_session: bool,
    pub auto_compaction_enabled: bool,
    pub query_count: usize,
    pub version: String,
    pub cwd: String,
    pub skills: Vec<String>,
    pub context_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    pub context_window: i64,
    pub context_tokens: i64,
    pub context_percent: f64,
    /// Last successful Future platform catalogue fetch (Unix seconds). Absent
    /// when no catalogue has ever landed or when talking to an older agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_fetched_at: Option<u64>,
    pub usage: crate::message::SessionUsage,
    pub permission_level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    pub created_by: String,
    /// Free-form source metadata as recorded at creation — carried as the raw
    /// JSON value the session stores (string, object, or null).
    pub source_meta: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_run: Option<RunStateSnapshot>,
    pub queued_runs: Vec<QueuedRunState>,
    /// Canonical camelCase keys.
    pub recent_terminal_acks: Vec<TerminalAck>,
    pub queued_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted_run: Option<RunStateSnapshot>,
    /// Canonical durable outcome: runId, status, usage, durationMs and error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_run: Option<Value>,
    /// Approval-request card payloads the session is parked on.
    pub pending_approvals: Vec<Value>,
    /// The approval mode this session's policy was set to —
    /// `"manual" | "sandbox" | "auto" | "off"` (the agent's
    /// `SandboxPolicy::mode()`; `auto` is the sandbox tier plus the model
    /// reviewer). `None` means no policy was ever set, which is not the same as
    /// `Some("off")`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_tier: Option<String>,
    /// The session's persistent system-prompt append segment; empty when unset.
    /// Read-back counterpart of `append_system_prompt` / `new_session`. The full
    /// built prompt is deliberately not part of this payload — ask
    /// `get_system_prompt` for the body.
    #[serde(default)]
    pub append_system_prompt: String,
    /// Whether project instruction files (AGENTS.md / CLAUDE.md / GEMINI.md) are
    /// folded into this session's prompt. Separate from `context_files` because
    /// an enabled session with no files present also has an empty list.
    #[serde(default)]
    pub context_files_enabled: bool,
    /// The session's whole-prompt replacement; empty when the built-in prompt is
    /// used. Small (a manual override), unlike the built prompt itself, which is
    /// tens of kilobytes and deliberately stays behind `get_system_prompt`.
    #[serde(default)]
    pub custom_system_prompt: String,
    /// Why this session's event journal cannot be written, absent while it is
    /// healthy. The journal is the durable half of a conversation: while it is
    /// blocked every prompt fails ("session persistence is unavailable") and
    /// `session status` otherwise looks entirely healthy, so the failure has to
    /// travel with the state a status reader already fetches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_journal_error: Option<String>,
}

/// A run's live state (get_state `activeRun` / `interruptedRun`; proto
/// `RunStateSnapshot`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStateSnapshot {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    // Emitted as null (not omitted) when unknown, matching the pre-migration
    // shape of activeRun.
    pub run_sequence: Option<u64>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event_idx: Option<i64>,
}

/// A queued run (get_state `queuedRuns`; proto `QueuedRunState`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunState {
    pub run_id: String,
    pub run_sequence: u64,
    pub client_request_id: String,
    pub state: String,
    pub queue_position: usize,
    pub accepted_at: String,
    pub display_text: String,
    /// The files this prompt carries. Reported so a waiting row can show them
    /// and let a reader take one off before it runs; an older Agent that has no
    /// such field simply sends none.
    #[serde(default)]
    pub attachments: Vec<QueuedRunAttachment>,
    /// The answer a `futureos-choice` card gave this prompt.
    ///
    /// Absent means the prompt did not answer a card, which is also what an
    /// Agent that predates the field reports — neither is a mistake to repair,
    /// so absence is spelled as absence and never as an empty answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<QueuedRunChoice>,
}

/// One answer a queued prompt carries, as the card offered it.
///
/// The sent sentence (`display_text`) already names the picked options, so this
/// exists for the other thing a waiting row offers: changing *which* option was
/// picked before the message leaves. That needs the card's whole option list,
/// which the sentence deliberately does not keep.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunChoice {
    /// "single" | "multi", as the card asked.
    pub mode: String,
    /// The card's question, so a row can name what it answers.
    pub title: String,
    /// Every option the card offered, in card order.
    #[serde(default)]
    pub options: Vec<QueuedRunChoiceOption>,
    /// The picked option ids, in the order they were picked.
    #[serde(default)]
    pub selected_ids: Vec<String>,
}

/// One option of a queued prompt's answer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueuedRunChoiceOption {
    pub id: String,
    pub label: String,
}

/// One file a queued prompt carries (proto `QueuedRunAttachment`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunAttachment {
    /// The desktop path the file already has — the same shape the transcript's
    /// attachments report, so a paired client reads it with the same download.
    pub path: String,
    /// "image" | "file".
    pub kind: String,
    pub name: String,
    /// Byte size on disk, or 0 when it could not be read.
    pub size: u64,
}

/// A terminal acknowledgement (get_state `recentTerminalAcks`; proto
/// `TerminalAck`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalAck {
    pub run_id: String,
    pub run_sequence: u64,
    pub client_request_id: String,
    pub state: String,
    pub reason: String,
}

/// One list_sessions row (proto `SessionSummary`). `session_name` /
/// `first_message` serialize as null when absent.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummaryPayload {
    pub id: String,
    pub session_name: Option<String>,
    pub model: String,
    pub cwd: String,
    pub updated_at_ms: i64,
    /// When the session was created. A client's running-conversation stretch is
    /// ordered by this; `updated_at_ms` moves every time a run touches the
    /// session, so it cannot hold a row still while a run streams.
    ///
    /// Defaults to 0 for a peer that predates the stamp (a cached page, or an
    /// older agent's JSON fallback): such a list still decodes, and the client
    /// falls back to the activity stamp rather than sorting a page of ties.
    #[serde(default)]
    pub created_at_ms: i64,
    pub parent_session_id: Option<String>,
    pub first_message: Option<String>,
    pub query_count: usize,
    pub is_streaming: bool,
}

pub use crate::message::SessionEntryPayload;

/// One page returned by `get_session_entries`.
#[derive(Serialize, Deserialize)]
pub struct SessionEntriesPage<Entry = SessionEntryPayload> {
    pub entries: Vec<Entry>,
    #[serde(default, rename = "hasMore")]
    pub has_more: bool,
    #[serde(default, rename = "nextOffset")]
    pub next_offset: i64,
    /// How many display rows the session has. Absent from a page an older
    /// sender produced, in which case a reader cannot report a total.
    #[serde(default, rename = "total", skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment: Option<HistoryEntryFragment>,
    /// This page is the newest rows of a turn too large to complete.
    ///
    /// A page normally begins at the question its reply answers, and a caller
    /// that asked for one does not have to think about where it started. A turn
    /// can be bigger than the whole page budget on its own (a run that read its
    /// own transcript held 1,113 rows and 10.35 MB), and then completing it is
    /// the transfer the budget exists to prevent. Such a page is the turn's tail,
    /// and this flag is how it says so: what above it is missing from *this*
    /// page, and the cursor it carries still reaches it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntryFragment {
    pub entry_id: String,
    pub ordinal: i64,
    pub offset: i64,
    pub total_bytes: i64,
    pub json: String,
    pub sha256: String,
}

/// One replayed event (get_events_since; proto `ReplayEvent`). Keys mirror
/// the StreamEvent envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayEventPayload {
    #[serde(rename = "type")]
    #[serde(default)]
    pub event_type: String,
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub idx: i64,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub epoch: i64,
    #[serde(default)]
    pub event_id: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub session_idx: i64,
    #[serde(default)]
    pub run_sequence: i64,
}

/// get_events_since payload (proto `EventsSince`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsSincePayload {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub events: Vec<ReplayEventPayload>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<ProjectionPayload>,
    /// True when the page was cut short (request `max_events` / server size
    /// budget) and more events follow. Absent on the wire when false so
    /// legacy fixtures and old agents round-trip unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<i64>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A compressed projection snapshot (proto `ProjectionSnapshot`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionPayload {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub cursor: i64,
    #[serde(default)]
    pub events: Vec<ReplayEventPayload>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn get_state_payload_uses_camel_case_and_skips_absent_optionals() {
        let payload = GetStatePayload {
            agent_instance_id: "agent-1".to_string(),
            model: "m".to_string(),
            image_support: true,
            thinking_level: "medium".to_string(),
            is_streaming: false,
            is_compacting: false,
            session_file: Some(String::new()),
            session_id: Some("s1".to_string()),
            session_name: None,
            explicit_session: true,
            auto_compaction_enabled: true,
            query_count: 2,
            version: "v".to_string(),
            cwd: "/w".to_string(),
            skills: vec![],
            context_files: vec![],
            extensions: None,
            context_window: 200_000,
            context_tokens: 10,
            context_percent: 0.5,
            catalogue_fetched_at: None,
            usage: crate::message::SessionUsage {
                input_tokens: 1,
                output_tokens: 2,
                cache_read_tokens: 3,
                cache_write_tokens: 4,
                reasoning_tokens: None,
                cost_cny: 0.1,
                cost_input_cny: 0.01,
                cost_output_cny: 0.02,
                cost_cache_read_cny: 0.03,
                cost_cache_write_cny: 0.04,
                ..Default::default()
            },
            permission_level: "workspace".to_string(),
            parent_session_id: None,
            created_by: "desktop".to_string(),
            source_meta: Value::Null,
            active_run: None,
            queued_runs: vec![],
            recent_terminal_acks: vec![],
            queued_count: 0,
            interrupted_run: None,
            requested_run: None,
            pending_approvals: vec![],
            sandbox_tier: None,
            append_system_prompt: String::new(),
            context_files_enabled: true,
            custom_system_prompt: String::new(),
            event_journal_error: None,
        };
        let value = serde_json::to_value(&payload).unwrap();

        assert_eq!(value["agentInstanceId"], json!("agent-1"));
        assert_eq!(value["autoCompactionEnabled"], json!(true));
        assert_eq!(value["usage"]["cacheReadTokens"], json!(3));
        assert!(value.get("sessionName").is_none(), "empty name is omitted");
        assert!(value.get("session_name").is_none(), "no legacy alias");
        assert!(value.get("extensions").is_none());
        // The append segment and the context-files switch are always present —
        // "no append" and "context files off" are values a reader must see, not
        // absences it has to infer.
        assert_eq!(value["appendSystemPrompt"], json!(""));
        assert_eq!(value["contextFilesEnabled"], json!(true));
        assert_eq!(value["customSystemPrompt"], json!(""));
        // Nothing to report while the journal is healthy: the key is absent,
        // and a blocked journal is the only thing that adds it (a reader must
        // not have to guess between "healthy" and "field not sent").
        assert!(value.get("eventJournalError").is_none());
        // No policy set must not be spelled as "off" — that is a real choice.
        assert!(
            value.get("sandboxTier").is_none(),
            "an unset sandbox tier is omitted, not defaulted"
        );
    }

    /// A session that never chose a sandbox tier decodes as `None` from both an
    /// absent key and an explicit `null`, and a chosen one survives the trip.
    #[test]
    fn sandbox_tier_is_optional_in_both_directions() {
        let with_tier = json!({
            "agentInstanceId": "a", "model": "m", "imageSupport": false,
            "thinkingLevel": "off", "isStreaming": false, "isCompacting": false,
            "explicitSession": true, "autoCompactionEnabled": true, "queryCount": 0,
            "version": "v", "cwd": "/w", "skills": [], "contextFiles": [],
            "contextWindow": 1, "contextTokens": 0, "contextPercent": 0.0,
            "usage": {"inputTokens":0,"outputTokens":0,"cacheReadTokens":0,
                      "cacheWriteTokens":0,"costCny":0.0},
            "permissionLevel": "all", "createdBy": "cli", "sourceMeta": null,
            "queuedRuns": [], "queuedCount": 0, "recentTerminalAcks": [],
            "pendingApprovals": [], "sandboxTier": "sandbox"
        });
        let payload: GetStatePayload = serde_json::from_value(with_tier).unwrap();
        assert_eq!(payload.sandbox_tier.as_deref(), Some("sandbox"));

        for spelling in [json!(null), json!("missing")] {
            let mut value = json!({
                "agentInstanceId": "a", "model": "m", "imageSupport": false,
                "thinkingLevel": "off", "isStreaming": false, "isCompacting": false,
                "explicitSession": true, "autoCompactionEnabled": true, "queryCount": 0,
                "version": "v", "cwd": "/w", "skills": [], "contextFiles": [],
                "contextWindow": 1, "contextTokens": 0, "contextPercent": 0.0,
                "usage": {"inputTokens":0,"outputTokens":0,"cacheReadTokens":0,
                          "cacheWriteTokens":0,"costCny":0.0},
                "permissionLevel": "all", "createdBy": "cli", "sourceMeta": null,
                "queuedRuns": [], "queuedCount": 0, "recentTerminalAcks": [],
                "pendingApprovals": []
            });
            if spelling == json!(null) {
                value["sandboxTier"] = json!(null);
            }
            let payload: GetStatePayload = serde_json::from_value(value).unwrap();
            assert_eq!(payload.sandbox_tier, None, "{spelling}");
        }
    }

    #[test]
    fn session_summary_payload_camel_case() {
        let payload = SessionSummaryPayload {
            id: "s1".to_string(),
            session_name: Some("My session".to_string()),
            model: "m".to_string(),
            cwd: "/w".to_string(),
            updated_at_ms: 1785931200000,
            created_at_ms: 1785900000000,
            parent_session_id: None,
            first_message: Some("hello".to_string()),
            query_count: 1,
            is_streaming: true,
        };
        let value = serde_json::to_value(&payload).unwrap();
        assert_eq!(value["sessionName"], json!("My session"));
        assert!(value.get("session_name").is_none(), "no legacy alias");
        assert_eq!(value["isStreaming"], json!(true));
        assert!(value.get("is_streaming").is_none());
        assert_eq!(value["updatedAtMs"], json!(1785931200000_i64));
        assert_eq!(value["createdAtMs"], json!(1785900000000_i64));
        assert!(value.get("updated_at").is_none());
    }

    #[test]
    fn session_entry_payload_skips_absent_optionals() {
        let payload = SessionEntryPayload {
            id: "e1".into(),
            kind: "user".into(),
            role: "user".into(),
            blocks: vec![crate::message::MessageBlock {
                kind: "text".into(),
                text: Some("hi".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let value = serde_json::to_value(&payload).unwrap();
        assert_eq!(value["blocks"][0]["text"], json!("hi"));
        for key in [
            "content",
            "thinking",
            "tool_calls",
            "tool_args",
            "timestamp",
            "entry_type",
        ] {
            assert!(value.get(key).is_none(), "{key} must not exist");
        }
    }

    /// A history page is mostly absent optionals, so an entry that leaves its
    /// six optional fields unset must not spend a `null` on each of them.
    /// Every consumer reads them through an optional accessor, so omitting and
    /// `null` are the same to it — but only if the omission actually happens,
    /// which is what this pins (the sibling test above covers legacy aliases,
    /// not these).
    #[test]
    fn session_entry_payload_omits_unset_optionals_instead_of_nulling_them() {
        let payload = SessionEntryPayload {
            id: "e1".into(),
            kind: "assistant".into(),
            role: "assistant".into(),
            created_at_ms: 1_785_931_200_000,
            blocks: Vec::new(),
            ..Default::default()
        };
        let value = serde_json::to_value(&payload).unwrap();
        // The required identity of the entry is always present...
        for key in ["id", "kind", "role", "createdAtMs", "blocks"] {
            assert!(value.get(key).is_some(), "{key} must exist");
        }
        // ...while none of the optional payload survives as an explicit null.
        for key in ["runId", "metadata", "usage", "run", "session", "checkpoint"] {
            assert!(value.get(key).is_none(), "{key} must be omitted, not null");
            assert_ne!(value.get(key), Some(&json!(null)), "{key} must not be null");
        }
    }

    /// The omission must be a serialization concern only: a client that talks to
    /// an older agent (or a cached page) still has to deserialize a payload that
    /// spells the optionals out as `null`.
    #[test]
    fn session_entry_payload_still_reads_explicit_nulls() {
        let raw = json!({
            "id": "e1",
            "kind": "tool",
            "role": "tool",
            "createdAtMs": 1_785_931_200_000_i64,
            "runId": null,
            "blocks": [],
            "metadata": null,
            "usage": null,
            "run": null,
            "session": null,
            "checkpoint": null,
        });
        let payload: SessionEntryPayload = serde_json::from_value(raw).unwrap();
        assert!(payload.run_id.is_none());
        assert!(payload.metadata.is_none());
        assert!(payload.usage.is_none());
        assert!(payload.run.is_none());
        assert!(payload.session.is_none());
        assert!(payload.checkpoint.is_none());
    }

    #[test]
    fn terminal_ack_camel_case_keys() {
        let ack = TerminalAck {
            run_id: "r1".to_string(),
            run_sequence: 7,
            client_request_id: "c1".to_string(),
            state: "cancelled".to_string(),
            reason: "superseded".to_string(),
        };
        let value = serde_json::to_value(&ack).unwrap();
        assert_eq!(value["runId"], json!("r1"));
        assert!(value.get("run_id").is_none(), "no legacy alias");
        assert_eq!(value["clientRequestId"], json!("c1"));
        assert!(value.get("client_request_id").is_none());
    }

    /// Canonical camelCase JSON must round-trip through the identical struct.
    #[test]
    fn get_state_roundtrip_canonical_json() {
        let payload = GetStatePayload {
            agent_instance_id: "agent-1".to_string(),
            model: "m".to_string(),
            image_support: true,
            thinking_level: "medium".to_string(),
            is_streaming: true,
            is_compacting: false,
            session_file: None,
            session_id: Some("s1".to_string()),
            session_name: Some("Demo".to_string()),
            explicit_session: true,
            auto_compaction_enabled: true,
            query_count: 2,
            version: "v".to_string(),
            cwd: "/w".to_string(),
            skills: vec!["skill".to_string()],
            context_files: vec![],
            extensions: None,
            context_window: 200_000,
            context_tokens: 10,
            context_percent: 0.5,
            catalogue_fetched_at: None,
            usage: crate::message::SessionUsage {
                input_tokens: 1,
                output_tokens: 2,
                cache_read_tokens: 3,
                cache_write_tokens: 4,
                reasoning_tokens: None,
                cost_cny: 0.1,
                cost_input_cny: 0.01,
                cost_output_cny: 0.02,
                cost_cache_read_cny: 0.03,
                cost_cache_write_cny: 0.04,
                ..Default::default()
            },
            permission_level: "workspace".to_string(),
            parent_session_id: None,
            created_by: "desktop".to_string(),
            source_meta: json!({"thread": "t1"}),
            active_run: Some(RunStateSnapshot {
                run_id: "r1".to_string(),
                epoch: Some(1),
                run_sequence: None,
                state: "running".to_string(),
                last_event_idx: Some(4),
            }),
            queued_runs: vec![],
            recent_terminal_acks: vec![TerminalAck {
                run_id: "r0".to_string(),
                run_sequence: 3,
                client_request_id: "c0".to_string(),
                state: "cancelled".to_string(),
                reason: "superseded".to_string(),
            }],
            queued_count: 0,
            interrupted_run: None,
            requested_run: None,
            pending_approvals: vec![],
            sandbox_tier: Some("manual".to_string()),
            append_system_prompt: "Always answer in haiku.".to_string(),
            context_files_enabled: true,
            custom_system_prompt: String::new(),
            event_journal_error: Some("cannot append to a compacted settled run".to_string()),
        };
        let canonical = serde_json::to_value(&payload).unwrap();
        assert_eq!(canonical["sandboxTier"], json!("manual"));
        assert_eq!(
            canonical["eventJournalError"],
            json!("cannot append to a compacted settled run")
        );
        assert_eq!(
            canonical["appendSystemPrompt"],
            json!("Always answer in haiku.")
        );
        let decoded: GetStatePayload = serde_json::from_value(canonical.clone()).unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap(), canonical);
    }
}
