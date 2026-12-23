//! Wire-parity round-trips: for every Tier-1 command, a realistic fixture of
//! the agent's canonical JSON must survive encode → typed → decode unchanged
//! (canonical casing, null-vs-absent semantics). Typed commands ride the
//! typed `payload` only (empty `data`); untyped commands keep the JSON string.

use crate::{decode, encode, proto};
use serde_json::{json, Value};

/// Encode `fixture` (the agent's canonical wire JSON), then decode the typed
/// payload back and require the exact original value.
fn assert_command_parity(command: &str, fixture: Value) {
    let payload = encode::response_payload(command, &fixture)
        .unwrap_or_else(|| panic!("{command}: encode returned None"));

    let resp = proto::RpcResponse {
        id: "req-1".to_string(),
        r#type: "response".to_string(),
        command: command.to_string(),
        success: true,
        data: String::new(),
        error: String::new(),
        error_code: String::new(),
        error_data: String::new(),
        payload: Some(payload),
    };
    assert_eq!(
        decode::response_data(&resp),
        fixture,
        "{command}: typed-only decode must equal the wire JSON"
    );
}

/// Full get_state wire JSON: canonical camelCase keys, null run-sequence
/// semantics on the interrupted run, an object source_meta, a full approval
/// card and a completed run_terminal.
///
/// The requested run's `usage` carries only the members the run set:
/// `MessageUsage` omits an unset member rather than spelling it as `null`, and
/// an explicit-null peer payload still decodes to the same value (pinned in
/// `message.rs`).
///
/// Parsed from a raw string: the fixture is too nested for the `json!`
/// macro's default recursion limit.
fn get_state_fixture() -> Value {
    serde_json::from_str(
        r#"{
            "agentInstanceId": "agent-1",
            "model": "future/future-model",
            "imageSupport": true,
            "thinkingLevel": "medium",
            "isStreaming": true,
            "isCompacting": false,
            "sessionId": "s1",
            "sessionName": "Demo",
            "explicitSession": true,
            "autoCompactionEnabled": true,
            "queryCount": 2,
            "version": "1.0.5",
            "cwd": "/w",
            "skills": ["skill-a"],
            "contextFiles": ["CLAUDE.md"],
            "contextFilesEnabled": true,
            "appendSystemPrompt": "Always answer in haiku.",
            "customSystemPrompt": "You are terse.",
            "eventJournalError": "cannot append to a compacted settled run",
            "contextWindow": 200000,
            "contextTokens": 1234,
            "contextPercent": 0.62,
            "usage":{"inputTokens":100,"outputTokens":50,"cacheReadTokens":10,"cacheWriteTokens":5,"reasoningTokens":7,"providerCredits":0.0,"creditsPartial":true,"estimatedCostCny":0.01,"estimatePartial":false,"estimatedCostUsd":0.0014285714285714286,"openCodeCostUsd":0.0,"openCodePartial":true,"costCny":0.01,"costInputCny":0.002,"costOutputCny":0.004,"costCacheReadCny":0.003,"costCacheWriteCny":0.001},
            "permissionLevel": "workspace",
            "createdBy": "desktop",
            "sourceMeta": {"threadId": "t1"},
            "activeRun": {
                "runId": "r1",
                "epoch": 2,
                "runSequence": 5,
                "state": "running",
                "lastEventIdx": 9
            },
            "queuedRuns": [{
                "runId": "r2",
                "runSequence": 6,
                "clientRequestId": "c1",
                "state": "queued",
                "queuePosition": 0,
                "acceptedAt": "2026-08-06T10:00:00Z",
                "displayText": "next",
                "attachments": [{
                    "path": "/Users/x/shot.png",
                    "kind": "image",
                    "name": "shot.png",
                    "size": 4096
                }]
            }],
            "recentTerminalAcks": [{
                "runId": "r0",
                "runSequence": 4,
                "clientRequestId": "c0",
                "state": "cancelled",
                "reason": "superseded"
            }],
            "queuedCount": 1,
            "interruptedRun": {
                "runId": "r-old",
                "runSequence": null,
                "state": "interrupted_by_restart"
            },
            "requestedRun": {
                "runId": "r0",
                "status": "completed",
                "usage": {"outputTokens":123,"reasoningTokens":0},
                "durationMs": 4567,
                "error":null
            },
            "pendingApprovals": [{
                "type": "approval_request",
                "approval_request_id": "approval_1",
                "session_id": "s1",
                "tool_id": "call_1",
                "tool_name": "shell",
                "kind": "tool",
                "risk_level": "medium",
                "title": "Run command",
                "summary": "ls -la",
                "requested_action": {"command": "ls -la"},
                "action": {"command": "ls -la", "cwd": "/w"},
                "sandbox_boundary": null,
                "save_suggestion": {
                    "match_kind": "command_prefix",
                    "match_value": "ls",
                    "decision": "approve"
                },
                "reviewer": "user"
            }]
        }"#,
    )
    .expect("fixture parses")
}

