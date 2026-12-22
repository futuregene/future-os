use super::{parse_json_arguments, ProtocolAdapter};
use crate::llm::schema::{
    apply_effort_param, ApiProtocol, ChatReasoningFormat, FinishReason, ModelRequest,
    ModelStreamEvent, ProtocolConfig, ResolvedModelTarget,
};
use crate::llm::sse::SseFrame;
use crate::types::{ContentBlock, ProviderMetadata, Usage};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::any::Any;
use std::collections::BTreeMap;

pub struct OpenAiChatAdapter;

#[derive(Debug, Default)]
struct ChatToolState {
    id: String,
    name: String,
    arguments: String,
    started: bool,
}

#[derive(Debug, Default)]
struct ChatStreamState {
    text_open: bool,
    reasoning_open: bool,
    tools: BTreeMap<usize, ChatToolState>,
    finished: bool,
    stream_complete: bool,
}

impl ProtocolAdapter for OpenAiChatAdapter {
    fn protocol(&self) -> ApiProtocol {
        ApiProtocol::OpenAiChatCompletions
    }

    fn endpoint_path(&self) -> &'static str {
        "/chat/completions"
    }

    fn build_body(&self, target: &ResolvedModelTarget, request: &ModelRequest) -> Result<Value> {
        let ProtocolConfig::OpenAiChat(config) = &target.protocol else {
            bail!("OpenAI Chat adapter received a non-chat target")
        };
        let mut body = json!({
            "model": request.model,
            "messages": lower_messages(request, config.replay_assistant_reasoning),
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if !request.tools.is_empty() {
            body["tools"] = Value::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": tool.function.name,
                                "description": tool.function.description,
                                "parameters": tool.function.parameters,
                            }
                        })
                    })
                    .collect(),
            );
            if config.tool_stream {
                body["tool_stream"] = Value::Bool(true);
            }
        }
        if let Some(name) = crate::llm::schema::required_tool(target, request)? {
            body["tool_choice"] = json!({"type":"function", "function":{"name":name}});
        }
        if let Some(temperature) = target.generation.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(max_tokens) = target.generation.max_output_tokens {
            body[config.max_tokens_field.key()] = json!(max_tokens);
        }
        apply_reasoning(&mut body, target, config);
        Ok(body)
    }

    fn new_stream_state(&self) -> Box<dyn Any + Send> {
        Box::<ChatStreamState>::default()
    }

    fn decode_frame(
        &self,
        frame: &SseFrame,
        state: &mut (dyn Any + Send),
    ) -> Result<Vec<ModelStreamEvent>> {
        let state = state
            .downcast_mut::<ChatStreamState>()
            .ok_or_else(|| anyhow!("invalid OpenAI Chat stream state"))?;
        if frame.data.trim() == "[DONE]" {
            state.stream_complete = true;
            return finish(state, FinishReason::Incomplete, None);
        }
        if frame.data.trim().is_empty() {
            return Ok(Vec::new());
        }
        let chunk: Value = serde_json::from_str(&frame.data)?;
        if let Some(error) = chunk.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("OpenAI-compatible stream error");
            state.finished = true;
            state.stream_complete = true;
            return Ok(vec![ModelStreamEvent::Error {
                message: message.to_string(),
            }]);
        }

        let mut events = Vec::new();
        let usage = chunk
            .get("usage")
            .filter(|value| !value.is_null())
            .map(chat_usage);
        let choice = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first());
        let delta = choice
            .and_then(|choice| choice.get("delta"))
            .cloned()
            .unwrap_or(Value::Null);

        // The reasoning field has no single spelling. `reasoning_content` is
        // DeepSeek's, `reasoning` is what vLLM and OpenRouter send (vLLM 0.33
        // marks `reasoning_content` deprecated in favour of it), and some
        // gateways use `thinking`. Reading only the first spelling silently
        // dropped every thought on a `reasoning` stream, which is how a
        // reasoning-only answer arrived as "no content at all".
        // Some compatible providers put the final reasoning tail and the first
        // answer token in one delta. Reasoning semantically precedes content,
        // regardless of JSON field order, so emit it first and avoid rendering
        // a thought block in the middle of the answer.
        if let Some(text) = ["reasoning", "reasoning_content", "thinking"]
            .iter()
            .find_map(|field| {
                delta
                    .get(*field)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            })
        {
            if !state.reasoning_open {
                state.reasoning_open = true;
                events.push(ModelStreamEvent::ReasoningStart {
                    id: "reasoning".into(),
                });
            }
            events.push(ModelStreamEvent::ReasoningDelta {
                id: "reasoning".into(),
                text: text.to_string(),
            });
        }
        if let Some(text) = delta
            .get("content")
            .or_else(|| delta.get("text"))
            .filter(|value| value.is_string() && value.as_str() != Some(""))
            .or_else(|| delta.get("refusal"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            if !state.text_open {
                state.text_open = true;
                events.push(ModelStreamEvent::TextStart { id: "text".into() });
            }
            events.push(ModelStreamEvent::TextDelta {
                id: "text".into(),
                text: text.to_string(),
            });
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let id = call.get("id").and_then(Value::as_str).unwrap_or("");
                let function = call.get("function").unwrap_or(&Value::Null);
                let name = function.get("name").and_then(Value::as_str).unwrap_or("");
                let incoming = function
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let tool = state.tools.entry(index).or_default();
                if !id.is_empty() {
                    tool.id = id.to_string();
                }
                if !name.is_empty() {
                    tool.name = name.to_string();
                }
                if !tool.started && !tool.id.is_empty() && !tool.name.is_empty() {
                    tool.started = true;
                    events.push(ModelStreamEvent::ToolInputStart {
                        index,
                        id: tool.id.clone(),
                        name: tool.name.clone(),
                        arguments: None,
                        provider_metadata: ProviderMetadata::new(),
                    });
                }
                if !incoming.is_empty() {
                    let (delta, snapshot) = normalize_tool_delta(&tool.arguments, incoming);
                    if snapshot {
                        tool.arguments = incoming.to_string();
                    } else {
                        tool.arguments.push_str(&delta);
                    }
                    if !delta.is_empty() || snapshot {
                        events.push(ModelStreamEvent::ToolInputDelta {
                            index,
                            id: tool.id.clone(),
                            delta,
                            snapshot,
                        });
                    }
                }
            }
        }

        let finish_reason = choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty());
        if let Some(reason) = finish_reason {
            events.extend(finish(state, map_finish_reason(reason), usage)?);
        } else if let Some(usage) = usage {
            events.push(ModelStreamEvent::Usage(usage));
        }
        Ok(events)
    }

    fn is_stream_complete(&self, state: &(dyn Any + Send)) -> bool {
        state
            .downcast_ref::<ChatStreamState>()
            .is_some_and(|state| state.stream_complete)
    }

    fn finish_stream(&self, state: &mut (dyn Any + Send)) -> Result<Vec<ModelStreamEvent>> {
        let state = state
            .downcast_mut::<ChatStreamState>()
            .ok_or_else(|| anyhow!("invalid OpenAI Chat stream state"))?;
        if state.finished {
            Ok(Vec::new())
        } else {
            finish(state, FinishReason::Incomplete, None)
        }
    }
}

