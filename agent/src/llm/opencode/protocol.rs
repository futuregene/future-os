//! Structured OpenCode context. Native tool aliases have no local side effects;
//! only validated calls from a completed step can enter FutureOS execution.
use super::{Event, ModelRequest, ResolvedModelTarget};
use crate::{
    llm::schema::{required_tool, FinishReason},
    types::{ContentBlock, Usage},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) struct Prompt {
    pub value: Value,
    pub tools: Value,
}

pub(super) fn alias(name: &str) -> String {
    if !name.is_empty()
        && name.len() <= 60
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return format!("fos_{name}");
    }
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(name));
    format!("fos_{digest:.48}")
}

impl Prompt {
    pub fn new(target: &ResolvedModelTarget, request: &ModelRequest) -> Result<Self> {
        let mut system = request.system_prompt.clone();
        let mut tools = json!({});
        for tool in &request.tools {
            let f = &tool.function;
            let key = alias(&f.name);
            ensure!(tools.get(&key).is_none(), "duplicate tool alias");
            tools[key] = json!({"description":f.description,"input":f.parameters});
        }
        // Canonicalize maps, not arrays or messages: registry iteration and
        // schema insertion order must not invalidate the entire model prefix.
        tools.sort_all_objects();
        let mut calls = HashMap::new();
        let mut messages = Vec::new();
        let mut files = Vec::new();
        for message in &request.messages {
            let mut content = Vec::new();
            for block in &message.content {
                content.push(match block {
                    ContentBlock::Text { text } => json!({"type":"text","text":text}),
                    ContentBlock::Reasoning { .. } => continue,
                    ContentBlock::ToolCall { id, name, args, .. } => {
                        let name=alias(name);
                        calls.insert(id,name.clone());
                        json!({"type":"tool-call","id":id,"name":name,"input":args,"providerExecuted":false})
                    }
                    ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                    } => {
                        let name=calls.remove(tool_call_id).context("unpaired tool result")?;
                        let text=if *is_error {format!("Tool failed: {content}")}else{content.clone()};
                        json!({"type":"tool-result","id":tool_call_id,"name":name,"result":{"type":"text","value":text},"providerExecuted":false})
                    },
                    ContentBlock::Image { image_url } => {
                        let data = image_url.url.as_deref().context("missing image data")?;
                        let (mime, encoded) = data
                            .split_once(";base64,")
                            .context("only inline images are supported")?;
                        let ext = match mime {
                            "data:image/png" => "png",
                            "data:image/jpeg" => "jpg",
                            "data:image/gif" => "gif",
                            "data:image/webp" => "webp",
                            _ => anyhow::bail!("unsupported inline image"),
                        };
                        ensure!(
                            !encoded.is_empty() && encoded.len() <= 26_666_664,
                            "image exceeds OpenCode's 20 MB limit or is empty"
                        );
                        let index = files.len();
                        files.push(json!({"name":format!("image-{}.{ext}", index+1),"uri":data}));
                        json!({"type":"image","index":index})
                    }
                    ContentBlock::Audio { .. } | ContentBlock::Video { .. } => {
                        anyhow::bail!("unsupported OpenCode media type")
                    }
                });
            }
            if !content.is_empty() {
                let role = match message.role.as_str() {
                    "assistant" => "assistant",
                    "tool" => "tool",
                    _ => "user",
                };
                messages.push(json!({"role":role,"content":content}));
            }
        }
        if let Some(name) = required_tool(target, request)? {
            system.push_str(&format!("\nYou must call the {} tool.", alias(name)));
        }
        let limit = target
            .generation
            .max_output_tokens
            .filter(|n| (1..=crate::models::MAX_OUTPUT_TOKENS).contains(n));
        let mut value = json!({"system":system,"messages":messages,"files":files});
        if let Some(n) = limit {
            // Bind a protocol ceiling, not a sentence in the instruction prefix.
            value["options"] = json!({"maxTokens": n});
        }
        Ok(Self { value, tools })
    }
}

