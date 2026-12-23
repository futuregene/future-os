//! Decode side of the typed-RPC wire contract: typed proto payload →
//! canonical JSON `Value` (canonical camelCase keys), plus typed getters for
//! clients that want the payload structs directly.
//!
//! Every entry point falls back to the JSON `data` string when the typed
//! payload is absent (an untyped command, or a pre-typed-RPC agent).

use crate::payloads::{
    EventsSincePayload, GetStatePayload, ProjectionPayload, ReplayEventPayload, SessionEntriesPage,
    SessionEntryPayload, SessionSummaryPayload,
};
use crate::proto;
use proto::response_payload::Kind;
use serde_json::{json, Value};

/// The response payload as a JSON value. Typed payload first (reconstructed
/// into the canonical dual-casing shape), JSON `data` fallback second.
/// Empty `data` without a typed payload yields `Value::Null`.
pub fn response_data(resp: &proto::RpcResponse) -> Value {
    if let Some(value) = typed_response_data(resp) {
        return value;
    }
    if resp.data.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(&resp.data).unwrap_or(Value::Null)
}

/// Canonical JSON text of [`response_data`] — for consumers that persist or
/// republish the payload string (GUI event journal, NATS bridge).
pub fn response_data_str(resp: &proto::RpcResponse) -> String {
    match response_data(resp) {
        Value::Null => String::new(),
        value => serde_json::to_string(&value).unwrap_or_default(),
    }
}

fn typed_response_data(resp: &proto::RpcResponse) -> Option<Value> {
    let kind = resp.payload.as_ref()?.kind.as_ref()?;
    match kind {
        Kind::GetState(state) => {
            let payload = session_state_from_proto(state);
            let value = serde_json::to_value(&payload).ok()?;
            Some(value)
        }
        Kind::ListSessions(response) => {
            let rows: Vec<Value> = response
                .sessions
                .iter()
                .map(session_summary_from_proto)
                .map(|row| serde_json::to_value(&row))
                .collect::<Result<_, _>>()
                .ok()?;
            let value = json!({ "sessions": rows });
            Some(value)
        }
        Kind::GetSessionEntries(response) => {
            let entries: Vec<Value> = response
                .entries
                .iter()
                .map(session_entry_from_proto)
                .map(|entry| serde_json::to_value(&entry))
                .collect::<Result<_, _>>()
                .ok()?;
            let mut value = json!({ "entries": entries });
            // Unpaged responses carry proto defaults too. Preserve meaningful
            // final-page offsets without inventing pagination on unpaged reads.
            if response.has_more || response.next_offset != 0 {
                value["hasMore"] = Value::Bool(response.has_more);
                value["nextOffset"] = Value::Number(response.next_offset.into());
            }
            if let Some(fragment) = &response.fragment {
                value["fragment"] = json!({"entryId":fragment.entry_id,"ordinal":fragment.ordinal,
                    "offset":fragment.offset,"totalBytes":fragment.total_bytes,"json":fragment.json,"sha256":fragment.sha256});
            }
            Some(value)
        }
        Kind::GetEventsSince(events) => {
            let payload = events_since_from_proto(events);
            serde_json::to_value(&payload).ok()
        }
        Kind::Prompt(ack) => serde_json::to_value(prompt_ack_from_proto(ack)).ok(),
        Kind::ListModels(response) => serde_json::to_value(list_models_from_proto(response)).ok(),
        Kind::GetAgentInfo(info) => serde_json::to_value(agent_info_from_proto(info)).ok(),
        Kind::GetAgentReadiness(info) => {
            serde_json::to_value(agent_readiness_from_proto(info)).ok()
        }
        Kind::GetCommands(response) => serde_json::to_value(commands_from_proto(response)).ok(),
        Kind::Compact(result) => serde_json::to_value(compact_from_proto(result)).ok(),
        Kind::Shell(result) => serde_json::to_value(shell_from_proto(result)).ok(),
        Kind::CycleModel(result) => serde_json::to_value(cycle_model_from_proto(result)).ok(),
        Kind::SyncFutureModels(result) => {
            serde_json::to_value(sync_future_models_from_proto(result)).ok()
        }
        Kind::RefreshSkills(result) => serde_json::to_value(refresh_skills_from_proto(result)).ok(),
        Kind::GetSessionStats(response) => {
            serde_json::to_value(session_stats_from_proto(response)).ok()
        }
        Kind::GetRuntimeMetrics(response) => {
            serde_json::to_value(runtime_metrics_from_proto(response)).ok()
        }
        Kind::GetSessionEventsSince(response) => {
            serde_json::to_value(session_events_since_from_proto(response)).ok()
        }
        Kind::SuggestSkill(result) => serde_json::to_value(suggest_skill_from_proto(result)).ok(),
        // Exhaustive on purpose: a new oneof member fails the build here
        // until it gets a decoder (or an explicit `=> None` to keep the JSON
        // `data` fallback).
    }
}

// ── Typed getters (typed-first, JSON fallback) ──────────────────────────────

/// get_state payload, decoded from the typed wire form when present.
pub fn decode_get_state(resp: &proto::RpcResponse) -> Option<GetStatePayload> {
    if let Some(Kind::GetState(state)) = resp.payload.as_ref().and_then(|p| p.kind.as_ref()) {
        return Some(session_state_from_proto(state));
    }
    fallback_value(resp).and_then(|value| serde_json::from_value(value).ok())
}

/// list_sessions rows, decoded from the typed wire form when present.
pub fn decode_list_sessions(resp: &proto::RpcResponse) -> Option<Vec<SessionSummaryPayload>> {
    if let Some(Kind::ListSessions(response)) = resp.payload.as_ref().and_then(|p| p.kind.as_ref())
    {
        return Some(
            response
                .sessions
                .iter()
                .map(session_summary_from_proto)
                .collect(),
        );
    }
    fallback_value(resp).and_then(|value| {
        let rows = value.get("sessions")?.as_array()?.clone();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(serde_json::from_value(row).ok()?);
        }
        Some(out)
    })
}

/// get_session_entries rows, decoded from the typed wire form when present.
pub fn decode_session_entries(resp: &proto::RpcResponse) -> Option<Vec<SessionEntryPayload>> {
    decode_session_entries_page(resp).map(|page| page.entries)
}

