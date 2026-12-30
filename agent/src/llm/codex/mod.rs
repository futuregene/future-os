//! Local Codex app-server transport. FutureOS owns the transcript and all tool
//! execution. Only resume a live thread for an exact extension of that session.
mod continuation;
tokio::task_local! { pub(crate) static SESSION: String; }
mod discovery;
pub(crate) use discovery::{discover, Status};
mod events;
#[cfg(test)]
mod tests;

use super::schema::{ModelRequest, ModelStreamEvent, ResolvedModelTarget};
use crate::models::{CodexWindow, Model};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;

pub(crate) const PROVIDER: &str = "codex-cli";
pub(crate) const ENDPOINT: &str = "stdio://codex";

// Only used when neither model/list nor the matching CLI cache supplies the field.
const GPT_FALLBACK: CodexWindow = CodexWindow {
    raw: 872_000,
    percent: 95,
    explicit: false,
};

impl CodexWindow {
    fn effective(self) -> i32 {
        (i64::from(self.raw) * i64::from(self.percent) / 100) as i32
    }

    fn thread_window(self, effective: i32) -> i64 {
        let window = if self.percent > 0 { self } else { GPT_FALLBACK };
        // Keep the exact advertised size even if the discount rounded down.
        if effective <= 0 || effective == window.effective() {
            return i64::from(window.raw);
        }
        // Round an effective override up to avoid a second discount.
        let pct = i64::from(window.percent);
        (i64::from(effective) * 100 + pct - 1) / pct
    }
}

fn idle_timeout_error(secs: u64) -> anyhow::Error {
    anyhow::anyhow!(
        "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for {secs} seconds; kind=codex_app_server"
    )
}

pub(crate) fn default_limits(model_id: &str) -> (i32, i32) {
    if model_id.starts_with("gpt-") {
        (GPT_FALLBACK.effective(), crate::models::MAX_OUTPUT_TOKENS)
    } else {
        (128_000, 0)
    }
}

fn executable() -> Option<PathBuf> {
    let name = if cfg!(windows) { "codex.exe" } else { "codex" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| p.is_file());
    #[cfg(target_os = "macos")]
    let found = found.or_else(|| {
        [
            "/opt/homebrew/bin/codex",
            "/usr/local/bin/codex",
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        ].into_iter().map(PathBuf::from).find(|p| p.is_file())
    });
    found
}

#[derive(Debug, thiserror::Error)]
#[error("Codex authentication required; run codex login on the host")]
struct LoginRequired;

#[derive(Debug, thiserror::Error)]
#[error("Codex {method} timed out")]
struct RpcTimeout {
    method: String,
}

#[derive(Debug, thiserror::Error)]
#[error("Codex workspace routing discovery timed out")]
struct RoutingTimeout;

fn needs_login(error: &Value) -> bool {
    let code = &error["code"];
    let msg = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    code == 401
        || error["data"]["statusCode"] == 401
        || error["data"]["status"] == 401
        || error["data"]["httpStatusCode"] == 401
        || [
            "not logged in",
            "authentication required",
            "please log in",
            "please sign in",
            "token expired",
            "token has expired",
            "invalid_grant",
            "401 unauthorized",
            "unauthorized: 401",
        ]
        .iter()
        .any(|s| msg.contains(s))
}

fn account_available(v: &Value) -> bool {
    v["requiresOpenaiAuth"] == false || v["account"]["type"].as_str().is_some_and(|s| !s.is_empty())
}

struct Server {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    seq: u64,
    version: Option<String>,
}

impl Server {
    async fn connect(binary: PathBuf) -> Result<Self> {
        Self::connect_with_budget(binary, Duration::from_secs(30)).await
    }

