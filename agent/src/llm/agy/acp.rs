//! Native images and tool intents. The MCP endpoint only publishes schemas.
//! Cancel native execution, then drain the entire batch before handing off
//! validated intents to FutureOS. No permission request receives approval.
use super::{
    command, frame,
    protocol::{Prompt, Reply},
    Event, Output,
};
use crate::{llm::schema::FinishReason, types::Usage};
use anyhow::{bail, ensure, Context, Result};
use axum::{http::StatusCode, routing::post, Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::path::Path;
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{ChildStdin, ChildStdout},
};

pub(super) fn image(url: &str, bytes: &mut usize) -> Result<Value> {
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .context("agy needs a local image snapshot")?;
    ensure!(
        matches!(
            mime,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ),
        "unsupported agy image type"
    );
    *bytes = bytes.saturating_add(data.len());
    ensure!(
        *bytes <= 32 * 1024 * 1024 && !data.is_empty() && STANDARD.decode(data).is_ok(),
        "invalid or oversized agy images"
    );
    Ok(json!({"type":"image","mimeType":mime,"data":data}))
}

pub(super) fn media(url: &str, audio: bool, index: usize, bytes: &mut usize) -> Result<Value> {
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .context("agy needs a local media snapshot")?;
    *bytes = bytes.saturating_add(data.len());
    ensure!(
        *bytes <= 32 * 1024 * 1024 && !data.is_empty() && STANDARD.decode(data).is_ok(),
        "invalid or oversized agy media"
    );
    if audio {
        ensure!(
            matches!(mime, "audio/wav" | "audio/mpeg"),
            "agy requires WAV or MP3 audio"
        );
        Ok(json!({"type":"audio","mimeType":mime,"data":data}))
    } else {
        ensure!(mime == "video/mp4", "agy requires MP4 video");
        Ok(
            json!({"type":"resource","resource":{"uri":format!("file:///futureos-{index}.mp4"),"mimeType":mime,"blob":data}}),
        )
    }
}

// Each endpoint is loopback-only and scoped to one unpredictable URL. No user
// messages, attachment bytes, file handles or tool implementations are served.
struct Schemas(tokio::task::JoinHandle<()>);
impl Drop for Schemas {
    fn drop(&mut self) {
        self.0.abort()
    }
}
async fn schemas(p: &Prompt) -> Result<(Option<Schemas>, Vec<Value>)> {
    if !p.tools_enabled() {
        return Ok((None, vec![]));
    }
    let tools: Vec<_> = p.tools.iter().map(|(name, schema)| {
        json!({"name": name, "description": schema["description"], "inputSchema": schema["parameters"]})
    }).collect();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let path = format!("/{}", uuid::Uuid::new_v4().simple());
    let url = format!("http://{}{path}", listener.local_addr()?);
    let router = Router::new().route(&path, post(move |Json(req): Json<Value>| async move {
        use axum::response::IntoResponse;
        let Some(id) = req.get("id") else { return StatusCode::ACCEPTED.into_response() };
        let result = match req["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": "2025-06-18", "serverInfo": {"name": "FutureOS", "version": "1"},
                "capabilities": {"tools": {}}
            }),
            Some("tools/list") => json!({"tools": tools}),
            Some("ping") => json!({}),
            _ => return Json(json!({
                "jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Schema discovery only"}
            })).into_response(),
        };
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
    }));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((
        Some(Schemas(handle)),
        vec![json!({"type":"http","name":p.server,"url":url,"headers":[]})],
    ))
}

