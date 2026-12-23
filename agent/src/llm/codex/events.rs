use super::super::schema::{FinishReason, ModelRequest, ModelStreamEvent as Event};
use crate::types::Usage;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) fn usage(u: &Value) -> Option<Usage> {
    u.is_object().then(|| Usage {
        prompt_tokens: u["inputTokens"].as_i64().unwrap_or_default(),
        completion_tokens: u["outputTokens"].as_i64().unwrap_or_default(),
        total_tokens: u["totalTokens"].as_i64().unwrap_or_default(),
        cache_read_tokens: u["cachedInputTokens"].as_i64(),
        cache_write_tokens: u["cacheWriteInputTokens"].as_i64(),
        reasoning_tokens: u["reasoningOutputTokens"].as_i64(),
        ..Default::default()
    })
}

pub(super) fn reported_usage(p: &Value, resumed: bool) -> Option<Usage> {
    if resumed {
        return None;
    }
    let u = &p["tokenUsage"];
    usage(&u["last"]).or_else(|| usage(&u["total"]))
}

#[derive(Default)]
pub(super) struct Turn {
    streamed: HashMap<String, String>,
    usage: Option<Usage>,
    id: Option<String>,
    expected: Vec<String>,
    calls: Vec<(String, String, Value)>,
    response_complete: bool,
    raw_usage: bool,
    pub(super) resumed: bool,
    pub(super) tier: Option<String>,
    pub(super) effort: Option<String>,
}

impl Turn {
    pub(super) fn new(id: String) -> Self {
        Self {
            id: Some(id),
            ..Self::default()
        }
    }

    pub(super) fn can_resume(&self) -> bool {
        self.raw_usage && self.response_complete
    }

    pub(super) fn pending_calls(&self) -> usize {
        self.calls.len()
    }

    pub(super) fn has_raw_calls(&self) -> bool {
        !self.expected.is_empty()
    }

    pub(super) fn awaiting_requests(&self) -> bool {
        self.response_complete && self.has_raw_calls() && self.calls.is_empty()
    }

    // The raw stream tells us *which* requests to await, never what to run.
    // Only validated dynamic-tool requests can become FutureOS tool events.
    pub(super) fn finish_calls(&mut self) -> Result<Vec<Event>> {
        ensure!(!self.calls.is_empty(), "missing Codex tool requests");
        if !self.expected.is_empty() {
            ensure!(
                self.expected.len() == self.calls.len(),
                "incomplete Codex tool batch"
            );
            self.calls
                .sort_by_key(|(id, _, _)| self.expected.iter().position(|s| s == id));
            ensure!(
                self.calls.iter().map(|c| &c.0).eq(&self.expected),
                "mismatched Codex tool batch"
            );
        }
        let mut events = Vec::new();
        for (index, (id, name, arguments)) in self.calls.drain(..).enumerate() {
            events.push(Event::ToolInputStart {
                index,
                id: id.clone(),
                name: name.clone(),
                arguments: None,
                provider_metadata: Default::default(),
            });
            events.push(Event::ToolInputEnd {
                index,
                id,
                name,
                arguments,
                provider_metadata: Default::default(),
            });
        }
        events.push(Event::Finish {
            reason: FinishReason::ToolCalls,
            usage: self.usage.take(),
        });
        Ok(events)
    }