    async fn connect_with_budget(binary: PathBuf, budget: Duration) -> Result<Self> {
        let mut cmd = Command::new(binary);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd
            .arg("app-server")
            .current_dir(crate::utils::home_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("starting codex app-server")?;
        let stderr = child.stderr.take().context("Codex stderr")?;
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(stderr = %line, "Codex app-server stderr");
            }
        });
        let mut server = Self {
            input: child.stdin.take().context("Codex stdin")?,
            output: BufReader::new(child.stdout.take().context("Codex stdout")?).lines(),
            _child: child,
            seq: 0,
            version: None,
        };
        let handshake = server.call(
            "initialize",
            json!({
                "clientInfo":{"name":"future_os","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true}
            }),
        );
        let hello = timeout(budget, handshake)
            .await
            .unwrap_or_else(|_| Err(RpcTimeout { method: "initialize".into() }.into()))
            .inspect_err(|error| {
                if error.is::<RpcTimeout>() {
                    tracing::warn!(pid = ?server._child.id(), ?budget, "Codex app-server did not answer initialize before the local startup deadline");
                }
            })?;
        server.version = discovery::version(&hello);
        server
            .send(json!({"method":"initialized","params":{}}))
            .await?;
        Ok(server)
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        timeout(Duration::from_secs(30), self.input.write_all(&bytes))
            .await
            .context("timed out writing to Codex")??;
        Ok(())
    }

    async fn next(&mut self) -> Result<Value> {
        let idle = super::llm_idle_timeout_secs();
        let line = timeout(Duration::from_secs(idle), self.output.next_line())
            .await
            .map_err(|_| idle_timeout_error(idle))??
            .context("Codex app-server closed its stream")?;
        Ok(serde_json::from_str(&line)?)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.call_with(method, params, |frame| {
            ensure!(
                frame.get("id").is_none(),
                "unexpected Codex request during {method}"
            );
            Ok(())
        })
        .await
    }

    async fn call_with(
        &mut self,
        method: &str,
        params: Value,
        mut on_event: impl FnMut(Value) -> Result<()>,
    ) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        self.seq += 1;
        self.send(json!({"method":method,"params":params,"id":self.seq}))
            .await?;
        let expired = || RpcTimeout {
            method: method.into(),
        };
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Err(expired().into());
            }
            let frame = tokio::time::timeout_at(deadline, self.next())
                .await
                .map_err(|_| expired())??;
            if frame.get("method").is_some() {
                on_event(frame)?;
                continue;
            }
            ensure!(
                frame["id"] == self.seq,
                "unexpected Codex response to {method}"
            );
            if let Some(error) = frame.get("error") {
                if matches!(method, "account/read" | "model/list" | "thread/start")
                    && needs_login(error)
                {
                    return Err(LoginRequired.into());
                }
                if method == "account/read" {
                    if error["message"].as_str().is_some_and(|message| {
                        message
                            .to_ascii_lowercase()
                            .contains("workspace routing discovery timed out")
                    }) {
                        return Err(RoutingTimeout.into());
                    }
                    bail!("Codex account check failed");
                }
                bail!(
                    "Codex {method}: {}",
                    error["message"].as_str().unwrap_or("request failed")
                );
            }
            return frame.get("result").cloned().context("missing Codex result");
        }
    }

    async fn models(&mut self) -> Result<Vec<Model>> {
        let cache = match self.version.as_deref() {
            Some(v) => discovery::cached_windows(v).await.unwrap_or_default(),
            None => Default::default(),
        };
        let mut models = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let page = self.call("model/list", json!({"cursor":cursor})).await?;
            let page_models = page["data"]
                .as_array()
                .context("missing Codex model list")?
                .iter()
                .filter_map(|row| {
                    let m = model_with_cache(row, &cache)?;
                    Some((row["isDefault"] == true, m))
                });
            for (default, entry) in page_models {
                if default {
                    models.insert(0, entry);
                } else {
                    models.push(entry);
                }
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                return Ok(models);
            }
        }
    }
}

#[cfg(test)]
fn model(row: &Value) -> Option<Model> {
    model_with_cache(row, &Default::default())
}

fn model_with_cache(row: &Value, cache: &discovery::Windows) -> Option<Model> {
    let id = row["model"].as_str()?.trim();
    if id.is_empty() || row["hidden"] == true {
        return None;
    }
    let mut levels = Vec::new();
    for option in row["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(level) = option["reasoningEffort"].as_str() {
            if !matches!(level, "" | "default") && !levels.iter().any(|l| l == level) {
                levels.push(level.to_owned());
            }
        }
    }
    let default = row["defaultReasoningEffort"]
        .as_str()
        .filter(|v| levels.iter().any(|l| l == v));
    let mut input = vec!["text".into()];
    if let Some(modalities) = row["inputModalities"].as_array() {
        for kind in ["image", "audio"] {
            if modalities.iter().any(|m| m == kind) {
                input.push(kind.into());
            }
        }
    }
    let (fallback, max_tokens) = default_limits(id);
    let cached = cache.get(id).copied().unwrap_or_default();
    let codex_window = discovery::window(row, id, cached);
    Some(Model {
        id: id.into(),
        name: format!(
            "Codex · {}",
            row["displayName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
        ),
        provider: PROVIDER.into(),
        cost: crate::models::gpt::standard(id).unwrap_or_default(),
        api: "openai-responses".into(),
        base_url: ENDPOINT.into(),
        reasoning: !levels.is_empty(),
        thinking_levels: levels,
        default_thinking_level: default.map(str::to_owned),
        input,
        output: vec!["text".into()],
        context_window: codex_window.map_or(fallback, CodexWindow::effective),
        codex_window: codex_window.unwrap_or_default(),
        declared_input_limit: row["maxInputTokens"].as_u64().filter(|n| *n > 0),
        declared_output_limit: row["maxOutputTokens"]
            .as_u64()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n > 0),
        supports_image_detail_original: row["supportsImageDetailOriginal"]
            .as_bool()
            .or(cached.original_image)
            .unwrap_or(false),
        max_tokens,
        ..Default::default()
    })
}