fn chat_audio_part(media: &crate::types::MediaUrlData) -> Option<Value> {
    if let Some(url) = media.url.as_deref() {
        if let Some((mime, data)) = crate::utils::split_base64_data_url(url) {
            let format = match mime.as_str() {
                "audio/mpeg" | "audio/mp3" => "mp3",
                "audio/wav" | "audio/x-wav" => "wav",
                "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
                "audio/webm" => "webm",
                "audio/ogg" | "audio/opus" => "ogg",
                "audio/pcm" | "audio/l16" => "pcm",
                other => other.rsplit('/').next().unwrap_or("mp3"),
            };
            return Some(json!({
                "type": "input_audio",
                "input_audio": {"data": data, "format": format},
            }));
        }
        // A remote URL cannot travel in Chat Completions' base64 `input_audio`
        // object; keep the canonical URL block for bridges that understand it.
        return Some(json!({"type": "audio_url", "audio_url": {"url": url}}));
    }
    media
        .file_id
        .as_ref()
        .map(|id| json!({"type": "audio_url", "audio_url": {"file_id": id}}))
}

fn chat_video_part(media: &crate::types::MediaUrlData) -> Option<Value> {
    if let Some(file_id) = media.file_id.as_deref() {
        return Some(json!({
            "type": "input_video_reference",
            "execution": "server",
            "file_id": file_id,
        }));
    }
    media
        .url
        .as_deref()
        .map(|url| json!({"type": "video_url", "video_url": {"url": url}}))
}

fn lower_messages(request: &ModelRequest, replay_reasoning: bool) -> Vec<Value> {
    let mut messages = Vec::new();
    if !request.system_prompt.is_empty() {
        messages.push(json!({"role": "system", "content": request.system_prompt}));
    }
    for message in &request.messages {
        let blocks = super::reviewed_content(message);
        let mut tool_results = Vec::new();
        let mut content = Vec::new();
        let mut reasoning = String::new();
        let mut tool_calls = Vec::new();
        for block in blocks {
            match block {
                ContentBlock::ToolResult {
                    tool_call_id,
                    content: result,
                    ..
                } => tool_results.push(json!({
                    "role": "tool",
                    "tool_call_id": tool_call_id,
                    "content": result,
                })),
                ContentBlock::Text { text } if !text.is_empty() => {
                    content.push(json!({"type": "text", "text": text}))
                }
                ContentBlock::Text { .. } => {}
                ContentBlock::Image { image_url } => {
                    if let Some(url) = image_url.url {
                        content.push(json!({"type": "image_url", "image_url": {"url": url}}));
                    }
                }
                ContentBlock::Audio { audio_url } => {
                    if let Some(part) = chat_audio_part(&audio_url) {
                        content.push(part);
                    }
                }
                ContentBlock::Video { video_url } => {
                    if let Some(part) = chat_video_part(&video_url) {
                        content.push(part);
                    }
                }
                ContentBlock::Reasoning { text, .. } => reasoning.push_str(&text),
                ContentBlock::ToolCall { id, name, args, .. } => tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments_string(&args)},
                })),
            }
        }
        if !tool_results.is_empty() {
            messages.extend(tool_results);
            continue;
        }
        let mut wire = Map::new();
        wire.insert("role".into(), json!(message.role));
        // Replaying `reasoning_content` must never resurrect a turn that has
        // no content and no tool_calls: a crash can leave a reasoning-only
        // assistant entry in the journal, and that shape is refused with
        // "content or tool_calls must be set". Drop it like before.
        let has_payload = !content.is_empty() || !tool_calls.is_empty();
        if !content.is_empty() {
            wire.insert("content".into(), Value::Array(content));
        }
        if replay_reasoning && has_payload {
            // The field must be present on every assistant turn, not only the
            // ones that kept a trace: DeepSeek's thinking mode refuses a
            // follow-up with tools unless every earlier assistant turn is
            // passed back with its `reasoning_content` (HTTP 400, "The
            // `reasoning_content` in the thinking mode must be passed back to
            // the API"). A turn this client recorded without a trace — older
            // history, or a turn generated while thinking was off — still
            // travels as `""` rather than vanishing from the request.
            wire.insert("reasoning_content".into(), Value::String(reasoning));
        }
        if !tool_calls.is_empty() {
            wire.insert("tool_calls".into(), Value::Array(tool_calls));
        }
        if wire.len() > 1 {
            messages.push(Value::Object(wire));
        }
    }
    messages
}

fn apply_reasoning(
    body: &mut Value,
    target: &ResolvedModelTarget,
    config: &crate::llm::schema::OpenAiChatConfig,
) {
    let level = target.generation.thinking_level.trim();
    // `default` means "send nothing at all": the provider's own default applies.
    if level.is_empty() || level == crate::llm::schema::DEFAULT_THINKING_LEVEL {
        return;
    }
    let enabled = level != "off";
    // Any other level is the wire value itself (or nothing for `off`), unless
    // the model declared `compat.reasoningEffort`: then the level is mapped onto
    // the values that access path accepts (see ReasoningEffortVocabulary).
    let vocabulary = config.reasoning_effort.as_ref();
    match config.reasoning {
        ChatReasoningFormat::None | ChatReasoningFormat::ReasoningEffort => {
            if enabled {
                apply_effort_param(body, level, vocabulary);
            }
        }
        ChatReasoningFormat::Qwen { chat_template } => {
            if chat_template {
                body["chat_template_kwargs"] = json!({
                    "enable_thinking": enabled,
                    "preserve_thinking": true,
                });
            } else {
                body["enable_thinking"] = json!(enabled);
            }
            if enabled {
                apply_effort_param(body, level, vocabulary);
            }
        }
        ChatReasoningFormat::DeepSeek => {
            body["thinking"] = json!({"type": if enabled { "enabled" } else { "disabled" }});
            if enabled {
                apply_effort_param(body, level, vocabulary);
            }
        }
        ChatReasoningFormat::Zai => {
            body["enable_thinking"] = json!(enabled);
            if enabled {
                apply_effort_param(body, level, vocabulary);
            }
        }
        ChatReasoningFormat::ReasoningSplit => {
            body["thinking"] = json!(if enabled { "enabled" } else { "disabled" });
            if enabled {
                body["reasoning_split"] = Value::Bool(true);
            }
        }
    }
    if !enabled {
        if let Some(value) = &config.disabled_reasoning_effort {
            crate::llm::schema::apply_disabled_effort(body, value, vocabulary);
        }
    }
}