fn list_sessions_fixture() -> Value {
    json!({
        "sessions": [
            {
                "id": "s1",
                "sessionName": "My session",
                "model": "future/future-model",
                "cwd": "/w",
                "updatedAtMs": 20670000,
                "createdAtMs": 20660000,
                "parentSessionId": "p1",
                "firstMessage": "hello",
                "queryCount": 3,
                "isStreaming": false
            },
            {
                // Unnamed session: sessionName / firstMessage are JSON null.
                "id": "s2",
                "sessionName": null,
                "model": "m",
                "cwd": "/w2",
                "updatedAtMs": 20671000,
                "createdAtMs": 20661000,
                "parentSessionId": "",
                "firstMessage": null,
                "queryCount": 0,
                "isStreaming": true
            }
        ]
    })
}

fn get_session_entries_fixture() -> Value {
    use crate::message::{MessageBlock, MessageRun, MessageUsage, SessionEntryPayload};
    let entries = vec![
        SessionEntryPayload {
            id: "e1".into(),
            kind: "user".into(),
            role: "user".into(),
            created_at_ms: 100,
            blocks: vec![MessageBlock {
                kind: "text".into(),
                text: Some("synthetic prompt".into()),
                ..Default::default()
            }],
            ..Default::default()
        },
        SessionEntryPayload {
            id: "e2".into(),
            kind: "assistant".into(),
            role: "assistant".into(),
            created_at_ms: 200,
            run_id: Some("r1".into()),
            blocks: vec![
                MessageBlock {
                    kind: "reasoning".into(),
                    text: Some("synthetic thought".into()),
                    provider_metadata: Some(json!({"vendor":{"signature":"opaque"}})),
                    ..Default::default()
                },
                MessageBlock {
                    kind: "tool_call".into(),
                    tool_call_id: Some("tc1".into()),
                    name: Some("read".into()),
                    arguments: Some(json!({"path":"synthetic.txt"})),
                    ..Default::default()
                },
                MessageBlock {
                    kind: "text".into(),
                    text: Some("after tool".into()),
                    ..Default::default()
                },
            ],
            usage: Some(MessageUsage {
                input_tokens: Some(12),
                output_tokens: Some(4),
                cache_read_tokens: Some(2),
                cache_write_tokens: Some(0),
                reasoning_tokens: Some(2),
            }),
            run: Some(MessageRun {
                status: Some("completed".into()),
                error: None,
                duration_ms: Some(100),
            }),
            ..Default::default()
        },
        SessionEntryPayload {
            id: "e3".into(),
            kind: "tool".into(),
            role: "tool".into(),
            created_at_ms: 300,
            run_id: Some("r1".into()),
            blocks: vec![MessageBlock {
                kind: "tool_result".into(),
                tool_call_id: Some("tc1".into()),
                text: Some("result".into()),
                is_error: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        },
    ];
    json!({"entries":entries})
}

fn get_events_since_fixture() -> Value {
    json!({
        "runId": "r1",
        "events": [
            {
                "type": "agent_start",
                "data": "{\"type\":\"agent_start\",\"started_at_ms\":1750000000000}",
                "runId": "r1",
                "idx": 0,
                "sessionId": "s1",
                "epoch": 1,
                "eventId": "ev-0",
                "timestamp": "2026-08-06T10:00:00Z",
                "sessionIdx": -1,
                "runSequence": 1
            },
            {
                "type": "text_chunk",
                "data": "{\"type\":\"text_chunk\",\"text\":\"hi\"}",
                "runId": "r1",
                "idx": 1,
                "sessionId": "s1",
                "epoch": 1,
                "eventId": "ev-1",
                "timestamp": "2026-08-06T10:00:01Z",
                "sessionIdx": -1,
                "runSequence": 1
            }
        ],
        "truncated": false
    })
}

#[test]
fn get_state_wire_parity() {
    assert_command_parity("get_state", get_state_fixture());
}

#[test]
fn list_sessions_wire_parity() {
    assert_command_parity("list_sessions", list_sessions_fixture());
}

#[test]
fn get_session_entries_wire_parity() {
    assert_command_parity("get_session_entries", get_session_entries_fixture());
}

#[test]
fn get_events_since_wire_parity() {
    assert_command_parity("get_events_since", get_events_since_fixture());
}

#[test]
fn get_events_since_has_more_wire_parity() {
    // A paged response (hasMore: true) must survive the typed round-trip;
    // the flag is absent on the wire when false (legacy shape).
    let mut fixture = get_events_since_fixture();
    fixture["hasMore"] = json!(true);
    assert_command_parity("get_events_since", fixture);
}

#[test]
fn get_events_since_with_projection_parity() {
    let fixture = json!({
        "runId": "r1",
        "events": [],
        "truncated": true,
        "projection": {
            "runId": "r1",
            "cursor": 512,
            "events": [{
                "type": "tool_end",
                "data": "{\"type\":\"tool_end\",\"tool_id\":\"c1\",\"text\":\"ok\"}",
                "runId": "r1",
                "idx": 512,
                "sessionId": "s1",
                "epoch": 1,
                "eventId": "ev-512",
                "timestamp": "2026-08-06T10:05:00Z",
                "sessionIdx": -1,
                "runSequence": 1
            }]
        }
    });
    assert_command_parity("get_events_since", fixture);
}

#[test]
fn typed_getters_match_struct_semantics() {
    let fixture = get_state_fixture();
    let payload = encode::response_payload("get_state", &fixture).unwrap();
    let resp = proto::RpcResponse {
        id: "req-1".to_string(),
        r#type: "response".to_string(),
        command: "get_state".to_string(),
        success: true,
        data: String::new(),
        error: String::new(),
        error_code: String::new(),
        error_data: String::new(),
        payload: Some(payload),
    };
    let state = decode::decode_get_state(&resp).expect("typed get_state decode");
    assert_eq!(state.session_name.as_deref(), Some("Demo"));
    assert_eq!(state.source_meta, json!({"threadId": "t1"}));
    let interrupted = state.interrupted_run.expect("interrupted run");
    assert_eq!(interrupted.epoch, None, "omitted epoch stays absent");
    assert_eq!(interrupted.run_sequence, None, "null runSequence → None");
    let ack = &state.recent_terminal_acks[0];
    assert_eq!(ack.run_id, "r0");
    assert_eq!(state.pending_approvals.len(), 1);
    assert_eq!(
        state.pending_approvals[0]["save_suggestion"]["match_value"],
        "ls"
    );
    // The session-level system-prompt fields survive the proto trip in both
    // directions — a typed get_state carries no JSON fallback, so a field that
    // is missing from the proto is silently lost rather than merely untyped.
    assert_eq!(state.append_system_prompt, "Always answer in haiku.");
    assert!(state.context_files_enabled);
    // The whole-prompt override survives the proto trip too.
    assert_eq!(state.custom_system_prompt, "You are terse.");
    // …and so does the reason a session cannot be written: without the proto
    // field this is exactly the fact a typed get_state would silently drop.
    assert_eq!(
        state.event_journal_error.as_deref(),
        Some("cannot append to a compacted settled run")
    );
}

#[test]
fn encode_unknown_command_yields_none() {
    assert!(encode::response_payload("set_model", &json!({"model": "m"})).is_none());
    assert!(encode::response_payload("get_state", &json!("not an object")).is_none());
}

#[test]
fn empty_response_decodes_to_null() {
    let resp = proto::RpcResponse {
        id: "req-1".to_string(),
        r#type: "response".to_string(),
        command: "new_session".to_string(),
        success: true,
        data: String::new(),
        error: String::new(),
        error_code: String::new(),
        error_data: String::new(),
        payload: None,
    };
    assert_eq!(decode::response_data(&resp), Value::Null);
    assert_eq!(decode::response_data_str(&resp), "");
}

// ── prompt ack / models / info / skills / ops commands ──────────────────────

#[test]
fn prompt_ack_wire_parity() {
    // Running ack: queue identity absent.
    assert_command_parity(
        "prompt",
        json!({
            "run_id": "run-a",
            "run_epoch": 7,
            "accepted_state": "running"
        }),
    );
    // Queued ack: queue identity present, run_epoch zero.
    assert_command_parity(
        "prompt",
        json!({
            "run_id": "run-b",
            "run_epoch": 0,
            "accepted_state": "queued",
            "run_sequence": 3,
            "queue_position": 0
        }),
    );
}

#[test]
fn list_models_wire_parity() {
    assert_command_parity(
        "list_models",
        json!({
            "models": [
                {
                    "id": "m1",
                    "label": "Model One",
                    "provider": "future",
                    "supportsImages": true,
                    "supportsAudio": true,
                    "supportsVideo": false,
                    "thinkingLevel": "high",
                    "contextWindow": 200000,
                    "isDefault": true,
                    "description": "旗舰模型",
                    "descriptionEn": "Flagship model",
                    "recommended": true
                },
                {
                    // Catalog entry without descriptions: JSON null.
                    "id": "m2",
                    "label": "Model Two",
                    "provider": "future",
                    "supportsImages": false,
                    "thinkingLevel": "off",
                    "contextWindow": 8000,
                    "isDefault": false,
                    "description": null,
                    "descriptionEn": null,
                    "recommended": false
                },
                {
                    // A model whose `models.json` declares a level list: the two
                    // fields travel, so clients can filter their pickers instead
                    // of offering a level the agent would clamp away.
                    "id": "m3",
                    "label": "Model Three",
                    "provider": "custom",
                    "supportsImages": false,
                    "thinkingLevel": "high",
                    "thinkingLevels": ["off", "low", "high"],
                    "defaultThinkingLevel": "low",
                    "contextWindow": 128000,
                    "isDefault": false,
                    "description": null,
                    "descriptionEn": null,
                    "recommended": false
                }
            ],
            "defaultModel": "m1",
            "isScoped": false,
            "builtinProviders": {
                "openai": {
                    "name": "OpenAI",
                    "modelCount": 12,
                    "baseUrl": "https://api.openai.com/v1"
                }
            }
        }),
    );
    // Without builtinProviders (the default list_models call).
    assert_command_parity(
        "list_models",
        json!({
            "models": [],
            "defaultModel": "",
            "isScoped": false
        }),
    );
}

#[test]
fn get_agent_info_wire_parity() {
    assert_command_parity(
        "get_agent_info",
        json!({
            "version": "1.0.5",
            "agentInstanceId": "agent-1",
            "skillsCount": 4
        }),
    );
}

#[test]
fn get_agent_readiness_wire_parity() {
    assert_command_parity(
        "get_agent_readiness",
        json!({
            "version": "1.0.5",
            "agentInstanceId": "agent-1",
            "protocolVersion": 1,
            "dataRootId": "0".repeat(64),
            "storageSchemaVersion": 6
        }),
    );
}

#[test]
fn get_commands_wire_parity() {
    assert_command_parity(
        "get_commands",
        json!({
            "commands": [
                {
                    "name": "review",
                    "description": "Review a pull request",
                    "nameZh": "评审",
                    "descriptionZh": "评审拉取请求",
                    "source": "skill"
                },
                {
                    // Skill without localized fields: JSON null.
                    "name": "init",
                    "description": "Initialize a CLAUDE.md",
                    "nameZh": null,
                    "descriptionZh": null,
                    "source": "skill"
                }
            ]
        }),
    );
}

#[test]
fn compact_wire_parity() {
    assert_command_parity(
        "compact",
        json!({
            "operationId": "cmp-1",
            "accepted": true
        }),
    );
}

#[test]
fn shell_wire_parity() {
    assert_command_parity("shell", json!({"output": "hello\n", "exitCode": 0}));
    assert_command_parity("shell", json!({"output": "boom", "exitCode": 127}));
}

#[test]
fn cycle_model_wire_parity() {
    assert_command_parity(
        "cycle_model",
        json!({"model": "provider/next", "thinkingLevel": "high", "isScoped": false}),
    );
    // Empty-catalog edge case: isScoped absent.
    assert_command_parity("cycle_model", json!({"model": "", "thinkingLevel": ""}));
}

#[test]
fn sync_future_models_wire_parity() {
    assert_command_parity(
        "sync_future_models",
        json!({"synced": true, "modelCount": 42, "revision": 7}),
    );
}

#[test]
fn refresh_skills_wire_parity() {
    // snake_case wire shape — the exception among these payloads.
    assert_command_parity(
        "refresh_skills",
        json!({"skills_count": 2, "skills": ["a", "b"], "refreshed": true}),
    );
}

#[test]
fn get_session_stats_wire_parity() {
    // cost travels as a float in the typed form (proto double); the agent's
    // current hardcoded `0` integer literal normalizes to 0.0 on that path,
    // which every consumer reads as the same number.
    assert_command_parity(
        "get_session_stats",
        json!({
            "sessionFile": "",
            "sessionId": "s1",
            "userMessages": 3,
            "assistantMessages": 3,
            "toolCalls": 5,
            "toolResults": 5,
            "totalMessages": 16,
            "tokens": {"input": 100, "output": 20, "cacheRead": 75, "cacheWrite": 5,
                       "cacheHitRate": 0.75, "reasoningTokens": 6, "total": 120},
            "providerCredits":0.0,"creditsPartial":true,"estimatedCostCny":0.0,"estimatePartial":false,"estimatedCostUsd":0.0,"openCodeCostUsd":0.0,"openCodePartial":true,
            "cost": 0.0
        }),
    );
}

#[test]
fn legacy_stats_decode_without_inventing_reasoning_or_a_hit_rate() {
    let legacy: crate::payloads_ext::StatsTokensPayload = serde_json::from_value(json!({
        "input": 0, "output": 0, "cacheRead": 0, "total": 0
    }))
    .unwrap();
    assert_eq!(legacy.cache_write, 0);
    assert_eq!(legacy.cache_hit_rate, None);
    assert_eq!(legacy.reasoning_tokens, None);
    assert_command_parity(
        "get_session_stats",
        json!({
            "sessionFile": "", "sessionId": "s1", "userMessages": 0,
            "assistantMessages": 0, "toolCalls": 0, "toolResults": 0, "totalMessages": 0,
            "tokens": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                       "cacheHitRate": null, "total": 0},
            "cost": 0.0
        }),
    );
}

#[test]
fn get_runtime_metrics_wire_parity() {
    // Healthy journal: eventJournalError is JSON null (the agent emits null,
    // not an absent key, for Option fields built with json!).
    assert_command_parity(
        "get_runtime_metrics",
        json!({
            "sessionId": "s1",
            "activeRunGauge": 1,
            "staleEpochDrops": 0,
            "persistenceDegraded": 0,
            "broadcastLag": 2,
            "ringTruncations": 0,
            "activeRunId": "run-1",
            "queuedRuns": 1,
            "queuedBytes": 256,
            "eventJournalHealthy": true,
            "eventJournalError": null
        }),
    );
    // Idle + degraded journal: activeRunId null, error present.
    assert_command_parity(
        "get_runtime_metrics",
        json!({
            "sessionId": "s1",
            "activeRunGauge": 0,
            "staleEpochDrops": 1,
            "persistenceDegraded": 3,
            "broadcastLag": 0,
            "ringTruncations": 1,
            "activeRunId": null,
            "queuedRuns": 0,
            "queuedBytes": 0,
            "eventJournalHealthy": false,
            "eventJournalError": "disk full"
        }),
    );
}

#[test]
fn get_session_events_since_wire_parity() {
    assert_command_parity(
        "get_session_events_since",
        json!({
            "events": [{
                "type": "model_changed",
                "data": "{\"model\":\"provider/next\"}",
                "sessionId": "s1",
                "sessionIdx": 4,
                "eventId": "sev-1",
                "timestamp": "2026-08-06T10:00:00Z"
            }]
        }),
    );
}

// ── event payloads ───────────────────────────────────────────────────────────

#[test]
fn producer_tool_and_truncation_fields_survive_typed_wire() {
    // Source: agent/src/rpc/prompt_helpers.rs::run_event_to_sse and its
    // typed_run_events_preserve_public_wire_shapes fixtures, not proto-shaped data.
    for wire in [
        json!({"type":"tool_start","phase":"execution","tool_id":"call","tool_name":"shell","tool_args":{"command":"echo ok"}}),
        json!({"type":"tool_start","phase":"input","tool_id":"call","tool_name":"read","tool_args":{"path":"a.txt"},"tc_index":1}),
    ] {
        assert_event_parity("tool_start", wire);
    }
    for snapshot in [true, false] {
        assert_event_parity(
            "tool_delta",
            json!({"snapshot":snapshot,"type":"tool_delta","text":"{}","tool_id":"call","tc_index":2}),
        );
    }
    // Source: agent/src/rpc/session_prompt.rs terminal truncation projection.
    assert_event_parity(
        "agent_end",
        json!({"state":"incomplete","reason":"incomplete","usage":{"output_tokens":7},"truncation":{"turns_so_far":3,"output_len":12,"tool_calls_so_far":1,"detected_by":"clean_eof"}}),
    );
    assert_event_parity(
        "usage",
        json!({"type":"usage","stopReason":"tool_calls","usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,"reasoning_tokens":5,"provider_metadata":{"vendor":{"trace":"preserved"}}}}),
    );
}

/// Event wire-parity: encode the real wire `data` JSON into the typed form,
/// then verify (a) data-first decode returns the original JSON verbatim
/// (byte-stable for journal/NATS consumers during the migration window) and
/// (b) typed-only decode reconstructs the canonical shape — the wire JSON
/// minus the redundant injected `type` key.
fn assert_event_parity(event_type: &str, wire_data: Value) {
    let encoded = encode::event_payload(event_type, &wire_data.to_string())
        .unwrap_or_else(|| panic!("{event_type}: event encode returned None"));
    // Exercise the protobuf wire, not just an in-memory carrier conversion.
    let bytes = prost::Message::encode_to_vec(&encoded);
    let encoded = <proto::EventPayload as prost::Message>::decode(bytes.as_slice()).unwrap();

    // Dual-write: the original data string wins, byte-stable.
    let event = proto::StreamEvent {
        r#type: event_type.to_string(),
        data: wire_data.to_string(),
        payload: Some(encoded.clone()),
        ..Default::default()
    };
    assert_eq!(
        decode::event_data(&event),
        wire_data,
        "{event_type}: data-first decode must return the wire JSON"
    );
    assert_eq!(
        decode::event_data_json(&event),
        wire_data.to_string(),
        "{event_type}: data-first decode must return the wire string verbatim"
    );

    // Typed-only (future state): canonical reconstruction = wire minus the
    // redundant injected `type` key.
    let mut canonical = wire_data.clone();
    if let Some(object) = canonical.as_object_mut() {
        object.remove("type");
    }
    let typed_only = proto::StreamEvent {
        r#type: event_type.to_string(),
        data: String::new(),
        payload: Some(encoded),
        ..Default::default()
    };
    assert_eq!(
        decode::event_data(&typed_only),
        canonical,
        "{event_type}: typed-only decode must equal the canonical shape"
    );
}

#[test]
fn text_chunk_event_parity() {
    assert_event_parity("text_chunk", json!({"text": "Hello"}));
}

#[test]
fn user_message_event_parity() {
    assert_event_parity("user_message", json!({"text": "do the thing"}));
}

#[test]
fn error_event_parity() {
    assert_event_parity("error", json!({"error": ""}));
    // Inline run-error build (no injected type key)...
    assert_event_parity("error", json!({"error": "model exploded"}));
    // ...and the provider-derived variant with the injected type key: both
    // reconstruct to the same canonical shape.
    assert_event_parity("error", json!({"type": "error", "error": "provider error"}));
}

#[test]
fn agent_start_event_parity() {
    assert_event_parity(
        "agent_start",
        json!({"type": "agent_start", "started_at_ms": 1750000000000_u64}),
    );
}

#[test]
fn agent_end_event_parity() {
    // Clean completion with run totals.
    assert_event_parity(
        "agent_end",
        json!({
            "type": "agent_end",
            "state": "completed",
            "usage": {"output_tokens": 42, "reasoning_tokens": 9},
            "duration_ms": 1234
        }),
    );
    // Truncated stream marker.
    assert_event_parity(
        "agent_end",
        json!({
            "type": "agent_end",
            "state": "completed",
            "usage": {"output_tokens": 7},
            "duration_ms": 99,
            "reason": "incomplete"
        }),
    );
    // Early task-spawn failure: only the error.
    assert_event_parity(
        "agent_end",
        json!({"type": "agent_end", "error": "Failed to start accepted run task"}),
    );
}

#[test]
fn thinking_event_parity() {
    assert_event_parity(
        "thinking_delta",
        json!({"type": "thinking_delta", "text": "Let me consider...", "block_id": "r1"}),
    );
    assert_event_parity(
        "thinking_start",
        json!({"type": "thinking_start", "block_id": "r1"}),
    );
    assert_event_parity(
        "thinking_end",
        json!({"type": "thinking_end", "block_id": "r1"}),
    );
}

#[test]
fn tool_start_event_parity() {
    assert_event_parity(
        "tool_start",
        json!({
            "type": "tool_start",
            "tool_name": "shell",
            "tool_id": "call_1",
            "tool_args": {"command": "ls -la"}
        }),
    );
    // JSON-encoded-string arguments variant (some providers).
    assert_event_parity(
        "tool_start",
        json!({
            "type": "tool_start",
            "tool_name": "read",
            "tool_id": "call_2",
            "tool_args": "{\"path\":\"a.txt\"}"
        }),
    );
}

#[test]
fn tool_delta_event_parity() {
    assert_event_parity(
        "tool_delta",
        json!({
            "type": "tool_delta",
            "tool_id": "call_1",
            "text": "{\"comma",
            "tc_index": 2
        }),
    );
}

#[test]
fn tool_end_event_parity() {
    // Shell soft-fail semantics. The serializer omits empty `text` (it only
    // inserts non-empty strings), so no `text` key here.
    assert_event_parity(
        "tool_end",
        json!({
            "type": "tool_end",
            "tool_name": "shell",
            "tool_id": "call_1",
            "exit_code": 1,
            "is_soft_fail": true
        }),
    );
    // write/edit target path + output.
    assert_event_parity(
        "tool_end",
        json!({
            "type": "tool_end",
            "tool_name": "write",
            "tool_id": "call_2",
            "text": "File written",
            "target_path": "/w/a.txt"
        }),
    );
    // Error result.
    assert_event_parity(
        "tool_end",
        json!({
            "type": "tool_end",
            "tool_name": "shell",
            "tool_id": "call_3",
            "text": "partial output",
            "error": "command failed"
        }),
    );
}

#[test]
fn usage_event_parity() {
    assert_event_parity(
        "usage",
        json!({
            "type": "usage",
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 50,
                "total_tokens": 150,
                "cache_read_tokens": 20,
                "cache_write_tokens": 5,
                "credit_cost": 0.0002
            }
        }),
    );
}

#[test]
fn approval_request_event_parity() {
    assert_event_parity(
        "approval_request",
        json!({
            "type": "approval_request",
            "approval_request_id": "approval_1",
            "session_id": "s1",
            "tool_id": "call_1",
            "tool_name": "shell",
            "kind": "tool",
            "risk_level": "medium",
            "title": "Run command",
            "summary": "ls -la",
            "requested_action": {"command": "ls -la"},
            "action": {"command": "ls -la", "cwd": "/w"},
            "sandbox_boundary": null,
            "save_suggestion": {
                "match_kind": "command_prefix",
                "match_value": "ls",
                "decision": "approve"
            },
            "reviewer": "user"
        }),
    );
}

#[test]
fn approval_decision_event_parity() {
    assert_event_parity(
        "approval_decision",
        json!({
            "type": "approval_decision",
            "approval_request_id": "approval_1",
            "tool_id": "call_1",
            "status": "approved",
            "note": ""
        }),
    );
}

#[test]
fn pass_through_events_stay_untyped() {
    // Settings/ping/sideband events have no typed member; encode returns
    // None and they keep riding the JSON `data` string.
    for (event_type, data) in [
        ("model_changed", json!({"model": "provider/next"})),
        ("ping", json!({"type": "ping"})),
        (
            "tool_sandboxed",
            json!({"type": "tool_sandboxed", "command": "ls"}),
        ),
        ("persistence_error", json!({"error": "disk full"})),
        (
            "compaction_end",
            json!({"type": "compaction_end", "tokens_before": 1}),
        ),
    ] {
        assert!(
            encode::event_payload(event_type, &data.to_string()).is_none(),
            "{event_type}: must stay on the JSON data string"
        );
    }
}

/// Hot-path budget: text_chunk is emitted per token, so its typed encode
/// must stay cheap. Generous ceiling (5µs/event) — a regression beyond this
/// fails the build instead of silently taxing the stream. Measured cost on
/// dev hardware is well under 1µs.
#[test]
fn text_chunk_encode_stays_within_budget() {
    let data = r#"{"text":"a streaming token"}"#.to_string();
    let iterations = 20_000u32;
    let encode_all = || {
        for _ in 0..iterations {
            std::hint::black_box(encode::event_payload("text_chunk", &data));
        }
    };
    // Warm-up (allocator/JIT-free Rust, but keep the first-touch cost out).
    encode_all();
    let per_event = cheapest_per_iteration(iterations, &encode_all);
    assert!(
        per_event < std::time::Duration::from_micros(5),
        "text_chunk encode too slow: {per_event:?}/event"
    );
}

/// [`text_chunk_encode_stays_within_budget`]'s clock: the one cost the loop under
/// test is responsible for.
///
/// A wall clock charges whatever the *host* did to this thread to the loop — this
/// suite runs 31 tests in parallel, and under 6× CPU oversubscription (several
/// `cargo test` runs at once, the recorded condition) the loop was descheduled
/// often enough to red at 21 of 60 runs with the encoder unchanged. On unix the
/// thread's own CPU time is read instead, so being taken off the CPU costs
/// nothing; platforms without that reading fall back to the cheapest of several
/// passes, which is what a wall clock can offer without the host's noise.
#[cfg(unix)]
fn cheapest_per_iteration(iterations: u32, run: &dyn Fn()) -> std::time::Duration {
    let start = thread_cpu_time();
    run();
    (thread_cpu_time() - start) / iterations
}

#[cfg(not(unix))]
fn cheapest_per_iteration(iterations: u32, run: &dyn Fn()) -> std::time::Duration {
    let mut cheapest = std::time::Duration::MAX;
    for _ in 0..15 {
        let start = std::time::Instant::now();
        run();
        cheapest = cheapest.min(start.elapsed() / iterations);
    }
    cheapest
}

/// CPU time consumed by the calling thread.
#[cfg(unix)]
fn thread_cpu_time() -> std::time::Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `clock_gettime` only writes through the pointer it is given, and
    // `CLOCK_THREAD_CPUTIME_ID` is always readable for the calling thread.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    assert_eq!(rc, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID) failed");
    std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

#[test]
fn shell_attempts_event_and_history_metadata_survive_typed_transport() {
    let facts = json!({"cwd":"/repo", "duration_ms":8,
        "status":"exited", "exit_code":2, "is_soft_fail":false, "is_error":true,
        "attempts":[{"status":"exited","exit_code":7,"duration_ms":4,"output":"original [exit: 0]","output_truncated":false,"escalated":false},
        {"status":"exited","exit_code":2,"duration_ms":4,"output":"retry","output_truncated":false,"escalated":true}],
        "approval":"approved","note":null});
    assert_event_parity(
        "tool_end",
        json!({"tool_id":"command", "tool_name":"shell", "shell_result":facts}),
    );
    // History metadata shares the existing typed JSON metadata transport.
    let typed: crate::shell_result::ShellResult = serde_json::from_value(facts.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), facts);
}