mod runtime;

// Both RPC control tests and transport tests touch the process-wide lease pool.
#[cfg(test)]
pub(crate) static TEST_POOL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) fn runtime_generation() -> u64 {
    runtime::generation()
}

pub(super) fn forget(session: &str) {
    runtime::forget(session);
}

pub(crate) fn reset_runtime() {
    runtime::reset();
}

pub(super) fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> ReceiverStream<ModelStreamEvent> {
    let (tx, rx) = mpsc::channel(64);
    let work = crate::service::work::process_child_work();
    let generation = runtime::generation();
    let session = SESSION.try_with(Clone::clone).unwrap_or_default();
    tokio::spawn(async move {
        let _work = work;
        tokio::select! {
            biased;
            _ = tx.closed() => {} // Cancellation drops the exclusively leased child.
            result = run(&target, &request, &tx, generation, session) => if let Err(error) = result {
                let message = if error.downcast_ref::<RpcTimeout>().is_some_and(|e| e.method == "initialize") {
                    "The local app-server did not finish starting. No model request was sent. Please retry.".to_owned()
                } else {
                    format!("{error:#}")
                };
                let message = if message.starts_with('[') {
                    message
                } else {
                    format!("Codex: {message}")
                };
                let _ = timeout(Duration::from_secs(30), tx.send(ModelStreamEvent::Error { message })).await;
            }
        }
    });
    ReceiverStream::new(rx)
}

async fn run(
    target: &ResolvedModelTarget,
    request: &ModelRequest,
    tx: &mpsc::Sender<ModelStreamEvent>,
    generation: u64,
    session: String,
) -> Result<()> {
    let mut history = Vec::new();
    let detail = if target.capabilities.original_image {
        "original"
    } else {
        "auto"
    };
    for message in &request.messages {
        if !continuation::lower_view_images(message, &mut history, detail)? {
            super::adapters::openai_responses::lower_message_with_detail(
                message,
                &mut history,
                detail,
            )?;
        }
    }
    // Reasoning metadata from a different account/provider is not portable.
    history.retain(|item| item["type"] != "reasoning");
    let params = thread_params(target, request)?;
    let binary = executable().context("install Codex CLI on the host and run codex login")?;
    let effort = &target.generation.thinking_level;
    let mut lease = runtime::acquire(binary.clone(), generation, session.clone()).await?;
    if let Some(previous) = lease.continuation.take() {
        if let Some((resume, prefix)) = previous.resume(&params, effort, &history, request) {
            lease.prefix = Some(prefix);
            lease.resumed = true;
            return match resume {
                continuation::Resume::Answer(answers) => {
                    // The dynamic requests are still pending on this exact turn.
                    for answer in answers {
                        lease.server.send(answer).await?;
                    }
                    lease
                        .infer(
                            &previous.thread,
                            runtime::Start::Continue(previous.turn),
                            request,
                            tx,
                        )
                        .await
                }
                continuation::Resume::Inject(skip) => {
                    lease
                        .inject(
                            &previous.thread,
                            history.split_off(skip),
                            effort,
                            request,
                            tx,
                        )
                        .await
                }
            };
        }
        drop(lease);
        lease = runtime::fresh(binary, generation, session).await?;
    }
    if !lease.session.is_empty() {
        lease.prefix = Some(continuation::Prefix::new(&params, effort, &history));
    }
    let started = lease.server.call("thread/start", params).await?;
    ensure!(
        started["isolatedDynamicTools"] == true,
        "update Codex CLI: isolated dynamic tools are required"
    );
    ensure!(
        started["model"] == target.model_id,
        "Codex did not select {}",
        target.model_id
    );
    ensure!(
        started["thread"]["ephemeral"] == true,
        "Codex did not create an ephemeral thread"
    );
    let thread = started["thread"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("missing Codex thread ID")?;
    lease.check_thread(thread)?;
    lease.tier = started["serviceTier"].as_str().map(str::to_owned);
    lease.effort = if matches!(effort.as_str(), "" | "default") {
        started["reasoningEffort"].as_str().map(str::to_owned)
    } else {
        Some(effort.clone())
    };
    lease.inject(thread, history, effort, request, tx).await
}

fn is_view_observation(message: &crate::types::AgentMessage) -> bool {
    message.role == "user"
        && message
            .metadata
            .as_ref()
            .is_some_and(|meta| meta.contains_key("viewImage"))
}

fn has_video_attachment(request: &ModelRequest) -> bool {
    request
        .messages
        .iter()
        .rev()
        // A sampled frame is a tool observation, not a new user turn. Dropping
        // the video instructions here would invalidate the pending tool reply.
        .find(|m| m.role == "user" && !is_view_observation(m))
        .and_then(|m| m.metadata.as_ref()?.get("attachments")?.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                let kind = item["kind"].as_str().unwrap_or("file");
                crate::utils::attachment_media_kind(kind, item["path"].as_str().unwrap_or_default())
                    == "video"
            })
        })
}