fn arguments_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn normalize_tool_delta(current: &str, incoming: &str) -> (String, bool) {
    if incoming.starts_with('{') {
        if current.is_empty() || current == "{}" {
            return (incoming.to_string(), true);
        }
        if let Some(suffix) = incoming.strip_prefix(current) {
            return (suffix.to_string(), false);
        }
        // A standard incremental fragment can itself start with `{` when the
        // tool argument contains JSON text (for example write.content).  It is
        // not a cumulative snapshot unless it extends the already accumulated
        // prefix; replacing here would discard earlier fields such as `path`.
        return (incoming.to_string(), false);
    }
    (incoming.to_string(), false)
}

fn chat_usage(value: &Value) -> Usage {
    // Token counts may arrive as JSON integers, floats, or numeric strings
    // depending on the upstream gateway (the Future platform has been
    // observed returning non-integer encodings for some models). Parse
    // defensively so a float/string encoding doesn't silently zero out the
    // token accounting — which would report every turn as 0 tokens (the
    // observed symptom for qwen-family models).
    fn parse_tok(x: &Value) -> Option<i64> {
        x.as_i64()
            .or_else(|| x.as_f64().map(|f| f as i64))
            .or_else(|| {
                x.as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .map(|f| f as i64)
            })
    }
    fn tok(v: &Value, key: &str) -> i64 {
        v.get(key).and_then(parse_tok).unwrap_or(0)
    }
    // A cache counter reaches us in one of two spellings. OpenAI nests it in
    // `prompt_tokens_details`; several `api: "chat"` providers report it at the
    // top level of `usage` instead (DeepSeek: `prompt_cache_hit_tokens` /
    // `prompt_cache_miss_tokens`; Anthropic-compatible gateways:
    // `cache_read_input_tokens` / `cache_creation_input_tokens`). Reading only
    // the nested field silently priced a fully cached DeepSeek prompt at the
    // input rate and reported it as 0 % cached, so fall back to the provider's
    // own spelling. The nested field wins when a provider sends both.
    fn cache_counter(value: &Value, nested: &str, top_level: &[&str]) -> Option<i64> {
        value
            .get("prompt_tokens_details")
            .and_then(|details| details.get(nested))
            .and_then(parse_tok)
            .or_else(|| {
                top_level
                    .iter()
                    .find_map(|key| value.get(*key).and_then(parse_tok))
            })
    }
    let prompt_tokens = tok(value, "prompt_tokens");
    // The cached bytes are part of the prompt they were counted against, so no
    // single request can report more of them than it had prompt tokens. A
    // provider that says otherwise is malformed; cap the counters instead of
    // letting the block break that invariant (`Usage::cached_tokens_exceed_prompt`).
    // The cap is a no-op for a well-formed block of either spelling.
    let cache_read_tokens = cache_counter(
        value,
        "cached_tokens",
        &["prompt_cache_hit_tokens", "cache_read_input_tokens"],
    )
    .map(|read| read.clamp(0, prompt_tokens));
    let cache_write_tokens = cache_counter(
        value,
        "cache_write_tokens",
        &["cache_creation_input_tokens"],
    )
    .map(|write| write.clamp(0, prompt_tokens - cache_read_tokens.unwrap_or(0)));
    Usage {
        prompt_tokens,
        completion_tokens: tok(value, "completion_tokens"),
        total_tokens: tok(value, "total_tokens"),
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens: value
            .get("completion_tokens_details")
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(Value::as_i64),
        credit_cost: value
            .get("credit_cost")
            .and_then(|cost| cost.as_f64().or_else(|| cost.as_str()?.parse().ok())),
        provider_metadata: None,
    }
}

fn map_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "length" | "max_tokens" => FinishReason::Length,
        "content_filter" => FinishReason::ContentFilter,
        "refusal" => FinishReason::Refusal,
        // Not one of the OpenAI names: a gateway that runs its own repetition
        // guard stops a looping model and reports the cut like this. Kept apart
        // from `Unknown` so the run loop can distinguish "the provider decided
        // the model was looping" from "we do not know what happened".
        "repetition" => FinishReason::Repetition,
        other => FinishReason::Unknown(other.to_string()),
    }
}

