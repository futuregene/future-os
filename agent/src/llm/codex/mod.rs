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

struct Server {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    seq: u64,
    version: Option<String>,
}

impl Server {
    async fn connect(binary: PathBuf) -> Result<Self> {
        let mut cmd = Command::new(binary);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd
            .arg("app-server")
            .current_dir(crate::utils::home_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting codex app-server")?;
        let mut server = Self {
            input: child.stdin.take().context("Codex stdin")?,
            output: BufReader::new(child.stdout.take().context("Codex stdout")?).lines(),
            _child: child,
            seq: 0,
            version: None,
        };
        let hello = server
            .call(
                "initialize",
                json!({
                    "clientInfo":{"name":"future_os","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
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
        let line = timeout(
            Duration::from_secs(super::llm_idle_timeout_secs()),
            self.output.next_line(),
        )
        .await
        .context("Codex response timed out")??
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
        loop {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "Codex {method} timed out"
            );
            let frame = tokio::time::timeout_at(deadline, self.next())
                .await
                .with_context(|| format!("Codex {method} timed out"))??;
            if frame.get("method").is_some() {
                on_event(frame)?;
                continue;
            }
            ensure!(
                frame["id"] == self.seq,
                "unexpected Codex response to {method}"
            );
            if let Some(error) = frame.get("error") {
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
    if row["inputModalities"]
        .as_array()
        .is_some_and(|m| m.iter().any(|k| k == "image"))
    {
        input.push("image".into());
    }
    let (fallback, max_tokens) = default_limits(id);
    let codex_window = discovery::window(row, id, cache.get(id).copied().unwrap_or_default());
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
        max_tokens,
        ..Default::default()
    })
}

mod runtime;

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
                let _ = timeout(Duration::from_secs(30), tx.send(ModelStreamEvent::Error { message: format!("Codex: {error:#}") })).await;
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
    for message in &request.messages {
        super::adapters::openai_responses::lower_message(message, &mut history)?;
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
    lease.inject(thread, history, effort, request, tx).await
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
    let mut developer = "Use only the tools provided by FutureOS.".to_string();
    if let Some(name) = super::schema::required_tool(target, request)? {
        developer.push_str(&format!(" You must call the {name} tool."));
    }
    let instructions = if request.system_prompt.is_empty() {
        "You are a helpful assistant."
    } else {
        &request.system_prompt
    };
    let mut params = json!({
        "ephemeral": true, "isolatedDynamicTools": true, "environments": [],
        "experimentalRawEvents": true,
        "model": target.model_id, "dynamicTools": tools,
        "baseInstructions": instructions, "developerInstructions": developer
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