fn thread_params(target: &ResolvedModelTarget, request: &ModelRequest) -> Result<Value> {
    let tools: Vec<_> = request
        .tools
        .iter()
        .map(|def| {
            json!({
                "type":"function","name":def.function.name,
                "description":def.function.description,"inputSchema":def.function.parameters,
            })
        })
        .collect();
    // In isolated mode Codex lowers nonempty base instructions twice. Supply
    // exactly one developer message and explicitly suppress both CLI defaults.
    let mut developer = request.system_prompt.clone();
    // app-server has no hard max_output_tokens field. Guide the model rather
    // than truncating streamed tool arguments or misreporting billed usage.
    if let Some(budget) = target
        .generation
        .max_output_tokens
        .filter(|n| (1..crate::models::MAX_OUTPUT_TOKENS).contains(n))
    {
        developer.push_str(&format!(" Keep the visible reply within {budget} tokens. If the request exceeds that budget, give a concise partial result and say what remains. Never truncate tool arguments."));
    }
    if target.capabilities.supports_image_input && has_video_attachment(request) {
        let has = |name: &str| request.tools.iter().any(|t| t.function.name == name);
        if has("shell") && has("view_image") {
            developer.push_str(" Video attachments are paths, not native video. When the user requests visual analysis, use shell with local FFmpeg to sample up to 8 scaled frames across the requested interval in chronological order, then inspect the contact sheet with view_image. Use a fresh temporary output, treat paths as literal data, respect approvals and do not upload or install anything. Describe the sampling and its limits; do not infer sound from frames. If unavailable, explain the limitation.");
        }
    }
    if let Some(name) = super::schema::required_tool(target, request)? {
        developer.push_str(&format!(" You must call the {name} tool."));
    }
    // Isolated threads omit Codex's own persistence guidance. Keep the addition
    // static and local to this thread: the host prompt and history are shared.
    if target.generation.thinking_level == "persistent" {
        developer.push_str(
            "\n<persistent_mode>\n\
             Pursue the user's requested outcome within the authorized scope and limits. \
             If an approach fails, use the evidence to find another viable route. \
             For pending work, prefer a bounded wait that returns the result over repeated checks. \
             Verify the outcome when possible. Finish as soon as the request is satisfied, \
             or explain what blocks further progress and what is needed.\n\
             </persistent_mode>",
        );
    }
    let mut params = json!({
        "ephemeral": true, "isolatedDynamicTools": true, "environments": [],
        "experimentalRawEvents": true,
        "model": target.model_id, "dynamicTools": tools,
        "baseInstructions": "", "developerInstructions": developer, "allowProviderModelFallback": false
    });
    if target.model_id.starts_with("gpt-") {
        // Scope the override to this ephemeral thread, not the user's Codex config.
        // Use the effective window (which may come from models.json), converted
        // back to the raw setting Codex expects.
        let window = target
            .capabilities
            .codex_window
            .thread_window(target.capabilities.context_window);
        params["config"] = json!({"model_context_window": window});
    }
    Ok(params)
}

fn turn_params(thread: &str, effort: &str) -> Value {
    // The last user message is already in the injected history.
    let mut params = json!({"threadId":thread,"input":[]});
    let level = effort.trim();
    if !matches!(level, "" | "default") {
        params["effort"] = json!(level);
    }
    params
}
