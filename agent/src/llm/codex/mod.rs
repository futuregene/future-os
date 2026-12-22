//! Local Codex app-server transport. FutureOS owns the durable transcript and
//! all tool execution. A fresh, isolated thread receives the same Responses
//! items as an HTTP model on each inference, including prior tool results.
//! This also makes retries, forks, compaction and model switches independent
//! of any possibly stale Codex thread.
mod events;
#[cfg(test)]
mod tests;

use super::schema::{ModelRequest, ModelStreamEvent, ResolvedModelTarget};
use crate::models::Model;
use anyhow::{anyhow, bail, ensure, Context, Result};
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

// Codex applies its 95% effective-window factor to the raw thread setting.
// Budget the reported usable window in FutureOS, not the pre-discount size.
const GPT_THREAD_WINDOW: i32 = 872_000;
const GPT_EFFECTIVE_WINDOW: i32 = GPT_THREAD_WINDOW * 95 / 100;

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
        };
        server
            .call(
                "initialize",
                json!({
                    "clientInfo":{"name":"future_os","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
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
        self.seq += 1;
        self.send(json!({"method":method,"params":params,"id":self.seq}))
            .await?;
        loop {
            let frame = self.next().await?;
            if frame.get("method").is_some() {
                ensure!(
                    frame.get("id").is_none(),
                    "unexpected Codex request during {method}"
                );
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

    async fn models(mut self) -> Result<Vec<Model>> {
        let account = self
            .call("account/read", json!({"refreshToken":false}))
            .await?;
        if account["requiresOpenaiAuth"] == true && account["account"].is_null() {
            return Ok(Vec::new());
        }
        let mut models = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let page = self.call("model/list", json!({"cursor":cursor})).await?;
            let page_models = page["data"]
                .as_array()
                .context("missing Codex model list")?
                .iter()
                .filter_map(|row| model(row).map(|m| (row["isDefault"] == true, m)));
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

fn model(row: &Value) -> Option<Model> {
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
    // model/list omits token limits. Keep the conservative fallback for non-GPT models.
    let (context_window, max_tokens) = if id.starts_with("gpt-") {
        (GPT_EFFECTIVE_WINDOW, crate::models::MAX_OUTPUT_TOKENS)
    } else {
        (128_000, 0)
    };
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
        api: "openai-responses".into(),
        base_url: ENDPOINT.into(),
        reasoning: !levels.is_empty(),
        thinking_levels: levels,
        default_thinking_level: default.map(str::to_owned),
        input,
        output: vec!["text".into()],
        context_window,
        max_tokens,
        ..Default::default()
    })
}

/// Bound discovery so a broken optional CLI cannot prevent agent startup.
pub(crate) async fn discover() -> Vec<Model> {
    let Some(binary) = executable() else {
        return Vec::new();
    };
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::utils::home_dir().join(".codex"));
    if !home.is_dir() {
        return Vec::new();
    }
    match timeout(Duration::from_secs(4), async {
        Server::connect(binary).await?.models().await
    })
    .await
    {
        Ok(Ok(models)) => models,
        Ok(Err(error)) => {
            tracing::warn!("Codex discovery: {error:#}");
            Vec::new()
        }
        Err(_) => {
            tracing::warn!("Codex discovery timed out");
            Vec::new()
        }
    }
}

pub(super) fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> ReceiverStream<ModelStreamEvent> {
    let (tx, rx) = mpsc::channel(64);
    let work = crate::service::work::process_child_work();
    tokio::spawn(async move {
        let _work = work;
        tokio::select! {
            _ = tx.closed() => {} // Dropping the future also terminates the private server.
            result = run(&target, &request, &tx) => if let Err(error) = result {
                let _ = tx.send(ModelStreamEvent::Error { message: format!("Codex: {error:#}") }).await;
            }
        }
    });
    ReceiverStream::new(rx)
}

async fn run(
    target: &ResolvedModelTarget,
    request: &ModelRequest,
    tx: &mpsc::Sender<ModelStreamEvent>,
) -> Result<()> {
    let mut history = Vec::new();
    for message in &request.messages {
        super::adapters::openai_responses::lower_message(message, &mut history)?;
    }
    // Reasoning metadata from a different account/provider is not portable.
    history.retain(|item| item["type"] != "reasoning");
    let mut server =
        Server::connect(executable().context("install Codex CLI on the host and run codex login")?)
            .await?;
    let started = server
        .call("thread/start", thread_params(target, request)?)
        .await?;
    ensure!(
        started["isolatedDynamicTools"] == true,
        "update Codex CLI: isolated dynamic tools are required"
    );
    ensure!(
        started["model"] == target.model_id,
        "Codex did not select {}",
        target.model_id
    );
    let thread = started["thread"]["id"]
        .as_str()
        .context("missing Codex thread ID")?;
    server
        .call(
            "thread/inject_items",
            json!({"threadId":thread,"items":Value::Array(history)}),
        )
        .await?;
    let params = turn_params(thread, &target.generation.thinking_level);
    server.call("turn/start", params).await?;
    let mut state = events::Turn::default();
    loop {
        let frame = server.next().await?;
        let output = state.decode(&frame, thread, request)?;
        for event in output {
            let done = matches!(event, ModelStreamEvent::Finish { .. });
            tx.send(event).await.map_err(|_| anyhow!("stream closed"))?;
            if done {
                return Ok(());
            }
        }
    }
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
        "model": target.model_id, "dynamicTools": tools,
        "baseInstructions": instructions, "developerInstructions": developer
    });
    if target.model_id.starts_with("gpt-") {
        // Scope the override to this ephemeral thread, not the user's Codex config.
        params["config"] = json!({"model_context_window": GPT_THREAD_WINDOW});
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
