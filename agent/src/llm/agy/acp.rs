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

// The global --settings option isn't reliable for ACP in 1.6.3. Refuse
// approval for credit overages, including reuse after a live settings edit.
// Inspect only this public preference, never CLI auth files or environment keys.
pub(super) fn check_credits(path: &Path) -> Result<()> {
    use std::io::Read;
    const INVALID: &str = "cannot verify agy Use AI Credits; check Antigravity CLI settings before using tools or media";
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        // The CLI schema defaults this switch to off.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => bail!(INVALID),
    };
    const LIMIT: u64 = 1024 * 1024;
    ensure!(meta.is_file() && meta.len() <= LIMIT, INVALID);
    let mut bytes = vec![];
    std::fs::File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(bytes.len() as u64 <= LIMIT, INVALID);
    #[derive(serde::Deserialize)]
    struct Preferences {
        #[serde(default, rename = "useG1Credits")]
        credits: bool,
        #[serde(flatten)]
        rest: std::collections::HashMap<String, serde::de::IgnoredAny>,
    }
    let prefs: Preferences =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(
        !prefs
            .rest
            .keys()
            .any(|k| k.eq_ignore_ascii_case("useG1Credits")),
        INVALID
    );
    ensure!(!prefs.credits, "agy Use AI Credits is enabled; turn it off in agy /config before using tools or media to avoid spending credits beyond your plan");
    Ok(())
}

// ACP limits refer to the original files, not base64 or the conversation lifetime.
pub(super) const FILE_LIMIT: usize = 20 * 1024 * 1024;
pub(super) const PROMPT_LIMIT: usize = 30 * 1024 * 1024;
fn decoded_size(data: &str) -> Result<usize> {
    ensure!(
        data.len() <= FILE_LIMIT.div_ceil(3) * 4,
        "agy attachment exceeds 20 MiB"
    );
    let size = STANDARD
        .decode(data)
        .context("invalid agy media encoding")?
        .len();
    ensure!(size != 0, "empty agy attachment");
    ensure!(size <= FILE_LIMIT, "agy attachment exceeds 20 MiB");
    Ok(size)
}

pub(super) fn check_prompt(sizes: &[usize]) -> Result<()> {
    let mut remaining = PROMPT_LIMIT;
    for size in sizes {
        remaining = remaining.checked_sub(*size).context("agy inline attachments exceed 30 MiB per prompt; split the attachments or remove older media before rebuilding")?;
    }
    Ok(())
}

pub(super) fn pdf(bytes: &[u8], index: usize, sizes: &mut Vec<usize>) -> Result<Value> {
    ensure!(bytes.len() <= FILE_LIMIT, "agy PDF exceeds 20 MiB");
    ensure!(bytes.starts_with(b"%PDF-"), "invalid agy PDF snapshot");
    sizes.push(bytes.len());
    Ok(json!({"type":"resource","resource":{
        "uri":format!("file:///futureos-{index}.pdf"),"mimeType":"application/pdf",
        "blob":STANDARD.encode(bytes)
    }}))
}

pub(super) fn image(url: &str, sizes: &mut Vec<usize>) -> Result<Value> {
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
    sizes.push(decoded_size(data)?);
    Ok(json!({"type":"image","mimeType":mime,"data":data}))
}

pub(super) fn media(url: &str, audio: bool, index: usize, sizes: &mut Vec<usize>) -> Result<Value> {
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .context("agy needs a local media snapshot")?;
    sizes.push(decoded_size(data)?);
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

pub(super) struct Pipe {
    active: bool,
    input: ChildStdin,
    lines: BufReader<ChildStdout>,
    session: String,
}
impl Pipe {
    pub(super) async fn close(mut self) -> Result<()> {
        if self.active {
            let mut cancel = serde_json::to_vec(
                &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.session}}),
            )?;
            cancel.push(b'\n');
            self.input.write_all(&cancel).await?;
        }
        // A late turn result is possible while cancelling. Never answer permission requests.
        let id = u32::MAX as u64;
        self.send(id, "session/close", json!({"sessionId":self.session}))
            .await?;
        while let Some(v) = frame(&mut self.lines).await? {
            if v["id"] == id && v.get("method").is_none() {
                ensure!(
                    v["jsonrpc"] == "2.0" && v["result"].is_object() && v.get("error").is_none(),
                    "agy close rejected"
                );
                return Ok(());
            }
        }
        bail!("agy disconnected before session/close")
    }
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

