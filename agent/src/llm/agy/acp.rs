//! Native images and tool intents. The MCP endpoint only publishes schemas.
//! Never acknowledge or execute an operation in agy: on the first validated
//! tool event tear down the process and let the host's normal approval path run.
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
    async fn send(&mut self, id: u8, method: &str, params: Value) -> Result<()> {
        let mut line =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        Ok(())
    }
    async fn next(&mut self, id: u8) -> Result<Value> {
        let v = frame(&mut self.lines)
            .await?
            .context("agy ACP disconnected")?;
        ensure!(v["jsonrpc"] == "2.0", "invalid ACP message");
        if v.get("method").is_some() {
            // This client provides no filesystem, terminal or permission API.
            ensure!(
                v.get("id").is_none()
                    && v["method"] == "session/update"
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
    async fn rpc(&mut self, id: u8, method: &str, params: Value) -> Result<Value> {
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
fn tool_intent(u: &Value, p: &Prompt, reply: &Reply, counts: &Usage) -> Result<Vec<Event>> {
    ensure!(
        u["name"] == "call_mcp_tool"
            && u["rawInput"] == u["args"]
            && matches!(u["status"].as_str(), Some("in_progress" | "pending")),
        "unexpected native operation"
    );
    let mut batch = p.call(&u["rawInput"])?;
    reply.end_before_tool(&mut batch);
    batch.push(Event::Finish {
        reason: FinishReason::ToolCalls,
        usage: Some(counts.clone()),
    });
    Ok(batch)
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

pub(super) async fn run(
    path: &Path,
    dir: &Path,
    agent: &str,
    id: &str,
    p: &Prompt,
    out: &mut Output,
) -> Result<()> {
    // ACP silently falls back to the stock agent for an unrecognized name.
    // Its session/new reply omits agent identity. Check the positive startup
    // marker from this child (private, empty directory) before sending input.
    let log = dir.join("acp-start.log");
    let (_schemas, servers) = schemas(p).await?;
    let mut child = command(path, dir)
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
            && (p.images.is_empty() || caps["promptCapabilities"]["image"] == true)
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
    pipe.rpc(
        3,
        "session/set_model",
        json!({"sessionId":pipe.session,"modelId":id}),
    )
    .await?;
    let mut blocks = vec![json!({"type":"text","text":p.input})];
    blocks.extend_from_slice(&p.images);
    pipe.send(
        4,
        "session/prompt",
        json!({"sessionId":pipe.session,"prompt":blocks}),
    )
    .await?;
    let mut reply = Reply::default();
    let mut counts = None;
    let events = loop {
        let v = pipe.next(4).await?;
        if let Some(r) = v.get("result") {
            let reason = match r["stopReason"].as_str() {
                Some("end_turn") => FinishReason::Stop,
                Some("max_tokens") => FinishReason::Length,
                _ => bail!("incomplete agy generation"),
            };
            let counts = usage(&r["usage"])?;
            break billed(&counts, reply.complete(p, reason, counts.clone()));
        }
        let u = &v["params"]["update"];
        match u["sessionUpdate"].as_str() {
            Some("usage_update") => {
                let data = &u["_meta"]["antigravity"]["turnUsage"];
                if !data.is_null() {
                    counts = Some(usage(data)?);
                }
            }
            Some("agent_message_chunk") => {
                let delta = u["content"]["text"]
                    .as_str()
                    .context("expected text chunk")?;
                for e in reply.delta(delta, p.tools_enabled())? {
                    out.send(e).await?;
                }
            }
            Some("tool_call") => {
                let counts = counts.context("missing tool usage")?;
                break billed(&counts, tool_intent(u, p, &reply, &counts));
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
    drop(pipe);
    child.kill().await?;
    for e in events {
        out.send(e).await?;
    }
    Ok(())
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
