//! Only the matching session's public deltas are progressive. The completed
//! message remains authoritative for tools, finish status and billable usage.
use super::Event;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::HashSet;

// A split opening delimiter must not become a flash of tool JSON. Delay
// suspected wrappers, not ordinary Markdown links, HTML or code blocks.
fn pending_frame(text: &str) -> bool {
    let mut head = text.trim_start();
    if let Some(code) = head.strip_prefix("```") {
        let Some((language, body)) = code.split_once('\n') else {
            return true;
        };
        if !matches!(language.trim(), "" | "json" | "xml") {
            return false;
        }
        head = body.trim_start();
    }
    if let Some(array) = head.strip_prefix('[') {
        head = array.trim_start();
    }
    head.starts_with('{')
        || ["```", "<｜DSML｜", "<tool_call"]
            .iter()
            .any(|p| p.starts_with(head) || head.starts_with(p))
}

#[derive(Default)]
struct Block {
    id: String,
    sent: usize,
    text: String,
}

impl Block {
    fn append(
        &mut self,
        delta: &str,
        reasoning: bool,
        guard: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        ensure!(
            self.text.len() + delta.len() <= 16 * 1024 * 1024,
            "oversized stream"
        );
        self.text.push_str(delta);
        if self.text.is_empty() {
            return Ok(());
        }
        // Do not expose a text imitation of a tool frame before validation.
        if guard && self.sent == 0 && pending_frame(&self.text) {
            return Ok(());
        }
        if self.sent == 0 {
            self.id = crate::utils::generate_id();
            let id = self.id.clone();
            events.push(if reasoning {
                Event::ReasoningStart { id }
            } else {
                Event::TextStart { id }
            });
        }
        if self.text.len() > self.sent {
            let text = self.text[self.sent..].to_owned();
            self.sent = self.text.len();
            let id = self.id.clone();
            events.push(if reasoning {
                Event::ReasoningDelta { id, text }
            } else {
                Event::TextDelta { id, text }
            });
        }
        Ok(())
    }

    fn finish(&mut self, full: &str, reasoning: bool, events: &mut Vec<Event>) -> Result<()> {
        let tail = full
            .strip_prefix(&self.text[..self.sent])
            .context("stream disagrees with completed message")?;
        self.text.truncate(self.sent);
        self.append(tail, reasoning, false, events)?;
        events.extend(self.end(reasoning));
        Ok(())
    }

    fn end(&self, reasoning: bool) -> Option<Event> {
        (self.sent > 0).then(|| {
            let id = self.id.clone();
            if reasoning {
                Event::ReasoningEnd {
                    id,
                    provider_metadata: Default::default(),
                }
            } else {
                Event::TextEnd { id }
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Stream {
    assistant: Option<String>,
    seen: HashSet<String>,
    text: Block,
    reasoning: Block,
}

impl Stream {
    pub(super) fn push(
        &mut self,
        event: &Value,
        session: &str,
        model: &Value,
        guard: bool,
    ) -> Result<Vec<Event>> {
        let data = &event["data"];
        if data["sessionID"] != session {
            return Ok(vec![]);
        }
        let kind = event["type"].as_str().unwrap_or_default();
        let mut events = vec![];
        if kind == "session.step.started" {
            let selected = &data["model"];
            ensure!(
                selected["id"] == model["id"]
                    && selected["providerID"] == model["providerID"]
                    && (model["variant"].is_null() || selected["variant"] == model["variant"]),
                "unexpected stream model"
            );
            let id = data["assistantMessageID"]
                .as_str()
                .context("missing message ID")?;
            ensure!(
                self.assistant.as_deref().is_none_or(|a| a == id),
                "unexpected additional step"
            );
            self.assistant = Some(id.to_owned());
        } else if matches!(kind, "session.text.delta" | "session.reasoning.delta")
            && self
                .assistant
                .as_deref()
                .is_some_and(|a| data["assistantMessageID"] == a)
        {
            let id = event["id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .context("invalid event ID")?;
            ensure!(self.seen.len() < 500_000, "too many stream events");
            if self.seen.insert(id.to_owned()) {
                let delta = data["delta"].as_str().context("missing delta")?;
                let reasoning = kind == "session.reasoning.delta";
                let block = if reasoning {
                    &mut self.reasoning
                } else {
                    &mut self.text
                };
                block.append(delta, reasoning, guard && !reasoning, &mut events)?;
            }
        }
        Ok(events)
    }

    /// Close only blocks already delivered; don't flush buffered tool frames.
    pub(super) fn end_prefix(&self) -> impl Iterator<Item = Event> {
        self.reasoning
            .end(true)
            .into_iter()
            .chain(self.text.end(false))
    }

    pub(super) fn finish(&mut self, data: &Value, guard: bool) -> Result<Vec<Event>> {
        ensure!(
            self.assistant.as_deref().is_none_or(|a| data["id"] == a),
            "mismatched completed message"
        );
        let text = data["text"].as_str().context("missing text")?;
        if guard {
            let head = text
                .trim_start()
                .trim_start_matches('`')
                .trim_start_matches("json")
                .trim_start();
            ensure!(
                !head.starts_with("<｜DSML｜")
                    && !head.starts_with("<tool_call")
                    && !(head.starts_with(['{', '['])
                        && (head.contains("\"futureTool\"")
                            || head.contains("\"arguments\"")
                                && (head.contains("\"tool\"") || head.contains("\"name\"")))),
                "unexpected text tool frame"
            );
        }
        let mut events = vec![];
        self.reasoning.finish(
            data["reasoning"].as_str().unwrap_or_default(),
            true,
            &mut events,
        )?;
        self.text.finish(text, false, &mut events)?;
        Ok(events)
    }
}

#[test]
fn an_unconfirmed_reply_closes_only_its_delivered_prefix() {
    let mut stream = Stream::default();
    let mut events = vec![];
    stream
        .reasoning
        .append("partial", true, true, &mut events)
        .unwrap();
    stream
        .text
        .append("<tool_call", false, true, &mut events)
        .unwrap();
    assert!(matches!(
        events.as_slice(),
        [Event::ReasoningStart { .. }, Event::ReasoningDelta { .. }]
    ));
    let events: Vec<_> = stream.end_prefix().collect();
    assert!(matches!(events.as_slice(), [Event::ReasoningEnd { .. }]));
}

#[test]
fn normal_markdown_is_not_held_until_completion() {
    for text in ["[OpenCode](url)", "```rust\nfn main", "<div>", "`cargo`"] {
        assert!(!pending_frame(text));
    }
    for text in ["", "`", "```json\n{", " <tool_", "[ {", "<｜DSML｜ calls>"] {
        assert!(pending_frame(text));
    }
}