// Only the public text block in an ACP thought notification is displayable.
// Never deserialize provider steps, signatures or _meta into the reply/history.
#[derive(Default)]
struct Summary {
    id: Option<String>,
    bytes: usize,
}
impl Summary {
    fn update(&mut self, update: &Value) -> Result<Vec<Event>> {
        let content = &update["content"];
        if update["sessionUpdate"] != "agent_thought_chunk" || content["type"] != "text" {
            return Ok(vec![]);
        }
        let Some(text) = content["text"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(vec![]);
        };
        self.bytes += text.len();
        ensure!(self.bytes <= super::MAX_FRAME, "agy summary too long");
        let mut events = vec![];
        let id = self.id.get_or_insert_with(|| {
            let id = crate::utils::generate_id();
            events.push(Event::ReasoningStart { id: id.clone() });
            id
        });
        events.push(Event::ReasoningDelta {
            id: id.clone(),
            text: text.into(),
        });
        Ok(events)
    }
    fn end(&mut self) -> Option<Event> {
        self.id.take().map(|id| Event::ReasoningEnd {
            id,
            provider_metadata: Default::default(),
        })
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

// Multiple updates can also be ordinary tool planning. Only report a native
// summary when active context actually shrank from the preceding turn.
fn compacted(previous: u64, current: Option<u64>, total: i64, updates: usize) -> bool {
    updates > 1 && current.is_some_and(|used| used > 0 && used < previous && used < total as u64)
}

fn config_option<'a>(options: &'a Value, id: &str) -> Option<&'a Value> {
    options
        .as_array()?
        .iter()
        .find(|option| option["id"] == id && option["type"] == "select")
}

fn config_values<'a>(options: &'a Value, id: &str) -> Option<Vec<&'a str>> {
    config_option(options, id)?
        .get("options")?
        .as_array()?
        .iter()
        .map(|option| option["value"].as_str())
        .collect()
}

fn current_config<'a>(options: &'a Value, id: &str) -> Option<&'a str> {
    config_option(options, id)?.get("currentValue")?.as_str()
}

enum Selection {
    /// ACP exposes model and thought_level as separate select config options.
    Config { level: Option<String> },
    /// Older ACP only exposes combined model IDs through set_model.
    Combined { model_id: String },
}

fn selection(new: &Value, id: &str, effort: Option<&str>) -> Result<Selection> {
    let options = &new["configOptions"];
    if let Some(models) = config_values(options, "model") {
        ensure!(models.contains(&id), "unavailable agy model");
        if let Some(level) = effort {
            let levels = config_values(options, "thought_level")
                .context("agy does not expose a thinking level selector")?;
            ensure!(levels.contains(&level), "unavailable agy thinking level");
        }
        return Ok(Selection::Config {
            level: effort.map(str::to_owned),
        });
    }
    let available: Vec<&str> = new["models"]["availableModels"]
        .as_array()
        .map(|rows| rows.iter().filter_map(|m| m["modelId"].as_str()).collect())
        .unwrap_or_default();
    let combined = if let Some(level) = effort {
        let variant = format!("{id}-{level}");
        if available.contains(&variant.as_str()) {
            variant
        } else {
            ensure!(available.contains(&id), "unavailable agy model");
            id.to_owned()
        }
    } else {
        let high = format!("{id}-high");
        let current = new["models"]["currentModelId"].as_str().unwrap_or_default();
        if available.contains(&high.as_str()) {
            high
        } else if available.contains(&id) {
            id.to_owned()
        } else if crate::llm::agy::split_variant(current).is_some_and(|(base, _)| base == id) {
            current.to_owned()
        } else {
            available
                .iter()
                .find(|model| {
                    crate::llm::agy::split_variant(model).is_some_and(|(base, _)| base == id)
                })
                .map(|model| (*model).to_owned())
                .context("unavailable agy model")?
        }
    };
    Ok(Selection::Combined { model_id: combined })
}