pub(super) fn usage(data: &Value) -> Result<Usage> {
    let tokens = &data["tokens"];
    let count = |v: &Value| {
        v.as_i64()
            .filter(|n| *n >= 0)
            .context("invalid OpenCode token count")
    };
    let read = count(&tokens["cache"]["read"])?;
    let write = count(&tokens["cache"]["write"])?;
    let reasoning = count(&tokens["reasoning"])?;
    // OpenCode's four billable buckets and reasoning are disjoint. FutureOS
    // counts cache as a subset of prompt and reasoning as a subset of output.
    let prompt = count(&tokens["input"])?
        .checked_add(read)
        .and_then(|n| n.checked_add(write))
        .context("input overflow")?;
    let output = count(&tokens["output"])?
        .checked_add(reasoning)
        .context("output overflow")?;
    let mut details = json!({});
    if let Some(cost) = data["cost"].as_f64().filter(|v| v.is_finite() && *v >= 0.) {
        details["providerCostUsd"] = json!(cost);
    }
    Ok(Usage {
        prompt_tokens: prompt,
        completion_tokens: output,
        total_tokens: prompt.checked_add(output).context("total overflow")?,
        cache_read_tokens: Some(read),
        cache_write_tokens: Some(write),
        reasoning_tokens: Some(reasoning),
        provider_metadata: Some(serde_json::Map::from_iter([("opencode".into(), details)])),
        ..Default::default()
    })
}

pub(super) fn finish(
    target: &ResolvedModelTarget,
    request: &ModelRequest,
    data: &Value,
) -> Result<Vec<Event>> {
    let usage = usage(data)?;
    let result = validate_calls(target, request, data);
    match result {
        Ok((mut calls, reason)) => {
            calls.push(Event::Finish {
                reason,
                usage: Some(usage),
            });
            Ok(calls)
        }
        Err(e) => Ok(vec![
            Event::Usage(usage),
            Event::Error {
                message: format!("OpenCode: {e}"),
            },
        ]),
    }
}

fn validate_calls(
    target: &ResolvedModelTarget,
    request: &ModelRequest,
    data: &Value,
) -> Result<(Vec<Event>, FinishReason)> {
    let required = required_tool(target, request)?;
    let mut ids = std::collections::HashSet::new();
    let mut calls = Vec::new();
    for (index, item) in data["calls"]
        .as_array()
        .context("missing tool list")?
        .iter()
        .enumerate()
    {
        let id = item["id"]
            .as_str()
            .filter(|s| !s.is_empty() && ids.insert(*s))
            .context("invalid tool call ID")?;
        let name = request
            .tools
            .iter()
            .find(|t| item["name"] == alias(&t.function.name))
            .map(|t| &t.function.name)
            .context("unknown host tool")?;
        let state = &item["state"];
        ensure!(
            item["executed"] == false
                && state["status"] == "completed"
                && state["input"].is_object()
                && state["content"][0]["text"] == "pending-futureos"
                && required.is_none_or(|r| r == name),
            "unconfirmed host tool"
        );
        calls.push(Event::ToolInputStart {
            index,
            id: id.to_owned(),
            name: name.clone(),
            arguments: None,
            provider_metadata: Default::default(),
        });
        calls.push(Event::ToolInputEnd {
            index,
            id: id.to_owned(),
            name: name.clone(),
            arguments: state["input"].clone(),
            provider_metadata: Default::default(),
        });
    }
    let reason = match data["finish"].as_str() {
        Some("tool-calls") if !calls.is_empty() => FinishReason::ToolCalls,
        Some("stop")
            if calls.is_empty()
                && required.is_none()
                && data["text"].as_str().is_some_and(|s| !s.trim().is_empty()) =>
        {
            FinishReason::Stop
        }
        Some("length") if calls.is_empty() => FinishReason::Length,
        _ => anyhow::bail!("incomplete generation or invalid tool batch"),
    };
    Ok((calls, reason))
}