/// A complete `get_session_entries` page, including continuation metadata.
pub fn decode_session_entries_page(resp: &proto::RpcResponse) -> Option<SessionEntriesPage> {
    if let Some(Kind::GetSessionEntries(response)) =
        resp.payload.as_ref().and_then(|p| p.kind.as_ref())
    {
        return Some(SessionEntriesPage {
            fragment: response
                .fragment
                .as_ref()
                .map(|f| crate::payloads::HistoryEntryFragment {
                    entry_id: f.entry_id.clone(),
                    ordinal: f.ordinal,
                    offset: f.offset,
                    total_bytes: f.total_bytes,
                    json: f.json.clone(),
                    sha256: f.sha256.clone(),
                }),
            entries: response
                .entries
                .iter()
                .map(session_entry_from_proto)
                .collect(),
            has_more: response.has_more,
            next_offset: response.next_offset,
            total: response.total,
            // The agent never truncates a page: it cuts slices by rows and
            // bytes, and this flag is about the walk that completes an
            // exchange, which happens here on the host (`history::read_page`).
            truncated: false,
        });
    }
    fallback_value(resp).and_then(|value| {
        let rows = value.get("entries")?.as_array()?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            entries.push(serde_json::from_value(row.clone()).ok()?);
        }
        Some(SessionEntriesPage {
            fragment: value
                .get("fragment")
                .filter(|v| !v.is_null())
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .ok()?,
            entries,
            has_more: value
                .get("hasMore")
                .or_else(|| value.get("has_more"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            next_offset: value
                .get("nextOffset")
                .or_else(|| value.get("next_offset"))
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            total: value.get("total").and_then(Value::as_i64),
            truncated: value
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    })
}

/// get_events_since payload, decoded from the typed wire form when present.
pub fn decode_events_since(resp: &proto::RpcResponse) -> Option<EventsSincePayload> {
    if let Some(Kind::GetEventsSince(events)) = resp.payload.as_ref().and_then(|p| p.kind.as_ref())
    {
        return Some(events_since_from_proto(events));
    }
    fallback_value(resp).and_then(events_since_from_value)
}

/// Decode the released JSON replay envelope without making one malformed row
/// poison the whole page. Older clients treated every field independently and
/// supplied safe defaults; keep that compatibility at the protocol boundary
/// while all native callers consume one typed shape.
fn events_since_from_value(value: Value) -> Option<EventsSincePayload> {
    let object = value.as_object()?;
    let events = object.get("events")?.as_array()?;
    Some(EventsSincePayload {
        run_id: object
            .get("runId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        events: events
            .iter()
            .enumerate()
            .map(|(index, event)| replay_event_from_value(event, index as i64))
            .collect(),
        truncated: object
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        projection: object.get("projection").and_then(projection_from_value),
        watermark: object.get("watermark").and_then(Value::as_i64),
        has_more: object
            .get("hasMore")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn projection_from_value(value: &Value) -> Option<ProjectionPayload> {
    let object = value.as_object()?;
    let events = object.get("events")?.as_array()?;
    Some(ProjectionPayload {
        run_id: object
            .get("runId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        cursor: object.get("cursor").and_then(Value::as_i64).unwrap_or(-1),
        events: events
            .iter()
            .enumerate()
            .map(|(index, event)| replay_event_from_value(event, index as i64))
            .collect(),
    })
}

fn replay_event_from_value(value: &Value, fallback_idx: i64) -> ReplayEventPayload {
    let field = |name: &str| value.get(name);
    ReplayEventPayload {
        event_type: field("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        data: field("data")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        run_id: field("runId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        idx: field("idx").and_then(Value::as_i64).unwrap_or(fallback_idx),
        session_id: field("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        epoch: field("epoch").and_then(Value::as_i64).unwrap_or_default(),
        event_id: field("eventId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        timestamp: field("timestamp")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        session_idx: field("sessionIdx").and_then(Value::as_i64).unwrap_or(-1),
        run_sequence: field("runSequence")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    }
}

fn fallback_value(resp: &proto::RpcResponse) -> Option<Value> {
    if resp.data.is_empty() {
        return None;
    }
    serde_json::from_str(&resp.data).ok()
}

// ── proto → payload struct conversions ──────────────────────────────────────

pub(crate) fn session_state_from_proto(state: &proto::SessionState) -> GetStatePayload {
    GetStatePayload {
        agent_instance_id: state.agent_instance_id.clone(),
        model: state.model.clone(),
        image_support: state.image_support,
        thinking_level: state.thinking_level.clone(),
        is_streaming: state.is_streaming,
        is_compacting: state.is_compacting,
        session_file: state.session_file.clone(),
        session_id: state.session_id.clone(),
        session_name: state.session_name.clone(),
        explicit_session: state.explicit_session,
        auto_compaction_enabled: state.auto_compaction_enabled,
        query_count: state.query_count.max(0) as usize,
        version: state.version.clone(),
        cwd: state.cwd.clone(),
        skills: state.skills.clone(),
        context_files: state.context_files.clone(),
        extensions: if state.extensions.is_empty() {
            None
        } else {
            Some(state.extensions.clone())
        },
        context_window: state.context_window,
        context_tokens: state.context_tokens,
        context_percent: state.context_percent,
        catalogue_fetched_at: state.catalogue_fetched_at,
        usage: state
            .usage
            .as_ref()
            .map(|usage| crate::message::SessionUsage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cache_read_tokens: usage.cache_read_tokens,
                cache_write_tokens: usage.cache_write_tokens,
                reasoning_tokens: usage.reasoning_tokens,
                cost_cny: usage.cost_cny,
                provider_credits: usage.provider_credits,
                credits_partial: usage.credits_partial,
                estimated_cost_cny: usage.estimated_cost_cny,
                estimate_partial: usage.estimate_partial,
                estimated_cost_usd: usage.estimated_cost_usd,
                open_code_cost_usd: usage.open_code_cost_usd,
                open_code_partial: usage.open_code_partial,
                cost_input_cny: usage.cost_input_cny,
                cost_output_cny: usage.cost_output_cny,
                cost_cache_read_cny: usage.cost_cache_read_cny,
                cost_cache_write_cny: usage.cost_cache_write_cny,
            })
            .unwrap_or_default(),
        permission_level: state.permission_level.clone(),
        parent_session_id: state.parent_session_id.clone(),
        created_by: state.created_by.clone(),
        // Serialized JSON value → re-inflated (null when empty/unparseable).
        source_meta: inflate_json_value(&state.source_meta),
        active_run: state.active_run.as_ref().map(run_state_snapshot_from_proto),
        queued_runs: state
            .queued_runs
            .iter()
            .map(queued_run_from_proto)
            .collect(),
        recent_terminal_acks: state
            .recent_terminal_acks
            .iter()
            .map(terminal_ack_from_proto)
            .collect(),
        queued_count: state.queued_count.max(0) as usize,
        interrupted_run: state
            .interrupted_run
            .as_ref()
            .map(run_state_snapshot_from_proto),
        requested_run: state.requested_run.as_ref().map(run_terminal_from_proto),
        pending_approvals: state
            .pending_approvals
            .iter()
            .map(approval_card_from_proto)
            .collect(),
        sandbox_tier: state.sandbox_tier.clone(),
        append_system_prompt: state.append_system_prompt.clone(),
        context_files_enabled: state.context_files_enabled,
        custom_system_prompt: state.custom_system_prompt.clone(),
        event_journal_error: state.event_journal_error.clone(),
    }
}

/// Re-inflate a serialized-JSON carrier field into the original JSON value.
/// Empty strings decode to `Value::Null` (the wire uses them for null/absent).
pub(crate) fn inflate_json_value(raw: &str) -> Value {
    if raw.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

fn run_state_snapshot_from_proto(
    snapshot: &proto::RunStateSnapshot,
) -> crate::payloads::RunStateSnapshot {
    crate::payloads::RunStateSnapshot {
        run_id: snapshot.run_id.clone(),
        epoch: snapshot.epoch.map(|epoch| epoch as u64),
        run_sequence: snapshot.run_sequence.map(|sequence| sequence as u64),
        state: snapshot.state.clone(),
        last_event_idx: snapshot.last_event_idx,
    }
}

fn queued_run_from_proto(run: &proto::QueuedRunState) -> crate::payloads::QueuedRunState {
    crate::payloads::QueuedRunState {
        run_id: run.run_id.clone(),
        run_sequence: run.run_sequence as u64,
        client_request_id: run.client_request_id.clone(),
        state: run.state.clone(),
        queue_position: run.queue_position.max(0) as usize,
        accepted_at: run.accepted_at.clone(),
        display_text: run.display_text.clone(),
        attachments: run
            .attachments
            .iter()
            .map(|attachment| crate::payloads::QueuedRunAttachment {
                path: attachment.path.clone(),
                kind: attachment.kind.clone(),
                name: attachment.name.clone(),
                size: attachment.size.max(0) as u64,
            })
            .collect(),
        // Absent on the wire is an absent answer, not an empty one: a prompt
        // that never answered a card draws the same row it always did.
        choice: run
            .choice
            .as_ref()
            .map(|choice| crate::payloads::QueuedRunChoice {
                mode: choice.mode.clone(),
                title: choice.title.clone(),
                options: choice
                    .options
                    .iter()
                    .map(|option| crate::payloads::QueuedRunChoiceOption {
                        id: option.id.clone(),
                        label: option.label.clone(),
                    })
                    .collect(),
                selected_ids: choice.selected_ids.clone(),
            }),
    }
}

fn terminal_ack_from_proto(ack: &proto::TerminalAck) -> crate::payloads::TerminalAck {
    crate::payloads::TerminalAck {
        run_id: ack.run_id.clone(),
        run_sequence: ack.run_sequence as u64,
        client_request_id: ack.client_request_id.clone(),
        state: ack.state.clone(),
        reason: ack.reason.clone(),
    }
}

/// RunTerminalInfo → canonical durable outcome.
fn run_terminal_from_proto(info: &proto::RunTerminalInfo) -> Value {
    let usage = info
        .usage
        .as_ref()
        .map(|usage| crate::message::MessageUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            reasoning_tokens: usage.reasoning_tokens,
        });
    json!({"runId":info.run_id,"status":info.status,"durationMs":info.duration_ms,"error":info.error,"usage":usage})
}

/// ApprovalRequestInfo → the full approval card object. Modelled fields come
/// first; the `extras` JSON object (including the card's `type` key) merges
/// back in afterwards.
fn approval_card_from_proto(info: &proto::ApprovalRequestInfo) -> Value {
    let mut card = serde_json::Map::new();
    // `type` travels in extras; insert the modelled keys first so extras can
    // never clobber them.
    card.insert(
        "approval_request_id".to_string(),
        Value::String(info.approval_request_id.clone()),
    );
    card.insert(
        "session_id".to_string(),
        Value::String(info.session_id.clone()),
    );
    card.insert("tool_id".to_string(), Value::String(info.tool_id.clone()));
    card.insert(
        "tool_name".to_string(),
        Value::String(info.tool_name.clone()),
    );
    card.insert("kind".to_string(), Value::String(info.kind.clone()));
    card.insert(
        "risk_level".to_string(),
        Value::String(info.risk_level.clone()),
    );
    card.insert("title".to_string(), Value::String(info.title.clone()));
    card.insert("summary".to_string(), Value::String(info.summary.clone()));
    card.insert(
        "requested_action".to_string(),
        inflate_json_value(&info.requested_action),
    );
    card.insert("action".to_string(), inflate_json_value(&info.action));
    card.insert(
        "sandbox_boundary".to_string(),
        inflate_json_value(&info.sandbox_boundary),
    );
    // Unset save_suggestion reconstructs the wire's explicit null.
    card.insert(
        "save_suggestion".to_string(),
        match &info.save_suggestion {
            Some(raw) => inflate_json_value(raw),
            None => Value::Null,
        },
    );
    card.insert("reviewer".to_string(), Value::String(info.reviewer.clone()));
    if !info.extras.is_empty() {
        if let Ok(Value::Object(extras)) = serde_json::from_str::<Value>(&info.extras) {
            for (key, value) in extras {
                card.entry(key).or_insert(value);
            }
        }
    }
    Value::Object(card)
}

pub(crate) fn session_summary_from_proto(row: &proto::SessionSummary) -> SessionSummaryPayload {
    SessionSummaryPayload {
        id: row.id.clone(),
        session_name: row.session_name.clone(),
        model: row.model.clone(),
        cwd: row.cwd.clone(),
        updated_at_ms: row.updated_at_ms,
        created_at_ms: row.created_at_ms,
        parent_session_id: row.parent_session_id.clone(),
        first_message: row.first_message.clone(),
        query_count: row.query_count.max(0) as usize,
        is_streaming: row.is_streaming,
    }
}

pub(crate) fn session_entry_from_proto(entry: &proto::SessionEntry) -> SessionEntryPayload {
    let json = |value: &Option<String>| value.as_ref().map(|v| inflate_json_value(v));
    SessionEntryPayload {
        id: entry.id.clone(),
        role: entry.role.clone(),
        kind: entry.kind.clone(),
        created_at_ms: entry.created_at_ms,
        run_id: entry.run_id.clone(),
        metadata: json(&entry.metadata_json),
        session: json(&entry.session_json),
        checkpoint: json(&entry.checkpoint_json),
        blocks: entry
            .blocks
            .iter()
            .map(|b| crate::message::MessageBlock {
                kind: b.kind.clone(),
                text: b.text.clone(),
                tool_call_id: b.tool_call_id.clone(),
                name: b.name.clone(),
                arguments: json(&b.arguments_json),
                is_error: b.is_error,
                image_url: b.image_url.clone(),
                provider_metadata: json(&b.provider_metadata_json),
                data: json(&b.data_json),
            })
            .collect(),
        usage: entry.usage.as_ref().map(|u| crate::message::MessageUsage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            reasoning_tokens: u.reasoning_tokens,
        }),
        run: entry.run.as_ref().map(|r| crate::message::MessageRun {
            status: r.status.clone(),
            error: r.error.clone(),
            duration_ms: r.duration_ms,
        }),
    }
}

pub(crate) fn events_since_from_proto(events: &proto::EventsSince) -> EventsSincePayload {
    EventsSincePayload {
        run_id: events.run_id.clone(),
        events: events.events.iter().map(replay_event_from_proto).collect(),
        truncated: events.truncated,
        projection: events.projection.as_ref().map(projection_from_proto),
        has_more: events.has_more,
        watermark: events.watermark,
    }
}

fn projection_from_proto(projection: &proto::ProjectionSnapshot) -> ProjectionPayload {
    ProjectionPayload {
        run_id: projection.run_id.clone(),
        cursor: projection.cursor,
        events: projection
            .events
            .iter()
            .map(replay_event_from_proto)
            .collect(),
    }
}

fn replay_event_from_proto(event: &proto::ReplayEvent) -> ReplayEventPayload {
    ReplayEventPayload {
        event_type: event.r#type.clone(),
        // A typed replay event may omit the legacy `data` string. Reconstruct
        // it from the typed payload so downstream JSON consumers still receive
        // text/thinking deltas; preserve byte-identical legacy data when it is
        // present.
        data: replay_event_data_json(event),
        run_id: event.run_id.clone(),
        idx: event.idx,
        session_id: event.session_id.clone(),
        epoch: event.epoch,
        event_id: event.event_id.clone(),
        timestamp: event.timestamp.clone(),
        session_idx: event.session_idx,
        run_sequence: event.run_sequence,
    }
}

// ── prompt ack ───────────────────────────────────────────────────────────────

/// Prompt acknowledgement, decoded from the typed wire form when present.
pub fn decode_prompt_ack(resp: &proto::RpcResponse) -> Option<crate::payloads_ext::RunAck> {
    if let Some(Kind::Prompt(ack)) = resp.payload.as_ref().and_then(|p| p.kind.as_ref()) {
        return Some(prompt_ack_from_proto(ack));
    }
    fallback_value(resp).and_then(|value| serde_json::from_value(value).ok())
}

pub(crate) fn prompt_ack_from_proto(ack: &proto::PromptAck) -> crate::payloads_ext::RunAck {
    crate::payloads_ext::RunAck {
        run_id: ack.run_id.clone(),
        run_epoch: ack.run_epoch,
        accepted_state: crate::payloads_ext::RunAcceptedState::parse(&ack.accepted_state)
            .unwrap_or(crate::payloads_ext::RunAcceptedState::Running),
        run_sequence: ack.run_sequence,
        queue_position: ack.queue_position,
    }
}

// ── list_models ──────────────────────────────────────────────────────────────

/// list_models payload, decoded from the typed wire form when present.
pub fn decode_list_models(
    resp: &proto::RpcResponse,
) -> Option<crate::payloads_ext::ListModelsPayload> {
    if let Some(Kind::ListModels(response)) = resp.payload.as_ref().and_then(|p| p.kind.as_ref()) {
        return Some(list_models_from_proto(response));
    }
    fallback_value(resp).and_then(|value| serde_json::from_value(value).ok())
}

fn list_models_from_proto(
    response: &proto::ListModelsResponse,
) -> crate::payloads_ext::ListModelsPayload {
    crate::payloads_ext::ListModelsPayload {
        models: response.models.iter().map(model_entry_from_proto).collect(),
        default_model: response.default_model.clone(),
        is_scoped: response.is_scoped,
        catalogue_fetched_at: response.catalogue_fetched_at,
        builtin_providers: if response.builtin_providers.is_empty() {
            None
        } else {
            Some(
                response
                    .builtin_providers
                    .iter()
                    .map(|(id, provider)| {
                        (
                            id.clone(),
                            crate::payloads_ext::BuiltinProviderPayload {
                                name: provider.name.clone(),
                                model_count: provider.model_count as usize,
                                base_url: provider.base_url.clone(),
                            },
                        )
                    })
                    .collect(),
            )
        },
    }
}

fn model_entry_from_proto(model: &proto::ModelEntry) -> crate::payloads_ext::ModelEntryPayload {
    crate::payloads_ext::ModelEntryPayload {
        id: model.id.clone(),
        label: model.label.clone(),
        provider: model.provider.clone(),
        supports_images: model.supports_images,
        supports_audio: model.supports_audio,
        supports_video: model.supports_video,
        reasoning: model.reasoning,
        thinking_level: model.thinking_level.clone(),
        thinking_levels: model.thinking_levels.clone(),
        default_thinking_level: model.default_thinking_level.clone(),
        context_window: model.context_window,
        max_tokens: model.max_tokens,
        is_default: model.is_default,
        description: model.description.clone(),
        description_en: model.description_en.clone(),
        recommended: model.recommended,
    }
}

// ── get_agent_info ───────────────────────────────────────────────────────────

fn agent_info_from_proto(info: &proto::AgentInfo) -> crate::payloads_ext::AgentInfoPayload {
    // Empty proto strings mean \"not reported\" for the optional identity
    // fields, so they map back to None rather than to an empty string.
    let present = |value: &str| (!value.is_empty()).then(|| value.to_string());
    crate::payloads_ext::AgentInfoPayload {
        version: info.version.clone(),
        agent_instance_id: info.agent_instance_id.clone(),
        skills_count: info.skills_count as usize,
        git_commit: present(&info.git_commit),
        git_commit_short: present(&info.git_commit_short),
        git_dirty: info.git_dirty,
        build_target: present(&info.build_target),
        build_profile: present(&info.build_profile),
    }
}

fn agent_readiness_from_proto(
    info: &proto::AgentReadiness,
) -> crate::payloads_ext::AgentReadinessPayload {
    crate::payloads_ext::AgentReadinessPayload {
        version: info.version.clone(),
        agent_instance_id: info.agent_instance_id.clone(),
        protocol_version: info.protocol_version,
        data_root_id: info.data_root_id.clone(),
        storage_schema_version: info.storage_schema_version,
    }
}

// ── get_commands ─────────────────────────────────────────────────────────────

fn commands_from_proto(response: &proto::CommandsResponse) -> crate::payloads_ext::CommandsPayload {
    crate::payloads_ext::CommandsPayload {
        commands: response
            .commands
            .iter()
            .map(|command| crate::payloads_ext::CommandPayload {
                name: command.name.clone(),
                description: command.description.clone(),
                name_zh: command.name_zh.clone(),
                description_zh: command.description_zh.clone(),
                source: command.source.clone(),
            })
            .collect(),
    }
}

// ── compact / shell / cycle_model / sync_future_models / refresh_skills ─────

fn compact_from_proto(result: &proto::CompactResult) -> crate::payloads_ext::CompactPayload {
    crate::payloads_ext::CompactPayload {
        operation_id: result.operation_id.clone(),
        accepted: result.accepted,
    }
}

fn shell_from_proto(result: &proto::ShellResult) -> crate::payloads_ext::ShellPayload {
    crate::payloads_ext::ShellPayload {
        output: result.output.clone(),
        exit_code: result.exit_code,
    }
}

fn cycle_model_from_proto(
    result: &proto::CycleModelResult,
) -> crate::payloads_ext::CycleModelPayload {
    crate::payloads_ext::CycleModelPayload {
        model: result.model.clone(),
        thinking_level: result.thinking_level.clone(),
        is_scoped: result.is_scoped,
    }
}

fn sync_future_models_from_proto(
    result: &proto::SyncFutureModelsResult,
) -> crate::payloads_ext::SyncFutureModelsPayload {
    crate::payloads_ext::SyncFutureModelsPayload {
        synced: result.synced,
        model_count: result.model_count as usize,
        revision: result.revision,
    }
}

fn refresh_skills_from_proto(
    result: &proto::RefreshSkillsResult,
) -> crate::payloads_ext::RefreshSkillsPayload {
    crate::payloads_ext::RefreshSkillsPayload {
        skills_count: result.skills_count as usize,
        skills: result.skills.clone(),
        refreshed: result.refreshed,
    }
}

// ── suggest_skill ────────────────────────────────────────────────────────────

fn suggest_skill_from_proto(
    result: &proto::SuggestSkillResult,
) -> crate::payloads_ext::SuggestSkillPayload {
    crate::payloads_ext::SuggestSkillPayload {
        skill: result
            .skill
            .as_ref()
            .map(|c| crate::payloads_ext::SkillCandidatePayload {
                name: c.name.clone(),
                description: c.description.clone(),
            }),
    }
}

// ── get_session_stats / get_runtime_metrics / get_session_events_since ──────

fn session_stats_from_proto(
    response: &proto::SessionStatsResponse,
) -> crate::payloads_ext::SessionStatsPayload {
    let tokens = response.tokens.unwrap_or_default();
    crate::payloads_ext::SessionStatsPayload {
        session_file: response.session_file.clone(),
        session_id: response.session_id.clone(),
        user_messages: response.user_messages as usize,
        assistant_messages: response.assistant_messages as usize,
        tool_calls: response.tool_calls as usize,
        tool_results: response.tool_results as usize,
        total_messages: response.total_messages as usize,
        tokens: crate::payloads_ext::StatsTokensPayload {
            input: tokens.input,
            output: tokens.output,
            cache_read: tokens.cache_read,
            cache_write: tokens.cache_write,
            cache_hit_rate: tokens.cache_hit_rate,
            reasoning_tokens: tokens.reasoning_tokens,
            total: tokens.total,
        },
        cost: serde_json::Value::from(response.cost),
        provider_credits: response.provider_credits,
        credits_partial: response.credits_partial,
        estimated_cost_cny: response.estimated_cost_cny,
        estimate_partial: response.estimate_partial,
        estimated_cost_usd: response.estimated_cost_usd,
        open_code_cost_usd: response.open_code_cost_usd,
        open_code_partial: response.open_code_partial,
    }
}

fn runtime_metrics_from_proto(
    response: &proto::RuntimeMetricsResponse,
) -> crate::payloads_ext::RuntimeMetricsPayload {
    crate::payloads_ext::RuntimeMetricsPayload {
        session_id: response.session_id.clone(),
        active_run_gauge: response.active_run_gauge as usize,
        stale_epoch_drops: response.stale_epoch_drops,
        persistence_degraded: response.persistence_degraded,
        broadcast_lag: response.broadcast_lag,
        ring_truncations: response.ring_truncations,
        active_run_id: response.active_run_id.clone(),
        queued_runs: response.queued_runs as usize,
        queued_bytes: response.queued_bytes as usize,
        event_journal_healthy: response.event_journal_healthy,
        event_journal_error: response.event_journal_error.clone(),
        event_journal: response
            .event_journal_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok()),
    }
}

fn session_events_since_from_proto(
    response: &proto::SessionEventsSinceResponse,
) -> crate::payloads_ext::SessionEventsSincePayload {
    crate::payloads_ext::SessionEventsSincePayload {
        events: response
            .events
            .iter()
            .map(|event| crate::payloads_ext::SessionEventRecordPayload {
                event_type: event.r#type.clone(),
                data: event.data.clone(),
                session_id: event.session_id.clone(),
                session_idx: event.session_idx,
                event_id: event.event_id.clone(),
                timestamp: event.timestamp.clone(),
            })
            .collect(),
    }
}

// ── events ───────────────────────────────────────────────────────────────────

/// The event payload as a JSON value. During the migration window the
/// original `data` string wins (byte-stable for journal/NATS consumers);
/// the typed reconstruction takes over when `data` is absent (the future
/// state once dual-write ends).
pub fn event_data(event: &proto::StreamEvent) -> Value {
    if !event.data.is_empty() {
        return serde_json::from_str(&event.data).unwrap_or(Value::Null);
    }
    typed_event_value(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

/// Canonical JSON text of [`event_data`]: the original `data` string
/// verbatim when present (byte-identical for persistence/republish
/// consumers), else the typed reconstruction.
pub fn event_data_json(event: &proto::StreamEvent) -> String {
    if !event.data.is_empty() {
        return event.data.clone();
    }
    typed_event_json(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

/// [`event_data`] for projection-snapshot events.
pub fn projected_event_data(event: &proto::ProjectedRunEvent) -> Value {
    if !event.data.is_empty() {
        return serde_json::from_str(&event.data).unwrap_or(Value::Null);
    }
    typed_event_value(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

/// [`event_data_json`] for projection-snapshot events.
pub fn projected_event_data_json(event: &proto::ProjectedRunEvent) -> String {
    if !event.data.is_empty() {
        return event.data.clone();
    }
    typed_event_json(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

/// [`event_data`] for replayed events (get_events_since).
pub fn replay_event_data(event: &proto::ReplayEvent) -> Value {
    if !event.data.is_empty() {
        return serde_json::from_str(&event.data).unwrap_or(Value::Null);
    }
    typed_event_value(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

/// [`event_data_json`] for replayed events (get_events_since).
pub fn replay_event_data_json(event: &proto::ReplayEvent) -> String {
    if !event.data.is_empty() {
        return event.data.clone();
    }
    typed_event_json(event.payload.as_ref().and_then(|p| p.kind.as_ref()))
}

fn typed_event_value(kind: Option<&proto::event_payload::Kind>) -> Value {
    let Some(kind) = kind else {
        return Value::Null;
    };
    typed_event_json_inner(kind).unwrap_or(Value::Null)
}

fn typed_event_json(kind: Option<&proto::event_payload::Kind>) -> String {
    let Some(kind) = kind else {
        return String::new();
    };
    typed_event_json_inner(kind)
        .and_then(|value| serde_json::to_string(&value).ok())
        .unwrap_or_default()
}

/// Reconstruct the canonical payload shape from the typed event form. The
/// redundant `type` key the JSON serializer injects is NOT re-added — every
/// consumer keys off the envelope type. Field presence mirrors the broadcast
/// serializer: empty strings and absent optionals stay omitted.
fn typed_event_json_inner(kind: &proto::event_payload::Kind) -> Option<serde_json::Value> {
    use crate::event_payloads as ev;
    use proto::event_payload::Kind as K;
    match kind {
        K::TextChunk(data) => serde_json::to_value(ev::TextChunkData {
            text: data.text.clone(),
        })
        .ok(),
        K::UserMessage(data) => serde_json::to_value(ev::UserMessageData {
            text: data.text.clone(),
        })
        .ok(),
        K::ThinkingDelta(data) => serde_json::to_value(ev::ThinkingDeltaData {
            text: data.text.clone(),
            block_id: data.block_id.clone(),
        })
        .ok(),
        K::ThinkingStart(data) => serde_json::to_value(ev::ThinkingMarkerData {
            block_id: data.block_id.clone(),
            ..Default::default()
        })
        .ok(),
        K::ThinkingEnd(data) => serde_json::to_value(ev::ThinkingMarkerData {
            block_id: data.block_id.clone(),
            ..Default::default()
        })
        .ok(),
        K::AgentStart(data) => serde_json::to_value(ev::AgentStartData {
            started_at_ms: data.started_at_ms,
        })
        .ok(),
        K::AgentEnd(data) => serde_json::to_value(ev::AgentEndData {
            state: data.state.clone(),
            error: data.error.clone(),
            duration_ms: data.duration_ms,
            usage: data.output_tokens.map(|tokens| ev::AgentEndUsage {
                output_tokens: tokens,
                reasoning_tokens: data.reasoning_tokens,
            }),
            reason: data.reason.clone(),
            truncation: data
                .truncation_json
                .as_deref()
                .and_then(inflate_optional_json),
        })
        .ok(),
        K::ToolStart(data) => serde_json::to_value(ev::ToolStartData {
            phase: data.phase.clone(),
            tool_id: data.tool_id.clone(),
            tool_name: data.tool_name.clone(),
            tool_args: inflate_optional_json(&data.tool_args),
            tc_index: data.tc_index,
        })
        .ok(),
        K::ToolDelta(data) => serde_json::to_value(ev::ToolDeltaData {
            snapshot: data.snapshot,
            tool_id: data.tool_id.clone(),
            text: data.text.clone(),
            tc_index: data.tc_index,
        })
        .ok(),
        K::ToolEnd(data) => serde_json::to_value(ev::ToolEndData {
            tool_id: data.tool_id.clone(),
            tool_name: data.tool_name.clone(),
            text: data.text.clone(),
            error: data.error.clone().unwrap_or_default(),
            exit_code: data.exit_code,
            is_soft_fail: data.is_soft_fail,
            target_path: data.target_path.clone(),
            shell_result: data
                .shell_result_json
                .as_deref()
                .and_then(|json| serde_json::from_str(json).ok()),
        })
        .ok(),
        K::ApprovalAssessment(data) => {
            let reported = data.reported.as_ref().map(|v| serde_json::json!({"risk":v.risk,"authorization":v.authorization,"reason_code":v.reason_code}));
            let effective = data
                .effective
                .as_ref()
                .map(|v| serde_json::json!({"risk":v.risk,"authorization":v.authorization}));
            Some(
                serde_json::json!({"assessment_id":data.assessment_id,"approval_request_id":data.approval_request_id,"tool_call_id":data.tool_call_id,"reviewer":data.reviewer,"status":data.status,"reported":reported,"effective":effective,"confidence":data.confidence,"probabilities":serde_json::from_str::<Value>(&data.probabilities_json).ok(),"model":data.model,"provider_request_id":data.provider_request_id,"error_code":data.error_code,"action":serde_json::from_str::<Value>(&data.action_json).ok(),"action_digest":data.action_digest,"attempt":data.attempt,"prompt_version":data.prompt_version,"reason_catalog_version":data.reason_catalog_version,"policy_version":data.policy_version,"duration_ms":data.duration_ms,"input_context":data.input_context_json.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok())}),
            )
        }
        K::ApprovalRequest(info) => Some(approval_card_from_proto(info)),
        K::ApprovalDecision(data) => serde_json::to_value(ev::ApprovalDecisionData {
            approval_request_id: data.approval_request_id.clone(),
            tool_id: data.tool_id.clone(),
            status: data.status.clone(),
            note: data.note.clone(),
        })
        .ok(),
        K::Usage(data) => {
            let usage = data.usage.clone().unwrap_or_default();
            serde_json::to_value(ev::UsageEventData {
                usage: ev::UsageData {
                    prompt_tokens: usage.prompt_tokens,
                    completion_tokens: usage.completion_tokens,
                    total_tokens: usage.total_tokens,
                    cache_read_tokens: usage.cache_read_tokens,
                    cache_write_tokens: usage.cache_write_tokens,
                    credit_cost: usage.credit_cost,
                    reasoning_tokens: usage.reasoning_tokens,
                    provider_metadata: usage
                        .provider_metadata_json
                        .as_deref()
                        .and_then(inflate_optional_json),
                },
                stop_reason: data.stop_reason.clone(),
            })
            .ok()
        }
        K::Error(data) => serde_json::to_value(ev::ErrorEventData {
            error: data.error.clone(),
        })
        .ok(),
    }
}

/// Re-inflate a serialized-JSON carrier that may be empty (absent on the
/// wire) into the original JSON value.
fn inflate_optional_json(raw: &str) -> Option<Value> {
    if raw.is_empty() {
        return None;
    }
    Some(serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;
    use crate::proto::response_payload::Kind;

    fn resp_with_payload(kind: Kind) -> proto::RpcResponse {
        proto::RpcResponse {
            payload: Some(proto::ResponsePayload { kind: Some(kind) }),
            ..Default::default()
        }
    }

    fn resp_with_data(data: &str) -> proto::RpcResponse {
        proto::RpcResponse {
            data: data.to_string(),
            ..Default::default()
        }
    }

    fn typed_text_chunk(text: &str) -> Option<proto::EventPayload> {
        Some(proto::EventPayload {
            kind: Some(proto::event_payload::Kind::TextChunk(proto::TextChunk {
                text: text.to_string(),
            })),
        })
    }

    /// A fragmented page must survive the whole typed path: JSON → typed
    /// `payload` (encode) → typed decode, plus the legacy JSON view every
    /// unported consumer still reads. A dropped fragment silently truncates an
    /// oversized entry, so each of its six fields is pinned individually.
    #[test]
    fn a_fragmented_session_entries_page_round_trips_through_the_typed_wire_form() {
        let page = json!({
            "entries": [{"id": "large", "kind": "message", "role": "user", "createdAtMs": 1, "blocks": []}],
            "hasMore": true,
            "nextOffset": 7,
            "fragment": {
                "entryId": "large",
                "ordinal": 0,
                "offset": 3,
                "totalBytes": 40,
                "json": "{\"id\":\"large\"}",
                "sha256": "ab"
            }
        });
        let payload =
            encode::response_payload("get_session_entries", &page).expect("typed payload");
        let resp = resp_with_payload(payload.kind.expect("kind"));

        let decoded = decode_session_entries_page(&resp).expect("typed decode");
        let fragment = decoded.fragment.expect("the fragment must survive");
        assert_eq!(fragment.entry_id, "large");
        assert_eq!(fragment.ordinal, 0);
        assert_eq!(fragment.offset, 3);
        assert_eq!(fragment.total_bytes, 40);
        assert_eq!(fragment.json, "{\"id\":\"large\"}");
        assert_eq!(fragment.sha256, "ab");
        assert!(decoded.has_more);
        assert_eq!(decoded.next_offset, 7);
        assert_eq!(decoded.entries.len(), 1);
        assert_eq!(decoded.entries[0].id, "large");

        let value = response_data(&resp);
        assert_eq!(value["fragment"]["entryId"], json!("large"));
        assert_eq!(value["fragment"]["ordinal"], json!(0));
        assert_eq!(value["fragment"]["offset"], json!(3));
        assert_eq!(value["fragment"]["totalBytes"], json!(40));
        assert_eq!(value["fragment"]["json"], json!("{\"id\":\"large\"}"));
        assert_eq!(value["fragment"]["sha256"], json!("ab"));
        assert_eq!(value["hasMore"], json!(true));
        assert_eq!(value["nextOffset"], json!(7));
    }

    #[test]
    fn response_data_str_serializes_non_null_payloads() {
        let resp = resp_with_data(r#"{"a":1}"#);
        assert_eq!(response_data_str(&resp), r#"{"a":1}"#);
        assert_eq!(response_data_str(&proto::RpcResponse::default()), "");
    }

    #[test]
    fn typed_list_sessions_decodes() {
        let resp = resp_with_payload(Kind::ListSessions(proto::ListSessionsResponse {
            sessions: vec![proto::SessionSummary {
                id: "s1".to_string(),
                session_name: Some("Demo".to_string()),
                ..Default::default()
            }],
        }));
        let value = response_data(&resp);
        assert_eq!(value["sessions"][0]["sessionName"], json!("Demo"));
        assert!(value["sessions"][0].get("session_name").is_none());

        let rows = decode_list_sessions(&resp).unwrap();
        assert_eq!(rows[0].id, "s1");
        assert_eq!(rows[0].session_name.as_deref(), Some("Demo"));
    }

    #[test]
    fn typed_get_state_decodes_subobjects() {
        let state = proto::SessionState {
            session_id: Some("s1".to_string()),
            extensions: vec!["ext-a".to_string()],
            recent_terminal_acks: vec![proto::TerminalAck {
                run_id: "r0".to_string(),
                run_sequence: 3,
                client_request_id: "c0".to_string(),
                state: "cancelled".to_string(),
                reason: "superseded".to_string(),
            }],
            requested_run: Some(proto::RunTerminalInfo {
                run_id: "r9".to_string(),
                status: "failed".to_string(),
                usage: Some(proto::MessageUsage {
                    output_tokens: Some(10),
                    ..Default::default()
                }),
                duration_ms: Some(20),
                error: Some("boom".to_string()),
            }),
            catalogue_fetched_at: Some(42),
            ..Default::default()
        };
        let resp = resp_with_payload(Kind::GetState(state));

        let value = response_data(&resp);
        assert_eq!(value["sessionId"], json!("s1"));
        assert_eq!(value["extensions"], json!(["ext-a"]));
        let ack = &value["recentTerminalAcks"][0];
        assert_eq!(ack["runId"], json!("r0"));
        assert!(ack.get("run_id").is_none());
        assert!(ack.get("run_sequence").is_none());
        assert_eq!(value["requestedRun"]["error"], json!("boom"));
        assert_eq!(value["catalogueFetchedAt"], 42);

        let payload = decode_get_state(&resp).unwrap();
        assert_eq!(payload.catalogue_fetched_at, Some(42));
        assert_eq!(payload.session_id.as_deref(), Some("s1"));
        assert_eq!(payload.extensions, Some(vec!["ext-a".to_string()]));
    }

    /// The JSON fallback path deserializes canonical camelCase JSON.
    #[test]
    fn decode_get_state_fallback_deserializes() {
        let resp = resp_with_data(
            r#"{
                "agentInstanceId": "a1", "model": "m", "imageSupport": false,
                "thinkingLevel": "off", "isStreaming": false, "isCompacting": false,
                "explicitSession": true, "autoCompactionEnabled": true,
                "queryCount": 2, "version": "1", "cwd": "/w",
                "skills": [], "contextFiles": [], "contextWindow": 1000,
                "contextTokens": 10, "contextPercent": 1.0, "usage":{"inputTokens":1,"outputTokens":2,"cacheReadTokens":0,"cacheWriteTokens":0,"costCny":0.0}, "permissionLevel": "all", "createdBy": "tui",
                "sourceMeta": null, "queuedRuns": [], "queuedCount": 0,
                "pendingApprovals": [],
                "sessionName": "Demo",
                "recentTerminalAcks": [{
                    "runId": "r0",
                    "runSequence": 4,
                    "clientRequestId": "c0",
                    "state": "cancelled", "reason": "superseded"
                }]
            }"#,
        );
        let payload = decode_get_state(&resp).unwrap();
        assert_eq!(payload.session_name.as_deref(), Some("Demo"));
        assert_eq!(payload.recent_terminal_acks[0].run_id, "r0");
        assert_eq!(payload.recent_terminal_acks[0].run_sequence, 4);
    }

    #[test]
    fn final_entries_page_retains_pagination_metadata() {
        let response = resp_with_payload(Kind::GetSessionEntries(proto::SessionEntriesResponse {
            fragment: None,
            entries: vec![],
            has_more: false,
            next_offset: 42,
            total: None,
        }));
        assert_eq!(
            response_data(&response),
            json!({"entries": [], "hasMore": false, "nextOffset": 42})
        );
        let raw = json!({"type":"image_url", "image_url":{"data":"retained"}});
        let block = crate::message::MessageBlock::from_model(&raw);
        assert_eq!(block.data, Some(raw.clone()));
        let entry = SessionEntryPayload {
            blocks: vec![block],
            ..Default::default()
        };
        let response = resp_with_payload(Kind::GetSessionEntries(proto::SessionEntriesResponse {
            fragment: None,
            entries: vec![crate::encode::session_entry_to_proto(&entry)],
            ..Default::default()
        }));
        assert_eq!(
            decode_session_entries(&response).unwrap()[0].blocks[0].data,
            Some(raw)
        );
    }

    #[test]
    fn decode_session_entries_typed_and_json_use_the_same_contract() {
        let entry = SessionEntryPayload {
            id: "e1".into(),
            kind: "assistant".into(),
            role: "assistant".into(),
            created_at_ms: 123,
            blocks: vec![crate::message::MessageBlock {
                kind: "tool_result".into(),
                tool_call_id: Some("call-1".into()),
                text: Some("synthetic".into()),
                is_error: Some(true),
                ..Default::default()
            }],
            metadata: Some(json!({"m":2})),
            usage: Some(crate::message::MessageUsage {
                output_tokens: Some(9),
                ..Default::default()
            }),
            run: Some(crate::message::MessageRun {
                duration_ms: Some(11),
                ..Default::default()
            }),
            ..Default::default()
        };
        let expected = serde_json::to_value(&entry).unwrap();
        let resp = resp_with_payload(Kind::GetSessionEntries(proto::SessionEntriesResponse {
            fragment: None,
            entries: vec![crate::encode::session_entry_to_proto(&entry)],
            has_more: true,
            next_offset: 7,
            total: Some(9),
        }));
        let page = decode_session_entries_page(&resp).unwrap();
        assert!(page.has_more);
        assert_eq!(page.next_offset, 7);
        assert_eq!(page.total, Some(9));
        assert_eq!(serde_json::to_value(&page.entries[0]).unwrap(), expected);
        let resp = resp_with_data(&json!({"entries":[expected]}).to_string());
        assert_eq!(
            serde_json::to_value(&decode_session_entries(&resp).unwrap()[0]).unwrap(),
            expected
        );
        assert!(decode_session_entries(&resp_with_data("{}")).is_none());
        assert!(decode_session_entries(&resp_with_data(
            r#"{"entries":[{"id":"old","role":"user","content":"old"}]}"#
        ))
        .is_none());
    }

    #[test]
    fn decode_events_since_typed_fallback_and_empty() {
        let resp = resp_with_payload(Kind::GetEventsSince(proto::EventsSince {
            run_id: "r1".to_string(),
            events: vec![proto::ReplayEvent {
                r#type: "text_chunk".to_string(),
                payload: typed_text_chunk("streamed answer"),
                ..Default::default()
            }],
            truncated: true,
            projection: Some(proto::ProjectionSnapshot {
                run_id: "r1".to_string(),
                cursor: 9,
                events: vec![proto::ReplayEvent {
                    r#type: "thinking_delta".to_string(),
                    payload: Some(proto::EventPayload {
                        kind: Some(proto::event_payload::Kind::ThinkingDelta(
                            proto::ThinkingDelta {
                                text: "streamed thought".to_string(),
                                block_id: String::new(),
                            },
                        )),
                    }),
                    ..Default::default()
                }],
            }),
            has_more: true,
            watermark: Some(12),
        }));
        let payload = decode_events_since(&resp).unwrap();
        assert_eq!(payload.run_id, "r1");
        assert!(payload.truncated);
        assert!(payload.has_more);
        assert_eq!(payload.watermark, Some(12));
        assert_eq!(payload.events.len(), 1);
        assert_eq!(payload.events[0].data, r#"{"text":"streamed answer"}"#);
        assert_eq!(
            payload.projection.unwrap().events[0].data,
            r#"{"text":"streamed thought"}"#,
        );

        let resp = resp_with_data(r#"{"runId":"r2","events":[],"truncated":false}"#);
        assert_eq!(decode_events_since(&resp).unwrap().run_id, "r2");

        // Released JSON agents are decoded row-by-row: malformed optional
        // fields retain the event and receive the same safe defaults Desktop
        // historically applied after parsing the raw envelope.
        let resp = resp_with_data(
            r#"{"events":[
                {"type":"text_chunk","data":"{\"text\":\"legacy\"}","idx":7},
                {"type":null,"data":123,"idx":null}
            ]}"#,
        );
        let legacy = decode_events_since(&resp).unwrap();
        assert_eq!(legacy.events.len(), 2);
        assert_eq!(legacy.events[0].idx, 7);
        assert_eq!(legacy.events[0].data, r#"{"text":"legacy"}"#);
        assert_eq!(legacy.events[1].event_type, "");
        assert_eq!(legacy.events[1].data, "");
        assert_eq!(legacy.events[1].idx, 1);

        // No typed payload and no data → None.
        assert!(decode_events_since(&proto::RpcResponse::default()).is_none());
    }

    /// `response_data` (typed-first) must decode the GetEventsSince kind too —
    /// the getter path above exercises `events_since_from_proto` directly, so
    /// this covers the `typed_response_data` match arm instead.
    #[test]
    fn response_data_decodes_get_events_since() {
        let resp = resp_with_payload(Kind::GetEventsSince(proto::EventsSince {
            run_id: "r1".to_string(),
            events: vec![proto::ReplayEvent {
                r#type: "text_chunk".to_string(),
                data: r#"{"text":"hi"}"#.to_string(),
                ..Default::default()
            }],
            truncated: false,
            projection: None,
            has_more: false,
            watermark: None,
        }));
        let value = response_data(&resp);
        assert_eq!(value["runId"], json!("r1"));
        assert_eq!(value["events"].as_array().unwrap().len(), 1);
    }

    /// The desktop and the mobile relay both parse the recommendation out of
    /// this payload, and neither sends a session: the agent's handler answers
    /// `{"skill": {...}}` for a hit and `{"skill": null}` for every
    /// non-answer (refused, timed out, not signed in) — the client's
    /// `Option<SkillCandidate>` depends on the null being present rather than
    /// the field going missing.
    ///
    /// No test covered this pair until now, so a rename on either side would
    /// have surfaced only as "the card never appears".
    #[test]
    fn suggest_skill_round_trips_between_typed_payload_and_json() {
        let hit = json!({
            "skill": {"name": "future-image", "description": "Generate and edit images"}
        });
        let payload = encode::response_payload("suggest_skill", &hit)
            .expect("a hit encodes to a typed payload");
        let decoded = response_data(&resp_with_payload(payload.kind.unwrap()));
        assert_eq!(decoded["skill"]["name"], json!("future-image"));
        assert_eq!(
            decoded["skill"]["description"],
            json!("Generate and edit images")
        );
    }

    #[test]
    fn suggest_skill_round_trips_an_empty_answer_as_a_null_skill() {
        let none = json!({"skill": null});
        let payload = encode::response_payload("suggest_skill", &none)
            .expect("an empty answer still encodes");
        let decoded = response_data(&resp_with_payload(payload.kind.unwrap()));
        // `null`, not an absent key: the client's `#[serde(default)] Option`
        // tolerates either, but the contract is the null the handler writes.
        assert!(
            decoded.get("skill").is_some(),
            "skill key must be present: {decoded}"
        );
        assert!(
            decoded["skill"].is_null(),
            "skill must decode as null: {decoded}"
        );
    }

    #[test]
    fn inflate_json_value_handles_empty_invalid_and_valid() {
        assert_eq!(inflate_json_value(""), Value::Null);
        assert_eq!(
            inflate_json_value("nope"),
            Value::String("nope".to_string())
        );
        assert_eq!(inflate_json_value(r#"{"a":1}"#), json!({"a": 1}));

        assert_eq!(inflate_optional_json(""), None);
        assert_eq!(
            inflate_optional_json("raw"),
            Some(Value::String("raw".to_string()))
        );
        assert_eq!(inflate_optional_json("1"), Some(json!(1)));
    }

    #[test]
    fn run_terminal_includes_error_only_on_failure() {
        let info = proto::RunTerminalInfo {
            run_id: "r1".to_string(),
            status: "failed".to_string(),
            usage: Some(proto::MessageUsage {
                output_tokens: Some(12),
                ..Default::default()
            }),
            duration_ms: Some(34),
            error: Some("boom".to_string()),
        };
        let content = run_terminal_from_proto(&info);
        assert_eq!(content["error"], json!("boom"));
        assert_eq!(content["usage"]["outputTokens"], json!(12));

        let ok = proto::RunTerminalInfo::default();
        assert!(run_terminal_from_proto(&ok)["error"].is_null());
    }

    #[test]
    fn approval_card_null_save_suggestion_and_extras_merge() {
        let info = proto::ApprovalRequestInfo {
            approval_request_id: "ap1".to_string(),
            title: "Modelled".to_string(),
            requested_action: r#"{"command":"ls"}"#.to_string(),
            save_suggestion: None,
            extras: r#"{"type":"tool_call","title":"FromExtras"}"#.to_string(),
            ..Default::default()
        };
        let card = approval_card_from_proto(&info);
        // Unset save_suggestion reconstructs the wire's explicit null.
        assert_eq!(card["save_suggestion"], Value::Null);
        assert_eq!(card["requested_action"], json!({"command": "ls"}));
        // Modelled keys win over extras; other extras merge in.
        assert_eq!(card["title"], json!("Modelled"));
        assert_eq!(card["type"], json!("tool_call"));
    }

    #[test]
    fn approval_card_tolerates_unparseable_extras() {
        let info = proto::ApprovalRequestInfo {
            approval_request_id: "ap2".to_string(),
            extras: "not json".to_string(),
            ..Default::default()
        };
        let card = approval_card_from_proto(&info);
        assert_eq!(card["approval_request_id"], json!("ap2"));
        assert!(card.get("type").is_none());
    }

    #[test]
    fn decode_prompt_ack_typed_fallback_and_unknown_state() {
        let resp = resp_with_payload(Kind::Prompt(proto::PromptAck {
            run_id: "r1".to_string(),
            run_epoch: 7,
            accepted_state: "queued".to_string(),
            run_sequence: Some(3),
            queue_position: Some(0),
        }));
        let ack = decode_prompt_ack(&resp).unwrap();
        assert_eq!(
            ack.accepted_state,
            crate::payloads_ext::RunAcceptedState::Queued
        );
        assert_eq!(ack.run_sequence, Some(3));

        let resp = resp_with_data(r#"{"run_id":"r2","run_epoch":1,"accepted_state":"existing"}"#);
        let ack = decode_prompt_ack(&resp).unwrap();
        assert_eq!(
            ack.accepted_state,
            crate::payloads_ext::RunAcceptedState::Existing
        );

        // An unrecognized wire state degrades to Running.
        let resp = resp_with_payload(Kind::Prompt(proto::PromptAck {
            accepted_state: "weird".to_string(),
            ..Default::default()
        }));
        assert_eq!(
            decode_prompt_ack(&resp).unwrap().accepted_state,
            crate::payloads_ext::RunAcceptedState::Running
        );
    }

    #[test]
    fn decode_list_models_typed_and_fallback() {
        let resp = resp_with_payload(Kind::ListModels(proto::ListModelsResponse {
            models: vec![proto::ModelEntry {
                id: "m1".to_string(),
                is_default: true,
                ..Default::default()
            }],
            default_model: "m1".to_string(),
            is_scoped: true,
            catalogue_fetched_at: Some(42),
            builtin_providers: std::collections::HashMap::from([(
                "future".to_string(),
                proto::BuiltinProvider {
                    name: "Future".to_string(),
                    model_count: 2,
                    base_url: "https://example".to_string(),
                },
            )]),
        }));
        let payload = decode_list_models(&resp).unwrap();
        assert_eq!(payload.models[0].id, "m1");
        assert!(payload.is_scoped);
        assert_eq!(payload.catalogue_fetched_at, Some(42));
        assert_eq!(payload.builtin_providers.unwrap()["future"].model_count, 2);

        let resp = resp_with_data(
            r#"{
                "models": [{
                    "id": "m2", "label": "M2", "provider": "p",
                    "supportsImages": false, "thinkingLevel": "off",
                    "contextWindow": 8, "isDefault": false, "recommended": false
                }],
                "defaultModel": "m2", "isScoped": false
            }"#,
        );
        let payload = decode_list_models(&resp).unwrap();
        assert_eq!(payload.models[0].id, "m2");
        assert!(payload.builtin_providers.is_none());
    }

    #[test]
    fn event_data_json_typed_only_and_absent() {
        let event = proto::StreamEvent {
            r#type: "text_chunk".to_string(),
            payload: typed_text_chunk("hi"),
            ..Default::default()
        };
        assert_eq!(event_data_json(&event), r#"{"text":"hi"}"#);
        assert_eq!(event_data(&event), json!({"text": "hi"}));

        // Neither data nor payload: Null / empty string.
        let bare = proto::StreamEvent::default();
        assert_eq!(event_data(&bare), Value::Null);
        assert_eq!(event_data_json(&bare), "");
    }

    #[test]
    fn projected_event_data_variants() {
        let with_data = proto::ProjectedRunEvent {
            r#type: "text_chunk".to_string(),
            data: r#"{"text":"a"}"#.to_string(),
            ..Default::default()
        };
        assert_eq!(projected_event_data(&with_data), json!({"text": "a"}));
        assert_eq!(projected_event_data_json(&with_data), r#"{"text":"a"}"#);

        let typed_only = proto::ProjectedRunEvent {
            payload: typed_text_chunk("b"),
            ..Default::default()
        };
        assert_eq!(projected_event_data(&typed_only), json!({"text": "b"}));
        assert_eq!(projected_event_data_json(&typed_only), r#"{"text":"b"}"#);

        let bare = proto::ProjectedRunEvent::default();
        assert_eq!(projected_event_data(&bare), Value::Null);
        assert_eq!(projected_event_data_json(&bare), "");
    }

    #[test]
    fn replay_event_data_variants() {
        let with_data = proto::ReplayEvent {
            r#type: "text_chunk".to_string(),
            data: r#"{"text":"a"}"#.to_string(),
            ..Default::default()
        };
        assert_eq!(replay_event_data(&with_data), json!({"text": "a"}));
        assert_eq!(replay_event_data_json(&with_data), r#"{"text":"a"}"#);

        let typed_only = proto::ReplayEvent {
            payload: typed_text_chunk("b"),
            ..Default::default()
        };
        assert_eq!(replay_event_data(&typed_only), json!({"text": "b"}));
        assert_eq!(replay_event_data_json(&typed_only), r#"{"text":"b"}"#);

        let bare = proto::ReplayEvent::default();
        assert_eq!(replay_event_data(&bare), Value::Null);
        assert_eq!(replay_event_data_json(&bare), "");
    }

    /// The legacy JSON fallback for `list_sessions`. A peer that has not adopted the
    /// typed payload (or a cached page) still sends `{"sessions": [...]}`, and the
    /// rows must decode to the same structure the typed path produces.
    #[test]
    fn json_fallback_decodes_list_sessions_rows() {
        let row = |id: &str, name: Option<&str>| {
            let mut v = json!({
                "id": id,
                "model": "m1",
                "cwd": "/work",
                "updatedAtMs": 1_700_000_000_000i64,
                "queryCount": 3,
                "isStreaming": false,
            });
            if let Some(n) = name {
                v["sessionName"] = json!(n);
            }
            v
        };
        let data = json!({ "sessions": [row("s1", Some("Demo")), row("s2", None)] }).to_string();
        let rows = decode_list_sessions(&resp_with_data(&data)).expect("both rows must decode");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "s1");
        assert_eq!(rows[0].session_name.as_deref(), Some("Demo"));
        assert_eq!(rows[0].query_count, 3);
        assert_eq!(
            rows[0].created_at_ms, 0,
            "a page that predates `createdAtMs` decodes with no creation stamp \
             rather than failing the list"
        );
        assert_eq!(rows[1].id, "s2");
        assert!(
            rows[1].session_name.is_none(),
            "a session without a name stays unnamed"
        );

        // An empty list is a valid page (a session with no runs), not a decode failure.
        let empty = decode_list_sessions(&resp_with_data(r#"{"sessions":[]}"#)).unwrap();
        assert!(empty.is_empty());

        // A response that is not JSON at all: the fallback yields None rather than
        // panicking, and the caller sees "no typed payload and no data".
        assert!(decode_list_sessions(&resp_with_data("not json")).is_none());
        // Right JSON, wrong shape: the `sessions` key is required and must be an array.
        assert!(decode_list_sessions(&resp_with_data(r#"{"rows":[]}"#)).is_none());
        assert!(decode_list_sessions(&resp_with_data(r#"{"sessions":{}}"#)).is_none());
        // A `payload` without a `kind` is not a typed payload, so it falls through too.
        let empty_payload = proto::RpcResponse {
            payload: Some(proto::ResponsePayload { kind: None }),
            data: json!({ "sessions": [row("s3", None)] }).to_string(),
            ..Default::default()
        };
        assert_eq!(
            decode_list_sessions(&empty_payload).unwrap()[0].id,
            "s3",
            "a payload with no kind must fall back to the JSON data"
        );
        // A COMPLETE typed payload wins over the data: the typed form is authoritative,
        // so a stale `data` string cannot override it.
        let typed = proto::RpcResponse {
            payload: Some(proto::ResponsePayload {
                kind: Some(Kind::ListSessions(proto::ListSessionsResponse {
                    sessions: vec![proto::SessionSummary {
                        id: "typed".to_string(),
                        ..Default::default()
                    }],
                })),
            }),
            data: json!({ "sessions": [row("from-data", None)] }).to_string(),
            ..Default::default()
        };
        assert_eq!(decode_list_sessions(&typed).unwrap()[0].id, "typed");
    }

    /// The fallback's all-or-nothing rule: one row that does not deserialize makes the
    /// WHOLE page undecodable (`out.push(serde_json::from_value(row).ok()?)`). That is
    /// the deliberate fail-closed choice - a partial list would hide a session from the
    /// UI while looking complete - so it is pinned rather than left to a later reader's
    /// assumption.
    #[test]
    fn json_fallback_is_all_or_nothing_on_a_bad_row() {
        // A row missing a REQUIRED field (no `id`), and a row with a wrongly-typed
        // field (`queryCount` as a string), each nuking the page.
        let no_id = resp_with_data(
            r#"{"sessions":[{"id":"good","model":"m","cwd":"/w","updatedAtMs":1,
                              "queryCount":0,"isStreaming":false},{"no_id":true}]}"#,
        );
        assert!(
            decode_list_sessions(&no_id).is_none(),
            "one undeserializable row must fail the whole page, not truncate it"
        );
        let wrong_type = resp_with_data(
            r#"{"sessions":[{"id":"good","model":"m","cwd":"/w","updatedAtMs":1,
                              "queryCount":0,"isStreaming":false},
                             {"id":"bad","model":"m","cwd":"/w","updatedAtMs":1,
                              "queryCount":"many","isStreaming":false}]}"#,
        );
        assert!(decode_list_sessions(&wrong_type).is_none());
    }

    /// `projection_from_value` is reached only through `events_since_from_value`'s
    /// optional `projection` field. Its contract: `events` is required, `runId`
    /// defaults to empty and `cursor` to `-1` (the "no cursor yet" sentinel).
    #[test]
    fn events_since_decodes_the_optional_projection() {
        let with_projection = resp_with_data(
            r#"{"runId":"r1","events":[],"truncated":true,"hasMore":true,
                "projection":{"runId":"r1","cursor":7,
                              "events":[{"type":"text_chunk","data":"{\"text\":\"x\"}"}]}}"#,
        );
        let payload = decode_events_since(&with_projection).expect("the page must decode");
        assert_eq!(payload.run_id, "r1");
        assert!(payload.truncated, "truncated must survive the decode");
        assert!(payload.has_more, "hasMore must survive the decode");
        let projection = payload.projection.expect("the projection must decode");
        assert_eq!(projection.run_id, "r1");
        assert_eq!(projection.cursor, 7);
        assert_eq!(projection.events.len(), 1);
        assert_eq!(projection.events[0].event_type, "text_chunk");

        // Defaults: no projection at all is `None` (not an empty projection), and a
        // projection with no cursor/runId takes the documented sentinels.
        let bare = resp_with_data(r#"{"events":[]}"#);
        let payload = decode_events_since(&bare).expect("a page with no projection decodes");
        assert!(payload.projection.is_none());
        assert!(payload.run_id.is_empty());
        assert!(!payload.truncated);
        assert!(!payload.has_more);

        let sparse = resp_with_data(r#"{"events":[],"projection":{"events":[]}}"#);
        let projection = decode_events_since(&sparse)
            .and_then(|p| p.projection)
            .expect("a projection with no cursor is still a projection");
        assert_eq!(projection.cursor, -1, "an absent cursor is the -1 sentinel");
        assert!(projection.run_id.is_empty());
        assert!(projection.events.is_empty());

        // A projection without `events` is not a projection: it is dropped rather than
        // surfaced as an empty one, so the caller can tell "none" from "empty".
        let no_events = resp_with_data(r#"{"events":[],"projection":{"cursor":3}}"#);
        assert!(
            decode_events_since(&no_events)
                .unwrap()
                .projection
                .is_none(),
            "a projection missing its `events` key must be dropped"
        );
        // ...and a non-object projection too.
        let wrong_type = resp_with_data(r#"{"events":[],"projection":"nope"}"#);
        assert!(decode_events_since(&wrong_type)
            .unwrap()
            .projection
            .is_none());
    }
}
