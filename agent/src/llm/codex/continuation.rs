//! The host transcript is authoritative. Keep only a fingerprint of the prefix
//! Codex already has, and the RPC ids of requests still waiting for host tools.
use super::{ModelRequest, ModelStreamEvent as Event};
use crate::types::{AgentMessage, ContentBlock};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;

/// Codex supports native image results on both thread/injectItems and live
/// dynamic tool replies. Fold only our tagged observations into the immediately
/// preceding batch; real user messages must still invalidate pending replies.
pub(super) fn lower_view_images(
    message: &AgentMessage,
    history: &mut [Value],
    detail: &str,
) -> Result<bool> {
    let Some(ids) = message
        .metadata
        .as_ref()
        .and_then(|m| m.get("viewImage"))
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    ensure!(
        message.role == "user" && !ids.is_empty() && message.content.len() == ids.len() * 2,
        "invalid viewed image batch"
    );
    for (id, pair) in ids.iter().zip(message.content.as_chunks::<2>().0) {
        let [ContentBlock::Text { .. }, ContentBlock::Image { image_url }] = pair else {
            anyhow::bail!("invalid viewed image");
        };
        let url = image_url
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing viewed image"))?;
        let output = history
            .iter_mut()
            .rev()
            .take_while(|i| i["type"] == "function_call_output")
            .find(|i| i["call_id"] == *id && i["output"].is_string())
            .ok_or_else(|| anyhow::anyhow!("missing viewed image result"))?;
        let text = output["output"].take();
        output["output"] = json!([{"type":"input_text","text":text}, {"type":"input_image","image_url":url,"detail":detail}]);
    }
    Ok(true)
}

pub(super) struct Prefix {
    hash: Sha256,
    len: usize,
}

impl Prefix {
    pub fn new(params: &Value, effort: &str, history: &[Value]) -> Self {
        let mut hash = Sha256::new();
        hash.write_all(effort.as_bytes()).unwrap();
        hash.write_all(&[0]).unwrap();
        canonical(&mut hash, params);
        let mut prefix = Self { hash, len: 0 };
        prefix.extend(history);
        prefix
    }

    fn extend(&mut self, items: &[Value]) {
        for item in items {
            canonical(&mut self.hash, item);
        }
        self.len += items.len();
    }
}

// Object key order is not semantic: an echoed tool call and the lowercased
// host projection may order the same JSON differently.
fn canonical(out: &mut impl std::io::Write, value: &Value) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.iter().collect();
            keys.sort_by_key(|(key, _)| *key);
            out.write_all(b"{").unwrap();
            for (i, (key, child)) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.write_all(b",").unwrap();
                }
                serde_json::to_writer(&mut *out, key).unwrap();
                out.write_all(b":").unwrap();
                canonical(out, child);
            }
            out.write_all(b"}").unwrap();
        }
        Value::Array(items) => {
            out.write_all(b"[").unwrap();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",").unwrap();
                }
                canonical(out, item);
            }
            out.write_all(b"]").unwrap();
        }
        other => serde_json::to_writer(out, other).unwrap(),
    }
}

#[derive(Default)]
pub(super) struct Reply {
    content: Vec<ContentBlock>,
    pending: HashMap<String, Value>,
}

impl Reply {
    pub fn request(&mut self, frame: &Value) -> Result<()> {
        if frame["method"] == "item/tool/call" {
            let rpc = &frame["id"];
            ensure!(rpc.is_number() || rpc.is_string(), "invalid Codex RPC id");
            ensure!(
                !self.pending.values().any(|id| id == rpc),
                "duplicate Codex RPC id"
            );
            if let Some(id) = frame["params"]["callId"].as_str() {
                self.pending.insert(id.to_owned(), rpc.clone());
            }
        }
        Ok(())
    }

