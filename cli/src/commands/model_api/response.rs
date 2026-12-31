use super::{request::Chat, ApiError};
use axum::{
    response::{
        sse::{Event, KeepAlive},
        IntoResponse, Response, Sse,
    },
    Json,
};
use future_agent::{
    llm::schema::{FinishReason, ModelStreamEvent as ModelEvent},
    types::Usage,
};
use futures_util::{stream, Stream, StreamExt};
use serde_json::{json, Value};
use std::{collections::VecDeque, convert::Infallible};
use tokio::sync::OwnedSemaphorePermit;

pub(super) struct Reply {
    id: String,
    created: i64,
    model: String,
    stream: bool,
    include_usage: bool,
}

impl Reply {
    pub fn new(body: &Chat) -> Self {
        Self {
            id: format!("chatcmpl-{}", future_agent::generate_id()),
            created: chrono::Utc::now().timestamp(),
            model: body.model.clone(),
            stream: body.stream,
            include_usage: body
                .stream_options
                .as_ref()
                .is_some_and(|s| s.include_usage),
        }
    }

    fn envelope(&self, choices: Value) -> Value {
        json!({"id":self.id,"created":self.created,"model":self.model,
            "object":if self.stream {"chat.completion.chunk"} else {"chat.completion"},"choices":choices})
    }

    fn chunk(&self, delta: Value, reason: Option<&str>) -> Event {
        let mut v = self.envelope(json!([{"index":0,"delta":delta,"finish_reason":reason}]));
        if self.include_usage {
            v["usage"] = Value::Null;
        }
        Event::default().data(v.to_string())
    }

    pub async fn respond(
        self,
        events: impl Stream<Item = ModelEvent> + Unpin + Send + 'static,
        slot: OwnedSemaphorePermit,
    ) -> Result<Response, ApiError> {
        let mut output = Output {
            events,
            usage: None,
            _slot: slot,
        };
        if !self.stream {
            let mut content = String::new();
            let mut reasoning = String::new();
            let mut calls = Vec::new();
            let finish = loop {
                match output.next().await? {
                    Part::Text(text) => content.push_str(&text),
                    Part::Reasoning(text) => reasoning.push_str(&text),
                    Part::Tool(_, call) => calls.push(call),
                    Part::Finish(reason) => break reason,
                }
            };
            let mut message = json!({"role":"assistant","content":content});
            if !reasoning.is_empty() {
                message["reasoning_content"] = json!(reasoning);
            }
            if !calls.is_empty() {
                if content.is_empty() {
                    message["content"] = Value::Null;
                }
                message["tool_calls"] = Value::Array(calls);
            }
            let mut v =
                self.envelope(json!([{"index":0,"message":message,"finish_reason":finish}]));
            if let Some(usage) = output.usage {
                v["usage"] = usage;
            }
            return Ok(Json(v).into_response());
        }

        // No relay task: the HTTP body owns both the worker slot and the
        // receiver. Disconnecting drops the receiver and cancels the CLI.
        let mut pending = VecDeque::from([self.chunk(json!({"role":"assistant"}), None)]);
        // A provider that fails before its first delta can still return HTTP 502.
        let first = output.next().await?;
        let finished = self.enqueue(first, &output.usage, &mut pending);
        let sse = stream::unfold(
            (self, output, pending, finished),
            |(reply, mut output, mut pending, mut finished)| async move {
                if pending.is_empty() && !finished {
                    match output.next().await {
                        Ok(part) => finished = reply.enqueue(part, &output.usage, &mut pending),
                        Err(e) => {
                            pending.push_back(Event::default().data(e.json().to_string()));
                            pending.push_back(Event::default().data("[DONE]"));
                            finished = true;
                        }
                    }
                }
                let event = pending.pop_front()?;
                Some((
                    Ok::<_, Infallible>(event),
                    (reply, output, pending, finished),
                ))
            },
        );
        Ok(Sse::new(sse)
            .keep_alive(KeepAlive::default())
            .into_response())
    }

    fn enqueue(&self, part: Part, usage: &Option<Value>, queue: &mut VecDeque<Event>) -> bool {
        let delta = match part {
            Part::Text(text) => json!({"content":text}),
            Part::Reasoning(text) => json!({"reasoning_content":text}),
            Part::Tool(index, mut call) => {
                call["index"] = json!(index);
                json!({"tool_calls":[call]})
            }
            Part::Finish(reason) => {
                queue.push_back(self.chunk(json!({}), Some(reason)));
                if self.include_usage {
                    let mut tail = self.envelope(json!([]));
                    tail["usage"] = json!(usage);
                    queue.push_back(Event::default().data(tail.to_string()));
                }
                queue.push_back(Event::default().data("[DONE]"));
                return true;
            }
        };
        queue.push_back(self.chunk(delta, None));
        false
    }
}

enum Part {
    Text(String),
    Reasoning(String),
    Tool(usize, Value),
    Finish(&'static str),
}

struct Output<S> {
    events: S,
    usage: Option<Value>,
    _slot: OwnedSemaphorePermit,
}

impl<S: Stream<Item = ModelEvent> + Unpin> Output<S> {
    async fn next(&mut self) -> Result<Part, ApiError> {
        while let Some(event) = self.events.next().await {
            match event {
                ModelEvent::TextDelta { text, .. } => return Ok(Part::Text(text)),
                ModelEvent::ReasoningDelta { text, .. } => return Ok(Part::Reasoning(text)),
                // All three adapters validate the complete tool batch. Send the
                // canonical arguments once, not partial/snapshot updates as well.
                ModelEvent::ToolInputEnd {
                    index,
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    return Ok(Part::Tool(
                        index,
                        json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}),
                    ))
                }
                ModelEvent::Usage(u) => self.usage = Some(usage_json(u)),
                ModelEvent::Finish { reason, usage } => {
                    if let Some(u) = usage {
                        self.usage = Some(usage_json(u));
                    }
                    let reason = match reason {
                        FinishReason::Stop => "stop",
                        FinishReason::Length => "length",
                        FinishReason::ContentFilter | FinishReason::Refusal => "content_filter",
                        FinishReason::ToolCalls => "tool_calls",
                        _ => return Err(ApiError::UPSTREAM),
                    };
                    return Ok(Part::Finish(reason));
                }
                ModelEvent::Error { message } => return Err(ApiError::upstream(&message)),
                _ => (),
            }
        }
        Err(ApiError::UPSTREAM)
    }
}

fn usage_json(u: Usage) -> Value {
    let mut value = json!({"prompt_tokens":u.prompt_tokens,"completion_tokens":u.completion_tokens,"total_tokens":u.total_tokens});
    if let Some(n) = u.cache_read_tokens {
        value["prompt_tokens_details"]["cached_tokens"] = json!(n);
    }
    if let Some(n) = u.cache_write_tokens {
        value["prompt_tokens_details"]["cache_write_tokens"] = json!(n);
    }
    if let Some(n) = u.reasoning_tokens {
        value["completion_tokens_details"]["reasoning_tokens"] = json!(n);
    }
    value
}