fn finish(
    state: &mut ChatStreamState,
    reason: FinishReason,
    usage: Option<Usage>,
) -> Result<Vec<ModelStreamEvent>> {
    if state.finished {
        return Ok(usage.map(ModelStreamEvent::Usage).into_iter().collect());
    }
    let mut events = Vec::new();
    if state.reasoning_open {
        events.push(ModelStreamEvent::ReasoningEnd {
            id: "reasoning".into(),
            provider_metadata: ProviderMetadata::new(),
        });
        state.reasoning_open = false;
    }
    if state.text_open {
        events.push(ModelStreamEvent::TextEnd { id: "text".into() });
        state.text_open = false;
    }
    for (index, tool) in &state.tools {
        if tool.started {
            events.push(ModelStreamEvent::ToolInputEnd {
                index: *index,
                id: tool.id.clone(),
                name: tool.name.clone(),
                arguments: parse_json_arguments(&Value::String(tool.arguments.clone())),
                provider_metadata: ProviderMetadata::new(),
            });
        }
    }
    events.push(ModelStreamEvent::Finish { reason, usage });
    state.finished = true;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resolved chat target with the given protocol/generation, for tests that
    /// exercise `apply_reasoning` directly.
    fn test_target(
        protocol: crate::llm::schema::ProtocolConfig,
        generation: crate::llm::schema::GenerationConfig,
    ) -> crate::llm::schema::ResolvedModelTarget {
        crate::llm::schema::ResolvedModelTarget {
            model_id: "m".into(),
            route: crate::llm::schema::ProviderRoute {
                provider_id: "p".into(),
                base_url: "https://example.test".into(),
                api_key: "k".into(),
                auth: crate::llm::schema::AuthScheme::Bearer,
                headers: Default::default(),
                skip_tls_verify: false,
            },
            protocol,
            capabilities: Default::default(),
            generation,
        }
    }
    use crate::llm::schema::{
        ChatReasoningFormat, GenerationConfig, OpenAiChatConfig, ProviderRoute,
    };

    fn frame(data: Value) -> SseFrame {
        SseFrame {
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn lower_messages_serializes_audio_and_video_parts() {
        use crate::types::{AgentMessage, ContentBlock, MediaUrlData};
        let request = ModelRequest {
            model: "m".into(),
            system_prompt: String::new(),
            messages: vec![AgentMessage {
                role: "user".into(),
                content: vec![
                    ContentBlock::text("look"),
                    ContentBlock::audio("data:audio/mpeg;base64,UklGRg=="),
                    ContentBlock::Video {
                        video_url: MediaUrlData {
                            url: None,
                            file_id: Some("file-vid".into()),
                        },
                    },
                ],
                ..Default::default()
            }],
            tools: Vec::new(),
        };
        let messages = lower_messages(&request, false);
        let content = &messages[0]["content"];
        assert_eq!(
            content[1],
            json!({"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "mp3"}})
        );
        assert_eq!(
            content[2],
            json!({"type": "input_video_reference", "execution": "server", "file_id": "file-vid"})
        );
    }

    #[test]
    fn tool_snapshots_are_normalized() {
        assert_eq!(
            normalize_tool_delta("", "{\"a\":1}"),
            ("{\"a\":1}".into(), true)
        );
        assert_eq!(
            normalize_tool_delta("{\"a\":", "{\"a\":1}"),
            ("1}".into(), false)
        );
    }

    #[test]
    fn opening_brace_inside_json_string_remains_incremental() {
        let current = r#"{"path":"/tmp/data.json","content":""#;
        let incoming = r#"{\"metadata\":{\"version\":1}"#;

        assert_eq!(
            normalize_tool_delta(current, incoming),
            (incoming.into(), false)
        );
    }

    #[test]
    fn decodes_json_content_fragment_without_losing_path() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let mut events = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [{"delta": {"tool_calls": [{
                        "index": 0,
                        "id": "call_write",
                        "function": {
                            "name": "write",
                            "arguments": r#"{"path":"/tmp/data.json","content":""#,
                        },
                    }]}}],
                })),
                state.as_mut(),
            )
            .unwrap();
        events.extend(
            adapter
                .decode_frame(
                    &frame(json!({
                        "choices": [{"delta": {"tool_calls": [{
                            "index": 0,
                            "function": {
                                "arguments": r#"{\"metadata\":{\"version\":1}}"}"#,
                            },
                        }]}}],
                    })),
                    state.as_mut(),
                )
                .unwrap(),
        );
        events.extend(
            adapter
                .decode_frame(
                    &frame(json!({
                        "choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                    })),
                    state.as_mut(),
                )
                .unwrap(),
        );

        let arguments = events
            .iter()
            .find_map(|event| match event {
                ModelStreamEvent::ToolInputEnd { arguments, .. } => Some(arguments),
                _ => None,
            })
            .expect("tool input should finish");
        assert_eq!(arguments["path"], "/tmp/data.json");
        assert_eq!(arguments["content"], r#"{"metadata":{"version":1}}"#);
    }

    #[test]
    fn image_only_message_omits_the_empty_text_part() {
        let target = chat_target(OpenAiChatConfig::default(), GenerationConfig::default());
        let request = ModelRequest {
            model: "kimi-k3.1-pro".into(),
            system_prompt: String::new(),
            messages: vec![crate::types::AgentMessage::new_user(
                "user",
                json!([
                    {"type": "text", "text": ""},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
                ]),
            )],
            tools: Vec::new(),
        };

        let body = OpenAiChatAdapter.build_body(&target, &request).unwrap();

        assert_eq!(
            body["messages"][0]["content"],
            json!([{
                "type": "image_url",
                "image_url": {"url": "data:image/png;base64,AAAA"}
            }])
        );
    }

    #[test]
    fn builds_chat_body_from_canonical_blocks() {
        let target = ResolvedModelTarget {
            model_id: "m".into(),
            route: ProviderRoute {
                provider_id: "p".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "k".into(),
                auth: crate::llm::schema::AuthScheme::Bearer,
                headers: Default::default(),
                skip_tls_verify: false,
            },
            protocol: ProtocolConfig::OpenAiChat(OpenAiChatConfig::default()),
            capabilities: Default::default(),
            generation: GenerationConfig::default(),
        };
        let request = ModelRequest {
            model: "m".into(),
            system_prompt: "system".into(),
            messages: vec![crate::types::AgentMessage::new_user("user", json!("hello"))],
            tools: Vec::new(),
        };
        let body = OpenAiChatAdapter.build_body(&target, &request).unwrap();
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
    }

    fn chat_target(config: OpenAiChatConfig, generation: GenerationConfig) -> ResolvedModelTarget {
        test_target(ProtocolConfig::OpenAiChat(config), generation)
    }

    fn simple_request(tools: Vec<crate::types::ToolDef>) -> ModelRequest {
        ModelRequest {
            model: "m".into(),
            system_prompt: "system".into(),
            messages: vec![crate::types::AgentMessage::new_user("user", json!("hello"))],
            tools,
        }
    }

    #[test]
    fn a_non_chat_target_is_refused_by_name() {
        let target = test_target(
            ProtocolConfig::OpenAiResponses(Default::default()),
            GenerationConfig::default(),
        );
        let error = OpenAiChatAdapter
            .build_body(&target, &simple_request(Vec::new()))
            .expect_err("the chat adapter only speaks chat-completions");
        assert!(error.to_string().contains("non-chat"), "{error}");
    }

    #[test]
    fn tools_and_generation_knobs_reach_the_chat_body() {
        let config = OpenAiChatConfig {
            tool_stream: true,
            max_tokens_field: crate::llm::schema::ChatMaxTokensField::MaxCompletionTokens,
            reasoning: ChatReasoningFormat::DeepSeek,
            ..Default::default()
        };
        let target = chat_target(
            config,
            GenerationConfig {
                temperature: Some(0.25),
                max_output_tokens: Some(4096),
                thinking_level: "high".into(),
                ..Default::default()
            },
        );
        let request = simple_request(vec![crate::types::ToolDef {
            tool_type: "function".into(),
            function: crate::types::FunctionDef {
                name: "shell".into(),
                description: "run a command".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {"command": {"type": "string"}},
                    "required": ["command"],
                }),
            },
        }]);
        let body = OpenAiChatAdapter.build_body(&target, &request).unwrap();
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "shell");
        assert_eq!(body["tools"][0]["function"]["description"], "run a command");
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["properties"]["command"]["type"],
            "string"
        );
        assert_eq!(body["tools"][0].get("strict"), None);
        assert_eq!(body["tool_stream"], true);
        assert_eq!(body["temperature"], 0.25);
        // The declared field renames the budget parameter; the old key is gone.
        assert_eq!(body["max_completion_tokens"], 4096);
        assert!(body.get("max_tokens").is_none());
        // DeepSeek's thinking format carries the toggle and the level itself.
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["reasoning_effort"], "high");
        let mut constrained = target.clone();
        let tool_name = request.tools[0].function.name.clone();
        constrained.generation.required_tool = Some(tool_name.clone());
        constrained.generation.thinking_level = "off".into();
        constrained.generation.thinking_budget = 0;
        let forced = OpenAiChatAdapter
            .build_body(&constrained, &request)
            .unwrap();
        assert_eq!(forced["tool_choice"]["function"]["name"], tool_name);
        constrained.generation.required_tool = Some("not_in_catalog".into());
        assert!(OpenAiChatAdapter
            .build_body(&constrained, &request)
            .is_err());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn a_request_without_tools_or_knobs_sends_neither() {
        let target = chat_target(OpenAiChatConfig::default(), GenerationConfig::default());
        let body = OpenAiChatAdapter
            .build_body(&target, &simple_request(Vec::new()))
            .unwrap();
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_stream").is_none());
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_tokens").is_none());
        // A default thinking level sends nothing at all.
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn token_counts_accept_the_gateway_encodings() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [{"delta": {"content": "hi"}}],
                    "usage": {
                        "prompt_tokens": "12.0",
                        "completion_tokens": 3.75,
                        "total_tokens": "not a number",
                        "credit_cost": "0.5",
                        "prompt_tokens_details": {"cached_tokens": 4}
                    }
                })),
                state.as_mut(),
            )
            .unwrap();
        let usage = events
            .iter()
            .find_map(|event| match event {
                ModelStreamEvent::Usage(usage) => Some(usage.clone()),
                _ => None,
            })
            .expect("the usage block is reported");
        assert_eq!(usage.prompt_tokens, 12, "a numeric string is its number");
        assert_eq!(usage.completion_tokens, 3, "a float is truncated");
        assert_eq!(
            usage.total_tokens, 0,
            "an unparseable count stays zero instead of failing the frame"
        );
        assert_eq!(usage.cache_read_tokens, Some(4));
        assert_eq!(usage.credit_cost, Some(0.5));
    }

    /// DeepSeek reports its cache split at the top level of `usage`
    /// (`prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`), not inside
    /// `prompt_tokens_details`. Losing it bills the cached part of the prompt at
    /// the input rate and reports the request as 0 % cached.
    #[test]
    fn top_level_provider_cache_counters_reach_the_usage_block() {
        let adapter = OpenAiChatAdapter;
        let decode_usage = |usage: Value| {
            let mut state = adapter.new_stream_state();
            adapter
                .decode_frame(
                    &frame(json!({"choices": [], "usage": usage})),
                    state.as_mut(),
                )
                .unwrap()
                .into_iter()
                .find_map(|event| match event {
                    ModelStreamEvent::Usage(usage) => Some(usage),
                    _ => None,
                })
                .expect("the usage block is reported")
        };

        // DeepSeek's documented schema: 100k prompt, 90k of it served from cache.
        let deepseek = decode_usage(json!({
            "prompt_tokens": 100_000,
            "completion_tokens": 500,
            "total_tokens": 100_500,
            "prompt_cache_hit_tokens": 90_000,
            "prompt_cache_miss_tokens": 10_000,
        }));
        assert_eq!(
            deepseek.cache_read_tokens,
            Some(90_000),
            "the top-level cache hit is the cached part of the prompt"
        );
        assert_eq!(deepseek.cache_hit_rate(), Some(0.9));
        assert!(
            !deepseek.cached_tokens_exceed_prompt(),
            "the cached subset cannot exceed the prompt: {deepseek:?}"
        );

        // Anthropic-compatible gateways spell the same two numbers this way.
        let anthropic = decode_usage(json!({
            "prompt_tokens": 1_000,
            "completion_tokens": 10,
            "total_tokens": 1_010,
            "cache_read_input_tokens": 800,
            "cache_creation_input_tokens": 100,
        }));
        assert_eq!(anthropic.cache_read_tokens, Some(800));
        assert_eq!(anthropic.cache_write_tokens, Some(100));
        assert!(!anthropic.cached_tokens_exceed_prompt());

        // The OpenAI spelling still wins where a provider sends both, and the
        // nested-only shape is unchanged.
        let both = decode_usage(json!({
            "prompt_tokens": 1_000,
            "completion_tokens": 10,
            "total_tokens": 1_010,
            "prompt_tokens_details": {"cached_tokens": 600, "cache_write_tokens": 50},
            "prompt_cache_hit_tokens": 700,
            "prompt_cache_miss_tokens": 300,
        }));
        assert_eq!(both.cache_read_tokens, Some(600));
        assert_eq!(both.cache_write_tokens, Some(50));

        // A block with no cache counters at all carries no cache detail.
        let plain = decode_usage(json!({
            "prompt_tokens": 40,
            "completion_tokens": 2,
            "total_tokens": 42,
        }));
        assert!(!plain.has_cache_detail());
    }

    /// The recovered cache hit must be billed at the cache-read rate, not at the
    /// input rate: a 100k DeepSeek prompt with 90k served from cache costs the
    /// catalog's 10k input + 90k cache-read, an eighth of pricing the whole
    /// prompt as uncached.
    #[test]
    fn a_deepseek_cache_hit_is_billed_at_the_cache_rate() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let usage = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [],
                    "usage": {
                        "prompt_tokens": 100_000,
                        "completion_tokens": 500,
                        "total_tokens": 100_500,
                        "prompt_cache_hit_tokens": 90_000,
                        "prompt_cache_miss_tokens": 10_000,
                    }
                })),
                state.as_mut(),
            )
            .unwrap()
            .into_iter()
            .find_map(|event| match event {
                ModelStreamEvent::Usage(usage) => Some(usage),
                _ => None,
            })
            .expect("the usage block is reported");
        let model = crate::models::builtin_models()
            .into_iter()
            .find(|model| model.id == "deepseek-chat" && model.provider == "deepseek")
            .expect("the catalog ships deepseek/deepseek-chat");
        assert!(
            model.cost.cache_read > 0.0,
            "the catalog prices a deepseek cache read: {:?}",
            model.cost
        );
        let parts = model.cost.parts(
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.cache_read_tokens.unwrap_or(0),
            usage.cache_write_tokens.unwrap_or(0),
        );
        let input_part = 10_000.0 / 1_000_000.0 * model.cost.input;
        let cache_part = 90_000.0 / 1_000_000.0 * model.cost.cache_read;
        assert!(
            (parts[0] - input_part).abs() < 1e-12,
            "only the 10k miss is billed at the input rate: {parts:?}"
        );
        assert!(
            (parts[2] - cache_part).abs() < 1e-12,
            "the 90k hit is billed at the cache rate: {parts:?}"
        );
        let cost: f64 = parts.iter().sum();
        let all_uncached = (100_000.0 / 1_000_000.0 * model.cost.input
            + 500.0 / 1_000_000.0 * model.cost.output)
            / cost;
        assert!(
            all_uncached > 7.0,
            "billing the whole prompt as uncached overstates this request {all_uncached:.1}x"
        );
    }

    /// A provider that reports more cached bytes than prompt tokens is
    /// malformed; the block must not carry a cache read that exceeds its prompt.
    #[test]
    fn top_level_cache_counters_are_capped_by_the_prompt() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let usage = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [],
                    "usage": {
                        "prompt_tokens": 100,
                        "completion_tokens": 5,
                        "total_tokens": 105,
                        "prompt_cache_hit_tokens": 400,
                        "prompt_cache_miss_tokens": 0,
                        "cache_creation_input_tokens": 50,
                    }
                })),
                state.as_mut(),
            )
            .unwrap()
            .into_iter()
            .find_map(|event| match event {
                ModelStreamEvent::Usage(usage) => Some(usage),
                _ => None,
            })
            .expect("the usage block is reported");
        assert!(
            !usage.cached_tokens_exceed_prompt(),
            "capped to the prompt: {usage:?}"
        );
        assert_eq!(usage.cache_read_tokens, Some(100));
        assert_eq!(usage.cache_write_tokens, Some(0));
    }

    fn raw_frame(data: &str) -> SseFrame {
        SseFrame {
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn a_stream_is_complete_only_after_its_terminal_frame() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        assert!(!adapter.is_stream_complete(state.as_ref()));
        // A keep-alive frame carries no event and does not propagate anything.
        assert!(adapter
            .decode_frame(&raw_frame("  "), state.as_mut())
            .unwrap()
            .is_empty());
        adapter
            .decode_frame(
                &frame(json!({
                    "choices": [{"delta": {"content": "a"}, "finish_reason": "stop"}],
                })),
                state.as_mut(),
            )
            .unwrap();
        assert!(
            !adapter.is_stream_complete(state.as_ref()),
            "a finish_reason still waits for the [DONE] marker"
        );
        // The marker repeats a finish that already happened, so it adds nothing.
        assert!(adapter
            .decode_frame(&raw_frame("[DONE]"), state.as_mut())
            .unwrap()
            .is_empty());
        assert!(adapter.is_stream_complete(state.as_ref()));
        // Finishing again reports nothing: the stream is already closed.
        assert!(adapter
            .decode_frame(&raw_frame("[DONE]"), state.as_mut())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_marker_that_arrives_first_still_closes_the_stream() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(&raw_frame("[DONE]"), state.as_mut())
            .unwrap();
        match events.as_slice() {
            [ModelStreamEvent::Finish { reason, usage }] => {
                assert_eq!(*reason, FinishReason::Incomplete);
                assert!(usage.is_none());
            }
            other => panic!("expected one incomplete finish, got {other:?}"),
        }
        assert!(adapter.is_stream_complete(state.as_ref()));
    }

    #[test]
    fn an_error_chunk_ends_the_stream_with_its_message() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({"error": {"message": "quota exhausted"}})),
                state.as_mut(),
            )
            .unwrap();
        assert_eq!(events.len(), 1);
        match &events[0] {
            ModelStreamEvent::Error { message } => assert_eq!(message, "quota exhausted"),
            other => panic!("expected an error event, got {other:?}"),
        }
        assert!(adapter.is_stream_complete(state.as_ref()));
        // An error frame without a message keeps a readable default.
        let mut other_state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({"error": {"code": "boom"}})),
                other_state.as_mut(),
            )
            .unwrap();
        match &events[0] {
            ModelStreamEvent::Error { message } => {
                assert_eq!(message, "OpenAI-compatible stream error")
            }
            other => panic!("expected an error event, got {other:?}"),
        }
    }

    #[test]
    fn a_stream_state_of_the_wrong_type_is_a_reported_error() {
        let adapter = OpenAiChatAdapter;
        let mut not_chat = 7u8;
        assert!(!adapter.is_stream_complete(&not_chat));
        let error = adapter.finish_stream(&mut not_chat).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid OpenAI Chat stream state"),
            "{error}"
        );
    }

    #[test]
    fn decodes_incremental_parallel_tool_calls() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let mut events = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [{"delta": {"tool_calls": [
                        {"index": 0, "id": "call_0", "function": {"name": "first", "arguments": "{\"a\":"}},
                        {"index": 1, "id": "call_1", "function": {"name": "second", "arguments": "{\"b\":"}}
                    ]}}]
                })),
                state.as_mut(),
            )
            .unwrap();
        events.extend(
            adapter
                .decode_frame(
                    &frame(json!({
                        "choices": [{"delta": {"tool_calls": [
                            {"index": 0, "function": {"arguments": "1}"}},
                            {"index": 1, "function": {"arguments": "2}"}}
                        ]}}]
                    })),
                    state.as_mut(),
                )
                .unwrap(),
        );
        events.extend(
            adapter
                .decode_frame(
                    &frame(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    state.as_mut(),
                )
                .unwrap(),
        );

        let starts = events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::ToolInputStart { .. }))
            .count();
        assert_eq!(starts, 2);
        assert!(events.iter().any(|event| matches!(
            event,
            ModelStreamEvent::ToolInputDelta { snapshot: true, .. }
        )));
        let ends: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ModelStreamEvent::ToolInputEnd {
                    index,
                    id,
                    name,
                    arguments,
                    ..
                } => Some((*index, id.as_str(), name.as_str(), arguments.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(ends[0], (0, "call_0", "first", json!({"a": 1})));
        assert_eq!(ends[1], (1, "call_1", "second", json!({"b": 2})));
        assert!(matches!(
            events.last(),
            Some(ModelStreamEvent::Finish {
                reason: FinishReason::ToolCalls,
                ..
            })
        ));
    }

    #[test]
    fn done_without_finish_reason_is_incomplete() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &SseFrame {
                    event: None,
                    data: "[DONE]".into(),
                },
                state.as_mut(),
            )
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [ModelStreamEvent::Finish {
                reason: FinishReason::Incomplete,
                ..
            }]
        ));
    }

    #[test]
    fn refusal_text_with_null_content_is_preserved_as_normal_output() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter.decode_frame(&frame(json!({
            "choices": [{"delta": {"content": null, "refusal": "Synthetic refusal"}, "finish_reason": "stop"}]
        })), state.as_mut()).unwrap();
        assert!(events.iter().any(|event| matches!(event, ModelStreamEvent::TextDelta {text, ..} if text == "Synthetic refusal")));
        assert!(events.iter().any(|event| matches!(
            event,
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                ..
            }
        )));
    }

    #[test]
    fn decodes_reasoning_and_stream_error_frames() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let mut events = adapter
            .decode_frame(
                &frame(json!({"choices": [{"delta": {"reasoning_content": "think"}}]})),
                state.as_mut(),
            )
            .unwrap();
        events.extend(adapter.finish_stream(state.as_mut()).unwrap());
        assert!(matches!(
            events.first(),
            Some(ModelStreamEvent::ReasoningStart { .. })
        ));
        assert!(
            matches!(events.get(1), Some(ModelStreamEvent::ReasoningDelta { text, .. }) if text == "think")
        );
        assert!(matches!(
            events.get(2),
            Some(ModelStreamEvent::ReasoningEnd { .. })
        ));

        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({"error": {"message": "provider boom"}})),
                state.as_mut(),
            )
            .unwrap();
        assert!(
            matches!(events.as_slice(), [ModelStreamEvent::Error { message }] if message == "provider boom")
        );
    }

    #[test]
    fn decodes_every_spelling_of_the_reasoning_field() {
        let adapter = OpenAiChatAdapter;
        // `reasoning` is the vLLM/OpenRouter spelling; a stream that only used
        // it used to decode as "no reasoning at all".
        for field in ["reasoning", "reasoning_content", "thinking"] {
            let mut state = adapter.new_stream_state();
            let events = adapter
                .decode_frame(
                    &frame(json!({"choices": [{"delta": {field: "deliberation"}}]})),
                    state.as_mut(),
                )
                .unwrap();
            assert!(
                matches!(events.as_slice(), [
                    ModelStreamEvent::ReasoningStart { .. },
                    ModelStreamEvent::ReasoningDelta { text, .. },
                ] if text == "deliberation"),
                "field {field} must decode as reasoning, got {events:?}"
            );
        }

        // A provider that sends two spellings in one delta is still one
        // thought: the first non-empty one wins, and nothing is emitted twice.
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({"choices": [{"delta": {
                    "reasoning": "preferred",
                    "reasoning_content": "duplicate"
                }}]})),
                state.as_mut(),
            )
            .unwrap();
        assert!(matches!(events.as_slice(), [
                ModelStreamEvent::ReasoningStart { .. },
                ModelStreamEvent::ReasoningDelta { text, .. },
            ] if text == "preferred"));

        // An empty `reasoning` must not mask the fallback spelling.
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({"choices": [{"delta": {
                    "reasoning": "",
                    "reasoning_content": "fallback"
                }}]})),
                state.as_mut(),
            )
            .unwrap();
        assert!(matches!(events.as_slice(), [
                ModelStreamEvent::ReasoningStart { .. },
                ModelStreamEvent::ReasoningDelta { text, .. },
            ] if text == "fallback"));
    }

    #[test]
    fn emits_reasoning_before_text_when_they_share_a_frame() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let events = adapter
            .decode_frame(
                &frame(json!({
                    "choices": [{"delta": {
                        "content": "不",
                        "reasoning_content": "final thought"
                    }}]
                })),
                state.as_mut(),
            )
            .unwrap();

        assert!(matches!(events.as_slice(), [
            ModelStreamEvent::ReasoningStart { .. },
            ModelStreamEvent::ReasoningDelta { text, .. },
            ModelStreamEvent::TextStart { .. },
            ModelStreamEvent::TextDelta { .. },
        ] if text == "final thought"));
    }

    #[test]
    fn apply_reasoning_uses_each_protocol_shape() {
        let target = ResolvedModelTarget {
            model_id: "m".into(),
            route: ProviderRoute {
                provider_id: "p".into(),
                base_url: "https://example.test".into(),
                api_key: "k".into(),
                auth: crate::llm::schema::AuthScheme::Bearer,
                headers: Default::default(),
                skip_tls_verify: false,
            },
            protocol: ProtocolConfig::OpenAiChat(OpenAiChatConfig::default()),
            capabilities: Default::default(),
            generation: GenerationConfig {
                thinking_level: "high".into(),
                ..Default::default()
            },
        };
        for (format, expected) in [
            (
                ChatReasoningFormat::Qwen {
                    chat_template: false,
                },
                json!({"enable_thinking": true, "reasoning_effort": "high"}),
            ),
            (
                ChatReasoningFormat::Qwen {
                    chat_template: true,
                },
                json!({"chat_template_kwargs": {"enable_thinking": true, "preserve_thinking": true}, "reasoning_effort": "high"}),
            ),
            (
                ChatReasoningFormat::DeepSeek,
                json!({"thinking": {"type": "enabled"}, "reasoning_effort": "high"}),
            ),
            (
                ChatReasoningFormat::Zai,
                json!({"enable_thinking": true, "reasoning_effort": "high"}),
            ),
            (
                ChatReasoningFormat::ReasoningSplit,
                json!({"thinking": "enabled", "reasoning_split": true}),
            ),
        ] {
            let config = OpenAiChatConfig {
                reasoning: format,
                ..Default::default()
            };
            let mut body = json!({});
            apply_reasoning(&mut body, &target, &config);
            assert_eq!(body, expected);
        }
    }

    #[test]
    fn default_sends_no_thinking_parameter() {
        let mut target = test_target(
            ProtocolConfig::OpenAiChat(OpenAiChatConfig::default()),
            GenerationConfig {
                thinking_level: crate::llm::schema::DEFAULT_THINKING_LEVEL.into(),
                ..Default::default()
            },
        );
        target.capabilities.reasoning.supported = true;
        for format in [
            ChatReasoningFormat::None,
            ChatReasoningFormat::ReasoningEffort,
            ChatReasoningFormat::Qwen {
                chat_template: false,
            },
            ChatReasoningFormat::Qwen {
                chat_template: true,
            },
            ChatReasoningFormat::DeepSeek,
            ChatReasoningFormat::Zai,
            ChatReasoningFormat::ReasoningSplit,
        ] {
            let config = OpenAiChatConfig {
                reasoning: format,
                ..Default::default()
            };
            let mut body = json!({});
            apply_reasoning(&mut body, &target, &config);
            assert_eq!(body, json!({}), "default must send nothing");
        }
    }

    /// The registry shape the Future platform serves for `deepseek-flash`:
    /// compat carries `thinkingFormat` and nothing else. Its thinking mode
    /// requires the assistant turn's `reasoning_content` to come back on the
    /// wire, so the body built from that model must carry it.
    fn deepseek_flash_target() -> ResolvedModelTarget {
        let mut model = crate::models::Model {
            id: "deepseek-flash".into(),
            provider: "future".into(),
            api: "openai-completions".into(),
            base_url: "https://future-os.cn/api/v1".into(),
            reasoning: true,
            ..Default::default()
        };
        model
            .compat
            .insert("thinkingFormat".into(), json!("deepseek"));
        ResolvedModelTarget::from_model(&model, "key".into(), None, None).unwrap()
    }

    #[test]
    fn deepseek_chat_body_replays_assistant_reasoning() {
        let target = deepseek_flash_target();
        let request = ModelRequest {
            model: "deepseek-flash".into(),
            system_prompt: String::new(),
            messages: vec![
                crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        ContentBlock::reasoning("the thought", ProviderMetadata::new()),
                        ContentBlock::tool_call(
                            "call_1",
                            "shell",
                            json!({"command": "ls"}),
                            ProviderMetadata::new(),
                        ),
                    ],
                    ..Default::default()
                },
                crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![ContentBlock::tool_result("call_1", "out", false)],
                    ..Default::default()
                },
            ],
            tools: Vec::new(),
        };
        let body = OpenAiChatAdapter.build_body(&target, &request).unwrap();
        assert_eq!(
            body["messages"][0]["reasoning_content"], "the thought",
            "a deepseek thinking turn must echo the assistant's reasoning_content"
        );
        assert_eq!(body["messages"][0]["tool_calls"][0]["id"], "call_1");
    }

    /// A crash can leave a reasoning-only assistant entry in the journal. The
    /// replay must not turn that into `{role, reasoning_content}`, which the
    /// same API refuses with "content or tool_calls must be set".
    #[test]
    fn deepseek_replay_never_sends_a_reasoning_only_message() {
        let target = deepseek_flash_target();
        let request = ModelRequest {
            model: "deepseek-flash".into(),
            system_prompt: String::new(),
            messages: vec![
                crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![ContentBlock::reasoning("orphan", ProviderMetadata::new())],
                    ..Default::default()
                },
                crate::types::AgentMessage::new_user("user", json!("hello")),
            ],
            tools: Vec::new(),
        };
        let body = OpenAiChatAdapter.build_body(&target, &request).unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "the reasoning-only turn is dropped");
        assert_eq!(messages[0]["role"], "user");
    }

    #[test]
    fn apply_reasoning_none_and_effort_arms() {
        let mut target = test_target(
            ProtocolConfig::OpenAiChat(OpenAiChatConfig::default()),
            GenerationConfig {
                thinking_level: "high".into(),
                ..Default::default()
            },
        );
        target.capabilities.reasoning.supported = true;

        let config = OpenAiChatConfig {
            reasoning: ChatReasoningFormat::None,
            ..Default::default()
        };
        let mut body = json!({});
        apply_reasoning(&mut body, &target, &config);
        assert_eq!(body, json!({"reasoning_effort": "high"}));

        let config = OpenAiChatConfig {
            reasoning: ChatReasoningFormat::ReasoningEffort,
            ..Default::default()
        };
        let mut body = json!({});
        apply_reasoning(&mut body, &target, &config);
        assert_eq!(body, json!({"reasoning_effort": "high"}));
    }

    #[test]
    fn arguments_string_serializes_non_string_values() {
        assert_eq!(arguments_string(&json!({"a": 1})), "{\"a\":1}");
        assert_eq!(arguments_string(&json!("literal")), "literal");
    }

    #[test]
    fn map_finish_reason_covers_length_filter_and_unknown() {
        assert_eq!(map_finish_reason("length"), FinishReason::Length);
        assert_eq!(map_finish_reason("max_tokens"), FinishReason::Length);
        assert_eq!(
            map_finish_reason("content_filter"),
            FinishReason::ContentFilter
        );
        assert_eq!(
            map_finish_reason("weird"),
            FinishReason::Unknown("weird".into())
        );
    }

    #[test]
    fn map_finish_reason_keeps_a_gateway_repetition_guard_distinct() {
        assert_eq!(map_finish_reason("repetition"), FinishReason::Repetition);
    }

    #[test]
    fn finish_is_idempotent() {
        let mut state = ChatStreamState::default();
        let events = finish(&mut state, FinishReason::Stop, None).unwrap();
        assert!(!events.is_empty());
        assert!(finish(&mut state, FinishReason::Stop, None)
            .unwrap()
            .is_empty());
        let usage = Usage {
            prompt_tokens: 123,
            ..Default::default()
        };
        let events = finish(&mut state, FinishReason::Stop, Some(usage)).unwrap();
        assert!(
            matches!(events.as_slice(), [ModelStreamEvent::Usage(usage)] if usage.prompt_tokens == 123)
        );
    }

    /// The Future gateway ends one `future/...` streaming request with three
    /// usage-carrying frames. Captured verbatim from
    /// `POST https://future-os.cn/api/v1/chat/completions` (`kimi-k3.1-pro`,
    /// 2026-10-26), trimmed to the usage fields:
    ///
    /// 1. a coarse frame the gateway itself synthesizes (`"id":"synthesized"`)
    ///    with no cache breakdown at all;
    /// 2. the provider's real block, nested inside `choices[0].usage` on the
    ///    finish chunk (this adapter reads `usage` at the top level, so it lands
    ///    as `Finish { usage: None }`);
    /// 3. the same real block at the top level on the trailing `choices: []`
    ///    chunk, where the gateway also adds `credit_cost`.
    ///
    /// Frames 1 and 3 are the two `usage` events a run recorded per request, and
    /// counting both is what reported a 99.9%-cached prompt as a 46% one: the
    /// coarse frame's prompt (607k) is the gateway's estimate and carries no
    /// cache counters, while the real block says 526,759 with 526,336 cached.
    /// The run loop therefore has to fold a call into one record; keeping the
    /// wire shape here makes that contract explicit.
    #[test]
    fn the_future_gateway_reports_one_requests_usage_three_times() {
        let adapter = OpenAiChatAdapter;
        let mut state = adapter.new_stream_state();
        let mut decode = |data: Value| adapter.decode_frame(&frame(data), state.as_mut()).unwrap();

        // 1. synthesized coarse frame: no cache breakdown.
        let synthesized = decode(json!({
            "choices": [],
            "id": "synthesized",
            "model": "",
            "object": "chat.completion.chunk",
            "usage": {
                "completion_tokens": 271,
                "credit_cost": "7.911534",
                "prompt_tokens": 607162,
                "total_tokens": 607433,
            },
        }));

        // 2. the provider's real block, nested in the finish chunk's choice.
        let finished = decode(json!({
            "choices": [{
                "delta": {},
                "finish_reason": "stop",
                "index": 0,
                "usage": {
                    "completion_tokens": 351,
                    "completion_tokens_details": {"reasoning_tokens": 1},
                    "prompt_tokens": 526759,
                    "prompt_tokens_details": {
                        "cache_write_tokens": 256,
                        "cached_tokens": 526336,
                    },
                    "total_tokens": 527110,
                },
            }],
            "id": "chatcmpl-6adeb4de2ce24a4453f2bf5f",
            "model": "kimi-k3.1-pro",
        }));

        // 3. the same block, repeated at the top level of the trailing chunk.
        let trailing = decode(json!({
            "choices": [],
            "id": "chatcmpl-6adeb4de2ce24a4453f2bf5f",
            "model": "kimi-k3.1-pro",
            "object": "chat.completion.chunk",
            "usage": {
                "completion_tokens": 351,
                "credit_cost": "0.7136038",
                "prompt_tokens": 526759,
                "prompt_tokens_details": {
                    "cache_write_tokens": 256,
                    "cached_tokens": 526336,
                },
                "total_tokens": 527110,
            },
        }));

        assert!(
            matches!(synthesized.as_slice(), [ModelStreamEvent::Usage(u)]
                if u.prompt_tokens == 607_162 && !u.has_cache_detail()),
            "the synthesized frame is a coarse usage block: {synthesized:?}"
        );
        assert!(
            matches!(
                finished.as_slice(),
                [ModelStreamEvent::Finish { usage: None, .. }]
            ),
            "the nested choice usage is not read at the top level: {finished:?}"
        );
        assert!(
            matches!(trailing.as_slice(), [ModelStreamEvent::Usage(u)]
                if u.prompt_tokens == 526_759 && u.cache_read_tokens == Some(526_336)),
            "the trailing chunk carries the provider's real block: {trailing:?}"
        );
    }
}