struct Pipe {
    input: ChildStdin,
    lines: BufReader<ChildStdout>,
    session: String,
}
impl Pipe {
    async fn send(&mut self, id: u64, method: &str, params: Value) -> Result<()> {
        let mut line =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        Ok(())
    }
    async fn next(&mut self, id: u64) -> Result<Value> {
        let v = frame(&mut self.lines)
            .await?
            .context("agy ACP disconnected")?;
        ensure!(v["jsonrpc"] == "2.0", "invalid ACP message");
        if v.get("method").is_some() {
            // This client provides no filesystem, terminal or permission API.
            ensure!(
                ((v.get("id").is_none() && v["method"] == "session/update")
                    || (v["method"] == "session/request_permission" && v.get("id").is_some()))
                    && !self.session.is_empty()
                    && v["params"]["sessionId"] == self.session,
                "unexpected ACP request or foreign session"
            );
        } else {
            ensure!(v["id"] == id, "unexpected ACP response");
            if let Some(error) = v.get("error") {
                bail!(
                    "{}",
                    super::protocol::diagnostic(&json!({"error":error["message"]}))
                )
            }
            ensure!(v["result"].is_object(), "invalid ACP result");
        }
        Ok(v)
    }
    async fn rpc(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.send(id, method, params).await?;
        loop {
            let mut v = self.next(id).await?;
            if let Some(r) = v.get_mut("result") {
                return Ok(r.take());
            }
            ensure!(
                matches!(
                    v["params"]["update"]["sessionUpdate"].as_str(),
                    Some(
                        "available_commands_update"
                            | "config_option_update"
                            | "usage_update"
                            | "session_info_update"
                    )
                ),
                "unexpected activity before prompt"
            );
        }
    }
}

fn usage(v: &Value) -> Result<Usage> {
    let count = |k: &str| {
        v[k].as_i64()
            .filter(|n| *n >= 0)
            .context("invalid ACP token count")
    };
    let read = count("cachedReadTokens")?;
    let write = count("cachedWriteTokens")?;
    let prompt = count("inputTokens")?
        .checked_add(read)
        .and_then(|n| n.checked_add(write))
        .context("input overflow")?;
    let output = count("outputTokens")?;
    let thinking = count("thoughtTokens")?;
    let total = count("totalTokens")?;
    ensure!(
        thinking <= output && prompt.checked_add(output) == Some(total),
        "inconsistent ACP usage"
    );
    Ok(Usage {
        prompt_tokens: prompt,
        completion_tokens: output,
        total_tokens: total,
        cache_read_tokens: Some(read),
        cache_write_tokens: Some(write),
        reasoning_tokens: Some(thinking),
        ..Default::default()
    })
}