pub(super) struct Client {
    pub child: super::owned::Owned,
    title_pending: bool,
    used: u64,
    _schemas: Option<Schemas>,
    generation: u64,
    model: String,
    capabilities: Value,
}
impl Client {
    pub async fn start(
        path: &Path,
        dir: &Path,
        agent: &str,
        id: &str,
        effort: Option<&str>,
        p: &Prompt,
    ) -> Result<Self> {
        // ACP silently falls back to the stock agent for an unrecognized name.
        // Its session/new reply omits agent identity. Check the positive startup
        // marker from this child (private, empty directory) before sending input.
        let log = dir.join("acp-start.log");
        let (_schemas, servers) = schemas(p).await?;
        let mut child = command(path, dir)
            .env("FUTURE_AGY_STAGE", super::stage::path(dir))
            .args([
                "--settings",
                r#"{"useG1Credits":false}"#,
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
            active: false,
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
            new["modes"]["currentModeId"] == "default",
            "unexpected agy mode"
        );
        let choice = selection(&new, id, effort)?;
        let startup = super::bounded(tokio::fs::File::open(&log).await?, 1024 * 1024).await?;
        verify_agent(&startup)?;
        pipe.session = new["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing session ID")?
            .into();
        let mut child = super::owned::Owned::new(child, path, &startup, &pipe.session)?;
        child.supports_close = caps["sessionCapabilities"]["close"].is_object()
            || caps["session_capabilities"]["close"].is_object();
        child.pipe = Some(pipe);
        let pipe = child.pipe.as_mut().context("missing ACP pipe")?;
        match choice {
            Selection::Config { level } => {
                let r = pipe
                    .rpc(
                        3,
                        "session/set_config_option",
                        json!({"sessionId":pipe.session,"configId":"model","value":id}),
                    )
                    .await?;
                ensure!(
                    current_config(&r["configOptions"], "model") == Some(id),
                    "agy did not select the requested model"
                );
                if let Some(level) = level {
                    let r = pipe
                        .rpc(
                            4,
                            "session/set_config_option",
                            json!({"sessionId":pipe.session,"configId":"thought_level","value":level}),
                        )
                        .await?;
                    ensure!(
                        current_config(&r["configOptions"], "thought_level")
                            == Some(level.as_str()),
                        "agy did not select the requested thinking level"
                    );
                }
            }
            Selection::Combined { model_id } => {
                pipe.rpc(
                    3,
                    "session/set_model",
                    json!({"sessionId":pipe.session,"modelId":model_id}),
                )
                .await?;
            }
        }
        Ok(Self {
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
        let pipe = self.child.pipe.as_mut().context("missing ACP pipe")?;
        pipe.active = true;
        let r = pipe
            .rpc(
                turn + 4,
                "session/prompt",
                json!({"sessionId":pipe.session,"prompt":[{"type":"text","text":body}]}),
            )
            .await?;
        pipe.active = false;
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
            // session::run must first stage a data-free control prompt, as the
            // first ACP submission can be mirrored to a native title model.
            ensure!(
                turn > 1 || item["resource"]["mimeType"] != "application/pdf",
                "refusing to send a PDF in a title-generating prompt"
            );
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
        let pipe = self.child.pipe.as_mut().context("missing ACP pipe")?;
        pipe.active = true;
        // ACP titles use the visible text and attachments. Never put the actual
        // transcript, tool arguments or file contents into the title text.
        let mut blocks = vec![
            json!({"type":"text","text":anchor(p,!self.title_pending && self.used>=128_000)}),
            json!({"type":"resource","resource":{"uri":format!("file:///futureos-{turn}.txt"),"mimeType":"text/plain","text":input}}),
        ];
        blocks.extend_from_slice(&p.images[media..]);
        let id = turn + 4;
        pipe.send(
            id,
            "session/prompt",
            json!({"sessionId":pipe.session,"prompt":blocks}),
        )
        .await?;
        let mut reply = Reply::default();
        let mut summary = Summary::default();
        let mut batch = Batch::default();
        let mut size = None;
        let previous_used = self.used;
        let mut current_used = None;
        let mut updates = 0;
        let mut executor_error = None;
        let events = loop {
            let v = pipe.next(id).await?;
            if let Some(r) = v.get("result") {
                pipe.active = false;
                if let Some(end) = summary.end() {
                    out.send(end).await?;
                }
                if let Some(message) = executor_error {
                    // The CLI sometimes sends an executor failure as a text
                    // update and then an empty end_turn, not a JSON-RPC error.
                    if !r["usage"].is_object() {
                        bail!("{message}");
                    }
                }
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
                // Native active occupancy is not cumulative input, nor a
                // guarantee of where native compaction will start.
                if let (Some(window), Some(used)) = (size, current_used) {
                    if (4096..=16_777_216).contains(&window) && used <= window {
                        let info = counts
                            .provider_metadata
                            .get_or_insert_with(Default::default)
                            .entry("agy")
                            .or_insert_with(|| json!({}));
                        info["contextWindow"] = json!(window);
                        info["contextUsed"] = json!(used);
                    }
                }
                if compacted(previous_used, current_used, counts.total_tokens, updates) {
                    // agy includes its internal summary call in turnUsage. This
                    // is a new cache baseline, not a full prefix hit.
                    counts
                        .provider_metadata
                        .get_or_insert_with(Default::default)
                        .entry("agy")
                        .or_insert_with(|| json!({}))["nativeCompaction"] = json!(true);
                    tracing::info!(used = self.used, "Antigravity compacted native context");
                }
                if let Some(message) = executor_error {
                    break billed(&counts, Err(anyhow::anyhow!("{message}")));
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
                Some("agent_thought_chunk") => {
                    if executor_error.is_none() && batch.calls.is_empty() {
                        for event in summary.update(u)? {
                            out.send(event).await?;
                        }
                    }
                }
                Some("agent_message_chunk") => {
                    if let Some(end) = summary.end() {
                        out.send(end).await?;
                    }
                    ensure!(u["content"]["type"] == "text", "expected ACP text block");
                    let delta = u["content"]["text"]
                        .as_str()
                        .context("expected text chunk")?;
                    if delta.trim_start().starts_with("⚠ agent executor error:") {
                        executor_error = Some(super::protocol::diagnostic(&json!({"error":delta})));
                    }
                    if executor_error.is_some() {
                        continue;
                    }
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
                        current_used = u["used"].as_u64();
                        if let Some(used) = current_used {
                            self.used = used;
                        }
                    }
                }
                Some(
                    "available_commands_update" | "config_option_update" | "session_info_update",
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
    fn summary_only_streams_public_acp_text_on_a_separate_id() {
        let mut summary = Summary::default();
        for content in [
            json!({"type":"reasoning","text":"private"}),
            json!({"type":"text","signature":"private"}),
            json!({"type":"text","text":""}),
            json!({"text":"private"}),
        ] {
            let update = json!({"sessionUpdate":"agent_thought_chunk", "content":content});
            assert!(summary.update(&update).unwrap().is_empty());
        }
        assert!(summary.end().is_none());
        let chunk = |text: &str| {
            json!({"sessionUpdate":"agent_thought_chunk",
            "content":{"type":"text","text":text,"thoughtSignature":"private","_meta":{"text":"private"}},
            "_meta":{"antigravity":{"reasoning":"private"}}})
        };
        let first = summary.update(&chunk("Checking")).unwrap();
        let [Event::ReasoningStart { id }, Event::ReasoningDelta { id: other, text }] =
            first.as_slice()
        else {
            panic!()
        };
        assert_eq!(id, other);
        assert_eq!(text, "Checking");
        assert!(
            matches!(summary.update(&chunk(" limits")).unwrap().as_slice(),
            [Event::ReasoningDelta{id: next,text}] if next==id && text==" limits")
        );
        assert!(
            matches!(summary.end(),Some(Event::ReasoningEnd{id:end,provider_metadata}) if end==*id && provider_metadata.is_empty())
        );
        assert!(summary.end().is_none());
        let mut reply = Reply::default();
        assert!(matches!(reply.delta("answer",false).unwrap().as_slice(),
            [Event::TextStart{id: answer},Event::TextDelta{..}] if answer!=id));
        assert_eq!(reply.text, "answer");
    }
    #[test]
    fn selects_split_model_and_level_options_or_legacy_variants() {
        let new = json!({
            "models":{
                "availableModels":[{"modelId":"gemini-helium-high"},{"modelId":"gemini-helium-low"}],
                "currentModelId":"gemini-helium-high"
            },
            "configOptions":[
                {"id":"model","type":"select","currentValue":"gemini-helium",
                 "options":[{"value":"gemini-helium"},{"value":"gemini-4-hydrogen"}]},
                {"id":"thought_level","type":"select","currentValue":"high",
                 "options":[{"value":"low"},{"value":"high"}]}
            ]
        });
        let config = selection(&new, "gemini-helium", Some("low")).unwrap();
        assert!(matches!(config, Selection::Config { level: Some(level) } if level == "low"));
        assert!(selection(&new, "gemini-helium", Some("xhigh")).is_err());
        assert!(selection(&new, "gemini-4-carbon", None).is_err());
        let default = selection(&new, "gemini-helium", None).unwrap();
        assert!(matches!(default, Selection::Config { level: None }));

        let old = json!({
            "models":{
                "availableModels":[{"modelId":"gemini-helium-high"},{"modelId":"gemini-helium-low"}],
                "currentModelId":"gemini-helium-high"
            }
        });
        let high = selection(&old, "gemini-helium", None).unwrap();
        assert!(
            matches!(high, Selection::Combined { model_id } if model_id == "gemini-helium-high")
        );
        let low = selection(&old, "gemini-helium", Some("low")).unwrap();
        assert!(matches!(low, Selection::Combined { model_id } if model_id == "gemini-helium-low"));
        assert!(selection(&old, "gemini-helium", Some("medium")).is_err());
        assert!(selection(&old, "gemini-4-hydrogen", None).is_err());
    }

    #[test]
    fn credits_default_off_and_recheck_fail_closed_without_echoing_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        check_credits(&file).unwrap();
        for body in [r#"{}"#, r#"{"useG1Credits":false,"other":["ignored"]}"#] {
            std::fs::write(&file, body).unwrap();
            check_credits(&file).unwrap();
        }
        for body in [
            r#"{"useG1Credits":true}"#,
            r#"{"useG1Credits":null}"#,
            r#"{"UseG1Credits":true}"#,
            r#"{"useG1Credits":true,"useG1Credits":false}"#,
            r#"{"useG1Credits":"private"}"#,
            "not json",
        ] {
            std::fs::write(&file, body).unwrap();
            assert!(!check_credits(&file)
                .unwrap_err()
                .to_string()
                .contains("private"));
        }
    }
    #[test]
    fn raw_limits_apply_to_new_media_only_and_include_base64_padding() {
        let mib = 1024 * 1024;
        let mut data = vec![0; 20 * mib];
        assert_eq!(decoded_size(&STANDARD.encode(&data)).unwrap(), FILE_LIMIT);
        data.push(0); // Same encoded length as exactly 20 MiB.
        assert!(decoded_size(&STANDARD.encode(data)).is_err());
        let sizes = [FILE_LIMIT, FILE_LIMIT, 10 * mib, 1];
        assert!(check_prompt(&sizes[1..3]).is_ok());
        assert!(check_prompt(&sizes[..3]).is_err());
        assert!(check_prompt(&sizes[1..]).is_err());
    }
    #[test]
    fn multiple_native_planning_steps_are_not_a_summary() {
        assert!(!compacted(0, Some(1925), 3731, 2));
        assert!(!compacted(1925, Some(2490), 4857, 2));
        assert!(!compacted(260008, None, 2016, 2));
        assert!(!compacted(260008, Some(1008), 1008, 1));
        assert!(compacted(260008, Some(1008), 2016, 2));
    }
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