    pub fn record(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::TextStart { .. } => self.content.push(ContentBlock::text("")),
                Event::TextDelta { text, .. } => {
                    if let Some(ContentBlock::Text { text: block }) = self.content.last_mut() {
                        block.push_str(text);
                    }
                }
                Event::ToolInputEnd {
                    id,
                    name,
                    arguments,
                    ..
                } => self.content.push(ContentBlock::tool_call(
                    id,
                    name,
                    arguments.clone(),
                    Default::default(),
                )),
                _ => {}
            }
        }
    }

    pub fn finish(self, mut prefix: Prefix, thread: &str, turn: &str) -> Result<Continuation> {
        let message = AgentMessage {
            role: "assistant".into(),
            content: self.content,
            ..Default::default()
        };
        let mut items = Vec::new();
        super::super::adapters::openai_responses::lower_message(&message, &mut items)?;
        prefix.extend(&items);
        Ok(Continuation {
            thread: thread.into(),
            turn: turn.into(),
            len: prefix.len,
            digest: prefix.hash.finalize().into(),
            pending: self.pending,
        })
    }
}

pub(super) struct Continuation {
    pub thread: String,
    pub turn: String,
    len: usize,
    digest: [u8; 32],
    pending: HashMap<String, Value>,
}

pub(super) enum Resume {
    Inject(usize),
    Answer(Vec<Value>),
}