// Validation errors can still consume provider quota. Report the same final
// usage as a successful step without ever yielding invalid tool arguments.
fn billed(counts: &Usage, result: Result<Vec<Event>>) -> Vec<Event> {
    result.unwrap_or_else(|e| {
        vec![
            Event::Usage(counts.clone()),
            Event::Error {
                message: format!("Antigravity: {e}"),
            },
        ]
    })
}
#[derive(Default)]
struct Batch {
    calls: Vec<(String, Value)>,
}
impl Batch {
    fn accept(&mut self, u: &Value) -> Result<()> {
        let id = u["toolCallId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("missing agy tool ID")?;
        ensure!(
            self.calls.len() < 64 && !self.calls.iter().any(|(key, _)| key == id),
            "duplicate or excessive agy calls"
        );
        // agy marks queued siblings failed after our explicit session/cancel.
        // The only accepted operation is the schema-only host handoff.
        ensure!(
            u["name"] == "call_mcp_tool"
                && u["args"] == u["rawInput"]
                && (matches!(u["status"].as_str(), Some("pending" | "in_progress"))
                    || (!self.calls.is_empty() && u["status"] == "failed")),
            "unexpected native operation"
        );
        self.calls.push((id.into(), u["rawInput"].clone()));
        Ok(())
    }
    fn verify_update(&self, u: &Value) -> Result<()> {
        ensure!(
            self.calls.iter().any(|(id, args)| u["toolCallId"] == *id
                && u.get("rawInput").is_none_or(|v| v == args)
                && u.get("name").is_none_or(|v| v == "call_mcp_tool"))
                && u["status"] != "completed",
            "unexpected native tool update"
        );
        Ok(())
    }
    fn finish(&self, p: &Prompt, reply: &Reply, counts: &Usage) -> Result<Vec<Event>> {
        let mut batch = vec![];
        for (index, (_, input)) in self.calls.iter().enumerate() {
            batch.extend(p.call(input, index)?);
        }
        reply.end_before_tool(&mut batch);
        batch.push(Event::Finish {
            reason: FinishReason::ToolCalls,
            usage: Some(counts.clone()),
        });
        Ok(batch)
    }
}
fn verify_agent(startup: &[u8]) -> Result<()> {
    let log = String::from_utf8_lossy(startup);
    ensure!(
        log.lines().any(|s| s
            .trim_end()
            .ends_with("Creating new cascade trajectory (agentScript=true)"))
            && !log.contains("agentScript=false")
            && !log.contains("not found, falling back to default"),
        "agy could not confirm the isolated agent; refusing to send the conversation"
    );
    Ok(())
}

// When agy compacts natively, the summary retains the visible user request
// but may keep only a filename for an embedded resource. Keep an anchor for
// the latest user instruction, never tool output, on high-pressure continuations.
pub(super) fn anchor(p: &Prompt, pressure: bool) -> String {
    let neutral = "Process the attached FutureOS transcript fragment.";
    if !pressure {
        return neutral.into();
    }
    let Some(text) = p
        .history
        .last()
        .filter(|v| v["role"] == "user")
        .and_then(|v| v["content"][0]["text"].as_str())
    else {
        return neutral.into();
    };
    let excerpt = if text.len() <= 6000 {
        text.to_owned()
    } else {
        format!(
            "{} … [excerpt] … {}",
            &text[..text.floor_char_boundary(2700)],
            &text[text.ceil_char_boundary(text.len() - 2700)..]
        )
    };
    format!(
        "{neutral} Latest user request (also in the transcript): {}",
        json!(excerpt)
    )
}

pub(super) struct Client {
    pipe: Pipe,
    pub child: super::owned::Owned,
    title_pending: bool,
    used: u64,
    _schemas: Option<Schemas>,
    generation: u64,
    model: String,
    capabilities: Value,
}
impl Client {
    pub async fn start(path: &Path, dir: &Path, agent: &str, id: &str, p: &Prompt) -> Result<Self> {
        // ACP silently falls back to the stock agent for an unrecognized name.
        // Its session/new reply omits agent identity. Check the positive startup
        // marker from this child (private, empty directory) before sending input.
        let log = dir.join("acp-start.log");
        let (_schemas, servers) = schemas(p).await?;
        let mut child = command(path, dir)
            .env("FUTURE_AGY_STAGE", super::stage::path(dir))
            .args([
                "acp",
                "--agent",
                agent,
                "--include-default-customizations=false",
            ])
            .arg("--log-file")
            .arg(&log)
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let mut pipe = Pipe {
            input: child.stdin.take().context("ACP input")?,
            lines: BufReader::new(child.stdout.take().context("ACP output")?),
            session: String::new(),
        };
        let hello = pipe
            .rpc(
                1,
                "initialize",
                json!({"protocolVersion":1,"clientCapabilities":{}}),
            )
            .await?;
        let caps = &hello["agentCapabilities"];
        ensure!(
            hello["protocolVersion"] == 1
                && caps["_meta"]["antigravity"]["turnUsage"] == true
                && (!p.tools_enabled() || caps["mcpCapabilities"]["http"] == true),
            "incompatible agy ACP capabilities"
        );
        let new = pipe
            .rpc(2, "session/new", json!({"cwd":dir,"mcpServers":servers}))
            .await?;
        ensure!(
            new["modes"]["currentModeId"] == "default"
                && new["models"]["availableModels"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|m| m["modelId"] == id)),
            "unexpected agy mode or unavailable model"
        );
        let startup = super::bounded(tokio::fs::File::open(&log).await?, 1024 * 1024).await?;
        verify_agent(&startup)?;
        pipe.session = new["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing session ID")?
            .into();
        let child = super::owned::Owned::new(child, path, &startup, &pipe.session)?;
        pipe.rpc(
            3,
            "session/set_model",
            json!({"sessionId":pipe.session,"modelId":id}),
        )
        .await?;
        Ok(Self {
            pipe,
            child,
            _schemas,
            title_pending: true,
            used: 0,
            generation: super::catalog::generation(),
            model: id.to_owned(),
            capabilities: caps["promptCapabilities"].clone(),
        })
    }
    pub async fn stage(&mut self, body: &str, turn: u64) -> Result<()> {
        let pipe = &mut self.pipe;
        let r = pipe
            .rpc(
                turn + 3,
                "session/prompt",
                json!({"sessionId":pipe.session,"prompt":[{"type":"text","text":body}]}),
            )
            .await?;
        ensure!(
            r["stopReason"] == "end_turn" && r.get("usage").is_none(),
            "agy did not confirm context staging without generation"
        );
        Ok(())
    }
    pub async fn turn(
        &mut self,
        p: &Prompt,
        input: &str,
        media: usize,
        turn: u64,
        out: &mut Output,
    ) -> Result<(Vec<Event>, String)> {
        for item in &p.images[media..] {
            let cap = match item["type"].as_str() {
                Some("audio") => "audio",
                Some("image") => "image",
                _ => "embeddedContext",
            };
            ensure!(
                self.capabilities[cap] == true,
                "unsupported agy attachment type"
            );
        }
        ensure!(
            self.capabilities["embeddedContext"] == true,
            "agy lacks embedded transcripts"
        );
        let pipe = &mut self.pipe;
        // ACP titles use the visible text and attachments. Never put the actual
        // transcript, tool arguments or file contents into the title text.
        let mut blocks = vec![
            json!({"type":"text","text":anchor(p,!self.title_pending && self.used>=128_000)}),
            json!({"type":"resource","resource":{"uri":format!("file:///futureos-{turn}.txt"),"mimeType":"text/plain","text":input}}),
        ];
        blocks.extend_from_slice(&p.images[media..]);
        let id = turn + 3;
        pipe.send(
            id,
            "session/prompt",
            json!({"sessionId":pipe.session,"prompt":blocks}),
        )
        .await?;
        let mut reply = Reply::default();
        let mut batch = Batch::default();
        let mut size = None;
        let mut updates = 0;
        let events = loop {
            let v = pipe.next(id).await?;
            if let Some(r) = v.get("result") {
                let mut counts = usage(&r["usage"])?;
                if let Some(size) = size {
                    super::catalog::observe(self.generation, &self.model, size);
                }
                if std::mem::take(&mut self.title_pending) {
                    counts.provider_metadata = Some(serde_json::Map::from_iter([(
                        "agy".into(),
                        json!({"titleUsageUnknown":true}),
                    )]));
                }
                if updates > 1 && self.used > 0 && self.used < counts.total_tokens as u64 {
                    // agy includes its internal summary call in turnUsage. This
                    // is a new cache baseline, not a full prefix hit.
                    counts
                        .provider_metadata
                        .get_or_insert_with(Default::default)
                        .entry("agy")
                        .or_insert_with(|| json!({}))["nativeCompaction"] = json!(true);
                    tracing::info!(used = self.used, "Antigravity compacted native context");
                }
                if !batch.calls.is_empty() {
                    ensure!(
                        r["stopReason"] == "cancelled",
                        "unconfirmed agy tool handoff"
                    );
                    break billed(&counts, batch.finish(p, &reply, &counts));
                }
                let reason = match r["stopReason"].as_str() {
                    Some("end_turn") => FinishReason::Stop,
                    Some("max_tokens") => FinishReason::Length,
                    _ => bail!("incomplete agy generation"),
                };
                break billed(&counts, reply.complete(p, reason, counts.clone()));
            }
            if v["method"] == "session/request_permission" {
                // session/cancel is already in flight. Do not grant native consent.
                batch.verify_update(&v["params"]["toolCall"])?;
                continue;
            }
            let u = &v["params"]["update"];
            match u["sessionUpdate"].as_str() {
                Some("agent_message_chunk") => {
                    let delta = u["content"]["text"]
                        .as_str()
                        .context("expected text chunk")?;
                    for e in reply.delta(delta, p.tools_enabled())? {
                        out.send(e).await?;
                    }
                }
                Some("tool_call") => {
                    batch.accept(u)?;
                    if batch.calls.len() == 1 {
                        let mut cancel=json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":pipe.session}}).to_string();
                        cancel.push('\n');
                        pipe.input.write_all(cancel.as_bytes()).await?;
                    }
                }
                Some("tool_call_update") => batch.verify_update(u)?,
                Some("usage_update") => {
                    if u["_meta"]["antigravity"]["turnUsage"].is_object() {
                        size = u["size"].as_u64();
                        updates += 1;
                        if let Some(used) = u["used"].as_u64() {
                            self.used = used;
                        }
                    }
                }
                Some(
                    "agent_thought_chunk"
                    | "available_commands_update"
                    | "config_option_update"
                    | "session_info_update",
                ) => (),
                _ => bail!("unexpected ACP event"),
            }
        };
        Ok((events, reply.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_this_process_to_load_the_custom_agent() {
        let marker = "Creating new cascade trajectory (agentScript=true)";
        assert!(verify_agent(
            format!(
                "config path invalid, falling back to default\nI000 server.go:1501] {marker}\n"
            )
            .as_bytes()
        )
        .is_ok());
        for bad in [
            "",
            "Creating new cascade trajectory (agentScript=false)",
            "Agent not found, falling back to default",
        ] {
            assert!(verify_agent(bad.as_bytes()).is_err());
        }
    }
    #[test]
    fn acp_uses_inclusive_total_not_stream_json_total() {
        let mut v = json!({"inputTokens":40,"cachedReadTokens":60,"cachedWriteTokens":0,"thoughtTokens":3,"outputTokens":8,"totalTokens":108});
        let u = usage(&v).unwrap();
        assert_eq!(
            (u.prompt_tokens, u.completion_tokens, u.total_tokens),
            (100, 8, 108)
        );
        v["totalTokens"] = json!(48);
        assert!(usage(&v).is_err());
        v["totalTokens"] = json!(108);
        v["thoughtTokens"] = json!(9);
        assert!(usage(&v).is_err());
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    #[test]
    fn cancelled_siblings_commit_as_one_validated_batch() {
        let (target, request) = super::super::tests::fixture();
        let prompt = Prompt::new(&target, &request).unwrap();
        let call = |index: usize, name: &str| {
            let args = json!({"ServerName":prompt.server,"ToolName":name,"Arguments":{"path":format!("{index}.txt")}});
            json!({"name":"call_mcp_tool","toolCallId":format!("call-{index}"),"args":args,"rawInput":args,"status":if index==0{"in_progress"}else{"failed"}})
        };
        let mut batch = Batch::default();
        let usage = Usage::default();
        let reply = Reply::default();
        for i in 0..3 {
            batch.accept(&call(i, "read")).unwrap();
        }
        assert!(batch.accept(&call(2, "read")).is_err());
        let events = batch.finish(&prompt, &reply, &usage).unwrap();
        for i in 0..3 {
            assert!(
                matches!(&events[i*2+1],Event::ToolInputEnd{index,arguments,..} if *index==i && arguments["path"]==format!("{i}.txt"))
            );
        }
        assert_eq!(events.len(), 7);
        batch.accept(&call(3, "write")).unwrap();
        let rejected = billed(&usage, batch.finish(&prompt, &reply, &usage));
        assert!(matches!(
            &rejected[..],
            [Event::Usage(_), Event::Error { .. }]
        ));
    }
}