    pub(super) fn decode(
        &mut self,
        frame: &Value,
        thread: &str,
        request: &ModelRequest,
    ) -> Result<Vec<Event>> {
        let method = frame["method"].as_str().unwrap_or_default();
        let p = &frame["params"];
        let mut events = Vec::new();
        if let Some(turn) = self.id.as_deref() {
            // Injection can echo historical function calls under auto-compact-0.
            let id = p["turnId"].as_str().or_else(|| p["turn"]["id"].as_str());
            if id != Some(turn) {
                ensure!(
                    frame.get("id").is_none(),
                    "unexpected Codex request from another turn"
                );
                return Ok(events);
            }
        }
        // Never approve native tools, permission changes or elicitation.
        if frame.get("id").is_some() {
            ensure!(
                method == "item/tool/call" && p["threadId"] == thread,
                "unexpected Codex request: {method}"
            );
            let id = p["callId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("missing tool call ID")?
                .to_owned();
            let name = p["tool"].as_str().context("missing tool name")?.to_owned();
            ensure!(
                p["namespace"].is_null() && request.tools.iter().any(|t| t.function.name == name),
                "unavailable Codex tool: {name}"
            );
            ensure!(self.calls.len() < 128, "too many Codex tool calls");
            ensure!(
                !self.calls.iter().any(|call| call.0 == id),
                "duplicate Codex tool call"
            );
            ensure!(p["arguments"].is_object(), "invalid Codex tool arguments");
            self.calls.push((id, name, p["arguments"].clone()));
            // A standalone request without a turn has no batch boundary.
            if self.id.is_none()
                || (self.response_complete && self.expected.len() == self.calls.len())
            {
                return self.finish_calls();
            }
            return Ok(events);
        }
        if p["threadId"] != thread {
            return Ok(events);
        }
        match method {
            "rawResponseItem/completed" if p["item"]["type"] == "function_call" => {
                let id = p["item"]["call_id"]
                    .as_str()
                    .context("missing raw tool call ID")?;
                ensure!(self.expected.len() < 128, "too many Codex tool calls");
                self.expected.push(id.to_owned());
            }
            "rawResponse/completed" => {
                self.response_complete = true;
                if let Some(mut usage) = usage(&p["usage"]) {
                    // Whitelist billing fields only: arbitrary upstream metadata
                    // (including attribution payloads) must not reach the ledger.
                    let metadata = &p["usageMetadata"]["metadata"];
                    let mut details = json!({});
                    let ttl = &metadata["input_tokens_details"]["cache_write_tokens_details"];
                    for (key, field) in [
                        ("ttl_30m_tokens", "cacheWrite30mTokens"),
                        ("ttl_12h_tokens", "cacheWrite12hTokens"),
                    ] {
                        if let Some(count) = ttl[key].as_i64().filter(|n| *n >= 0) {
                            details[field] = json!(count);
                        }
                    }
                    for (key, value) in [
                        ("responseId", p["responseId"].as_str()),
                        (
                            "serviceTier",
                            metadata["service_tier"].as_str().or(self.tier.as_deref()),
                        ),
                        ("reasoningEffort", self.effort.as_deref()),
                    ] {
                        if let Some(v) = value.filter(|s| !s.is_empty() && s.len() <= 256) {
                            details[key] = json!(v);
                        }
                    }
                    if let Some(amount) = p["usageMetadata"]["amount"].as_str().filter(|s| {
                        s.len() <= 64 && s.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.)
                    }) {
                        details["providerAmount"] = json!(amount);
                    }
                    usage.provider_metadata =
                        Some(serde_json::Map::from_iter([("codex".into(), details)]));
                    self.raw_usage = true;
                    self.usage = Some(usage);
                }
                if !self.calls.is_empty() && self.expected.len() == self.calls.len() {
                    return self.finish_calls();
                }
            }
            "item/agentMessage/delta" | "item/reasoning/summaryTextDelta" => {
                let id = p["itemId"].as_str().context("missing Codex item ID")?;
                let text = p["delta"].as_str().context("missing Codex delta")?;
                self.delta(&mut events, id, text, method == "item/agentMessage/delta");
            }
            "item/completed" => {
                let item = &p["item"];
                let text = match item["type"].as_str() {
                    Some("agentMessage") => item["text"].as_str().unwrap_or_default().to_owned(),
                    Some("reasoning") => item["summary"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                    _ => return Ok(events),
                };
                let id = item["id"].as_str().context("missing completed item ID")?;
                let message = item["type"] == "agentMessage";
                // Some providers send only a final item, others send both.
                if let Some(tail) =
                    text.strip_prefix(self.streamed.get(id).map_or("", String::as_str))
                {
                    self.delta(&mut events, id, tail, message);
                }
                if self.streamed.remove(id).is_some() {
                    events.push(if message {
                        Event::TextEnd { id: id.into() }
                    } else {
                        Event::ReasoningEnd {
                            id: id.into(),
                            provider_metadata: Default::default(),
                        }
                    });
                }
            }
            "thread/tokenUsage/updated" => {
                // After answering a pending tool the previous inference's update
                // can arrive on this very same turn. Only raw completions are
                // unambiguous on reused threads. Legacy servers start fresh.
                if !self.resumed && !self.raw_usage {
                    if let Some(current) = reported_usage(p, false) {
                        self.usage = Some(current);
                    }
                }
            }
            "error" if p["willRetry"] != true => bail!(
                "{}",
                p["error"]["message"].as_str().unwrap_or("Codex failed")
            ),
            "turn/completed" => {
                let turn = &p["turn"];
                let reason = match turn["status"].as_str() {
                    Some("completed") if !self.calls.is_empty() || self.has_raw_calls() => {
                        return self.finish_calls();
                    }
                    Some("completed") => FinishReason::Stop,
                    Some("interrupted") => FinishReason::Cancelled,
                    _ => bail!(
                        "{}",
                        turn["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex turn failed")
                    ),
                };
                events.push(Event::Finish {
                    reason,
                    usage: self.usage.take(),
                });
            }
            _ => {}
        }
        Ok(events)
    }

    fn delta(&mut self, events: &mut Vec<Event>, id: &str, text: &str, message: bool) {
        if text.is_empty() {
            return;
        }
        let output = self.streamed.entry(id.into()).or_default();
        if output.is_empty() {
            events.push(if message {
                Event::TextStart { id: id.into() }
            } else {
                Event::ReasoningStart { id: id.into() }
            });
        }
        output.push_str(text);
        events.push(if message {
            Event::TextDelta {
                id: id.into(),
                text: text.into(),
            }
        } else {
            Event::ReasoningDelta {
                id: id.into(),
                text: text.into(),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_billing_metadata_without_treating_a_provider_amount_as_credits() {
        let mut turn = Turn::new("u".into());
        turn.tier = Some("fast".into());
        turn.effort = Some("high".into());
        let frame = json!({"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","responseId":"resp_1","usage":{"inputTokens":300000,"cachedInputTokens":200000,"cacheWriteInputTokens":50},"usageMetadata":{"amount":"0.05","metadata":{"private":"redacted","input_tokens_details":{"cache_write_tokens_details":{"ttl_30m_tokens":40,"ttl_12h_tokens":10}}}}}});
        let request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
        };
        turn.decode(&frame, "t", &request).unwrap();
        let u = turn.usage.unwrap();
        assert_eq!(u.credit_cost, None);
        assert_eq!(
            u.provider_metadata.unwrap()["codex"],
            json!({"responseId":"resp_1","serviceTier":"fast","reasoningEffort":"high","cacheWrite30mTokens":40,"cacheWrite12hTokens":10,"providerAmount":"0.05"})
        );
    }

    #[test]
    fn legacy_usage_prefers_last_and_resumed_threads_ignore_cumulative_totals() {
        let update = json!({"tokenUsage":{
            "last":{"inputTokens":200,"cachedInputTokens":100,"outputTokens":10,"totalTokens":210},
            "total":{"inputTokens":300,"cachedInputTokens":150,"outputTokens":20,"totalTokens":630}
        }});
        assert_eq!(reported_usage(&update, false).unwrap().total_tokens, 210);
        let legacy = json!({"tokenUsage":{"total":{"inputTokens":42,"cachedInputTokens":7}}});
        assert_eq!(reported_usage(&legacy, false).unwrap().prompt_tokens, 42);
        assert!(reported_usage(&update, true).is_none());
        let request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
        };
        let mut turn = Turn::new("u".into());
        turn.resumed = true;
        let raw = json!({"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","usage":{"inputTokens":200,"cachedInputTokens":100,"outputTokens":10,"totalTokens":210}}});
        assert!(turn.decode(&raw, "t", &request).unwrap().is_empty());
        let update = json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u",
            "tokenUsage": update["tokenUsage"]}});
        assert!(turn.decode(&update, "t", &request).unwrap().is_empty());
        let done = json!({"method":"turn/completed","params":{"threadId":"t","turnId":"u","turn":{"id":"u","status":"completed"}}});
        assert!(
            matches!(turn.decode(&done, "t", &request).unwrap().as_slice(),
            [Event::Finish { usage: Some(u), .. }] if u.total_tokens == 210)
        );
    }

    #[test]
    fn raw_calls_are_not_authority_to_run_tools_or_finish_a_partial_batch() {
        let request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
        };
        let mut turn = Turn::new("current".into());
        let raw = json!({"method":"rawResponseItem/completed", "params":{
            "threadId":"t", "turnId":"current", "item":{"type":"function_call","call_id":"a"}
        }});
        let done = json!({"method":"rawResponse/completed", "params":{
            "threadId":"t", "turnId":"current", "usage":{"totalTokens":63,"reasoningOutputTokens":11}
        }});
        for frame in [raw, done] {
            assert!(turn.decode(&frame, "t", &request).unwrap().is_empty());
        }
        assert!(turn.awaiting_requests());
        assert!(
            matches!(&turn.usage, Some(u) if u.total_tokens == 63 && u.reasoning_tokens == Some(11))
        );
        let other = json!({"id":1,"method":"item/tool/call","params":{
            "threadId":"t", "turnId":"previous", "callId":"a", "tool":"read", "arguments":{}
        }});
        assert!(turn.decode(&other, "t", &request).is_err());
        let completed = json!({"method":"turn/completed","params":{
            "threadId":"t", "turn":{"id":"current","status":"completed"}
        }});
        assert!(turn.decode(&completed, "t", &request).is_err());
    }
}
