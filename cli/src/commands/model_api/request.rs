use super::ApiError;
use base64::{engine::general_purpose::STANDARD, Engine};
use future_agent::{
    llm::schema::{ModelRequest, ResolvedModelTarget},
    models::{effective_max_tokens, Model},
    types::convert_from_llm,
    Message, ToolDef,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Deserialize)]
pub(super) struct Chat {
    pub model: String,
    messages: Vec<Message>,
    #[serde(default)]
    pub stream: bool,
    pub stream_options: Option<StreamOptions>,
    n: Option<usize>,
    max_tokens: Option<i32>,
    max_completion_tokens: Option<i32>,
    temperature: Option<f32>,
    reasoning_effort: Option<String>,
    tools: Option<Vec<Value>>,
    tool_choice: Option<Value>,
    response_format: Option<Value>,
    stop: Option<Value>,
}

#[derive(Deserialize)]
pub(super) struct StreamOptions {
    #[serde(default)]
    pub include_usage: bool,
}

impl Chat {
    pub fn prepare(self, model: &Model) -> Result<(ResolvedModelTarget, ModelRequest), ApiError> {
        if self.n.is_some_and(|n| n != 1)
            || self.stop.is_some()
            || self.response_format.is_some_and(|v| v["type"] != "text")
        {
            return Err(ApiError::bad(
                "Only one choice, text output and no custom stop sequences are supported",
            ));
        }
        let limit = match (self.max_tokens, self.max_completion_tokens) {
            (Some(_), Some(_)) => return Err(ApiError::bad("Supply only one token limit")),
            (Some(n), _) | (_, Some(n)) if n > 0 => Some(n.min(effective_max_tokens(model))),
            (None, None) => None,
            _ => return Err(ApiError::bad("The output token limit must be positive")),
        };
        let mut target =
            ResolvedModelTarget::from_model(model, String::new(), self.temperature, limit)
                .map_err(|_| ApiError::UPSTREAM)?;
        let level = self
            .reasoning_effort
            .as_deref()
            .or(model.default_thinking_level.as_deref())
            .unwrap_or("default");
        if !model.allowed_thinking_levels().iter().any(|l| l == level) {
            return Err(ApiError::bad("Unsupported reasoning_effort for this model"));
        }
        target.generation.thinking_level = level.into();
        let mut tools = functions(self.tools.unwrap_or_default())?;
        target.generation.required_tool = match self.tool_choice {
            None => None,
            Some(v) if v == "auto" => None,
            Some(v) if v == "none" => {
                tools.clear();
                None
            }
            Some(v) if v == "required" && tools.len() == 1 => Some(tools[0].function.name.clone()),
            Some(v)
                if v["type"] == "function"
                    && tools
                        .iter()
                        .any(|t| v["function"]["name"] == t.function.name) =>
            {
                v["function"]["name"].as_str().map(str::to_owned)
            }
            _ => return Err(ApiError::bad(
                "Use auto, none or a declared function for tool_choice; required needs one tool",
            )),
        };
        let (system_prompt, messages) =
            history(self.messages, target.capabilities.supports_image_input)?;
        Ok((
            target,
            ModelRequest {
                model: model.id.clone(),
                system_prompt,
                messages,
                tools,
            },
        ))
    }
}

fn functions(rows: Vec<Value>) -> Result<Vec<ToolDef>, ApiError> {
    let mut names = HashSet::new();
    rows.into_iter()
        .map(|mut row| {
            if row["type"] != "function" || !row["function"].is_object() {
                return Err(ApiError::bad("Only function tools are supported"));
            }
            let f = &mut row["function"];
            if f["description"].is_null() {
                f["description"] = json!("");
            }
            if f["parameters"].is_null() {
                f["parameters"] = json!({"type":"object","properties":{}});
            }
            let tool: ToolDef =
                serde_json::from_value(row).map_err(|_| ApiError::bad("Invalid function tool"))?;
            let name = &tool.function.name;
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                || !names.insert(name.clone())
                || !tool.function.parameters.is_object()
            {
                return Err(ApiError::bad(
                    "Invalid or duplicate function name or invalid parameters",
                ));
            }
            Ok(tool)
        })
        .collect()
}

// Restrict wire content before using the shared converter: never hydrate paths,
// accept private metadata, fetch URLs or silently omit unsupported media.
fn inline_image(url: &str) -> bool {
    let Some((mime, data)) = url.split_once(";base64,") else {
        return false;
    };
    matches!(
        mime,
        "data:image/jpeg" | "data:image/png" | "data:image/gif" | "data:image/webp"
    ) && !data.is_empty()
        && STANDARD.decode(data).is_ok()
}

fn history(
    mut messages: Vec<Message>,
    images: bool,
) -> Result<(String, Vec<future_agent::AgentMessage>), ApiError> {
    let mut pending = HashSet::new();
    for m in &mut messages {
        let calls = m.tool_calls.as_deref_mut().unwrap_or_default();
        if !matches!(
            m.role.as_str(),
            "user" | "system" | "developer" | "assistant" | "tool"
        ) || (m.role != "assistant" && !calls.is_empty())
        {
            return Err(ApiError::bad("Invalid message role or tool calls"));
        }
        if m.role == "tool" {
            if !pending.remove(&m.tool_call_id) {
                return Err(ApiError::bad("Unmatched tool result"));
            }
        } else if !pending.is_empty() || !m.tool_call_id.is_empty() {
            return Err(ApiError::bad("Expected a result for every tool call"));
        }
        match m.content.as_ref() {
            None if !calls.is_empty() => (),
            Some(Value::String(_)) => (),
            Some(Value::Array(parts)) if !parts.is_empty() => {
                for p in parts {
                    match p["type"].as_str() {
                        Some("text") if p["text"].is_string() => (),
                        Some("image_url")
                            if images
                                && m.role == "user"
                                && p["image_url"]["url"].as_str().is_some_and(inline_image) =>
                        {
                            ()
                        }
                        _ => {
                            return Err(ApiError::bad(
                                "Expected text or a supported inline base64 image",
                            ))
                        }
                    }
                }
            }
            _ => return Err(ApiError::bad("Message content is missing or invalid")),
        }
        for call in calls {
            if call.call_type != "function"
                || call.id.is_empty()
                || call.function.name.is_empty()
                || !pending.insert(call.id.clone())
            {
                return Err(ApiError::bad("Invalid assistant function call"));
            }
            // The wire uses a JSON string, while the CLI transports expect an object.
            let args = &mut call.function.arguments;
            if let Some(raw) = args.as_str() {
                *args = serde_json::from_str(raw)
                    .map_err(|_| ApiError::bad("Invalid function arguments JSON"))?;
            }
            if !args.is_object() {
                return Err(ApiError::bad("Expected a function arguments object"));
            }
        }
    }
    if !pending.is_empty() {
        return Err(ApiError::bad("Missing tool result"));
    }
    let mut system = Vec::new();
    let mut history = convert_from_llm(messages);
    history.retain(|m| {
        if matches!(m.role.as_str(), "system" | "developer") {
            system.push(m.text());
            false
        } else {
            true
        }
    });
    if history.is_empty() {
        return Err(ApiError::bad("Expected a conversation in messages"));
    }
    Ok((system.join("\n\n"), history))
}