impl Continuation {
    // Validate the entire batch before answering even one request. If a fork,
    // edit, compaction, steering message or tool change breaks this contract,
    // discard the child and bootstrap from the full host projection instead.
    pub fn resume(
        &self,
        params: &Value,
        effort: &str,
        history: &[Value],
        request: &ModelRequest,
    ) -> Option<(Resume, Prefix)> {
        let (old, new) = history.split_at_checked(self.len)?;
        let mut prefix = Prefix::new(params, effort, old);
        if new.is_empty() || prefix.hash.clone().finalize()[..] != self.digest {
            return None;
        }
        prefix.extend(new);
        if self.pending.is_empty() {
            return new
                .iter()
                .all(|i| i["type"] == "message" && i["role"] == "user")
                .then_some((Resume::Inject(self.len), prefix));
        }
        if new.len() != self.pending.len() {
            return None;
        }
        let mut pending = self.pending.clone();
        let mut answers = Vec::new();
        for item in new {
            if item["type"] != "function_call_output" {
                return None;
            }
            let id = item["call_id"].as_str()?;
            let rpc = pending.remove(id)?;
            let (success, is_view) = request.messages.iter().rev().find_map(|message| {
                message.content.iter().find_map(|block| match block {
                    ContentBlock::ToolResult {
                        tool_call_id,
                        is_error,
                        ..
                    } if tool_call_id == id => Some((
                        !is_error,
                        crate::tools::view_image::is_tool_name(&message.name),
                    )),
                    _ => None,
                })
            })?;
            let content = match &item["output"] {
                Value::String(text) => json!([{"type":"inputText","text":text}]),
                Value::Array(parts) if success && is_view => {
                    let [text, image] = parts.as_slice() else {
                        return None;
                    };
                    if text["type"] != "input_text" || image["type"] != "input_image" {
                        return None;
                    }
                    json!([{"type":"inputText","text":text["text"].as_str()?}, {"type":"inputImage","imageUrl":image["image_url"].as_str()?}])
                }
                _ => return None,
            };
            answers.push(json!({"id":rpc,"result":{"success":success,"contentItems":content}}));
        }
        Some((Resume::Answer(answers), prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_view_images_resume_and_rebuild_as_native_tool_results() {
        let params = json!({"model":"test"});
        let mut history = Vec::new();
        let mut prefix = Prefix::new(&params, "", &history);
        let mut request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
        };
        for id in ["a", "b", "c"] {
            let mut reply = Reply::default();
            reply
                .request(&json!({"method":"item/tool/call","id":id,"params":{"callId":id}}))
                .unwrap();
            reply.content.push(ContentBlock::tool_call(
                id,
                "view_image",
                json!({}),
                Default::default(),
            ));
            let state = reply.finish(prefix, "thread", "turn").unwrap();
            history.push(
                json!({"type":"function_call","name":"view_image","call_id":id,"arguments":"{}"}),
            );
            history.push(
                json!({"type":"function_call_output","call_id":id,"output":"reviewed result"}),
            );
            request.messages.push(AgentMessage {
                role: "tool".into(),
                name: "view_image".into(),
                content: vec![ContentBlock::tool_result(id, "result", false)],
                ..Default::default()
            });
            let url = format!("data:image/png;base64,{id}");
            let observation = AgentMessage {
                role: "user".into(),
                content: vec![ContentBlock::text("caption"), ContentBlock::image(&url)],
                metadata: Some(serde_json::Map::from_iter([(
                    "viewImage".into(),
                    json!([id]),
                )])),
                ..Default::default()
            };
            assert!(lower_view_images(&observation, &mut history, "original").unwrap());
            let (Resume::Answer(answers), next) =
                state.resume(&params, "", &history, &request).unwrap()
            else {
                panic!()
            };
            assert_eq!(
                answers[0]["result"]["contentItems"],
                json!([{"type":"inputText","text":"reviewed result"},{"type":"inputImage","imageUrl":url}])
            );
            let mut steered = history.clone();
            steered.push(json!({"type":"message","role":"user","content":"wait"}));
            assert!(state.resume(&params, "", &steered, &request).is_none());
            prefix = next;
        }
        let images: Vec<_> = history
            .iter()
            .skip(1)
            .step_by(2)
            .map(|item| item["output"][1]["image_url"].as_str().unwrap())
            .collect();
        assert_eq!(
            images,
            [
                "data:image/png;base64,a",
                "data:image/png;base64,b",
                "data:image/png;base64,c"
            ]
        );
    }

    #[test]
    fn only_exact_history_and_a_complete_batch_can_resume() {
        let params = json!({"model":"test","dynamicTools":["read"]});
        let mut history = vec![json!({"type":"message","role":"user","content":"hello"})];
        let mut request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
        };
        let mut reply = Reply::default();
        for (id, rpc) in [("a", json!(0)), ("b", json!("id-b"))] {
            reply
                .request(&json!({"method":"item/tool/call","id":rpc,"params":{"callId":id}}))
                .unwrap();
            reply.content.push(ContentBlock::tool_call(
                id,
                "read",
                json!({}),
                Default::default(),
            ));
        }
        let state = reply
            .finish(Prefix::new(&params, "high", &history), "t", "u")
            .unwrap();
        for id in ["a", "b"] {
            history
                .push(json!({"type":"function_call","name":"read","call_id":id,"arguments":"{}"}));
        }
        for id in ["b", "a"] {
            assert!(state.resume(&params, "high", &history, &request).is_none());
            request.messages.push(AgentMessage {
                role: "tool".into(),
                content: vec![ContentBlock::tool_result(id, "result", id == "b")],
                ..Default::default()
            });
            history.push(
                json!({"type":"function_call_output","call_id":id,"output":"reviewed result"}),
            );
        }
        let (Resume::Answer(answers), prefix) =
            state.resume(&params, "high", &history, &request).unwrap()
        else {
            panic!()
        };
        assert_eq!(answers[0]["id"], "id-b");
        assert_eq!(answers[0]["result"]["success"], false);
        assert_eq!(answers[1]["id"], 0);
        assert_eq!(
            answers[1]["result"]["contentItems"][0]["text"],
            "reviewed result"
        );
        assert!(state.resume(&params, "low", &history, &request).is_none());
        assert!(state
            .resume(&json!({"model":"other"}), "high", &history, &request)
            .is_none());
        let next = Reply::default().finish(prefix, "t", "u").unwrap();
        history.push(json!({"type":"message","role":"user","content":"next"}));
        assert!(matches!(
            next.resume(&params, "high", &history, &request),
            Some((Resume::Inject(5), _))
        ));
        history[0]["content"] = json!("edited");
        assert!(next.resume(&params, "high", &history, &request).is_none());
    }
}
