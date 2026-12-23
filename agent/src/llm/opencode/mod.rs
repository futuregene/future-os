//! OpenCode v2 CLI. Only the CLI handles provider credentials. FutureOS owns
//! history, tool execution, permission checks and accounting. Never invoke the
//! interactive agent, --auto or an unqualified/default model.
mod protocol;
mod server;
#[cfg(test)]
mod tests;

use super::{
    codex::Status,
    schema::{ModelRequest, ModelStreamEvent as Event, ResolvedModelTarget},
};
use crate::models::{Cost, Model};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::mpsc, time::timeout};
use tokio_stream::wrappers::ReceiverStream;

pub(crate) const PROVIDER: &str = "opencode-cli";
pub(crate) const ENDPOINT: &str = "stdio://opencode";

fn executable() -> Option<PathBuf> {
    let names = if cfg!(windows) {
        ["opencode.exe", "opencode-cli.exe"]
    } else {
        ["opencode", "opencode-cli"]
    };
    let home = crate::utils::home_dir();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    dirs.extend([
        home.join(".opencode/bin"),
        home.join(".local/bin"),
        home.join(".bun/bin"),
    ]);
    #[cfg(target_os = "macos")]
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/Applications/OpenCode.app/Contents/Resources"),
        home.join("Applications/OpenCode.app/Contents/Resources"),
    ]);
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(dir).join("Programs/OpenCode/resources"));
    }
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.map(|n| dir.join(n)))
        .find(|p| p.is_file())
}

fn command(path: &Path) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
        .current_dir(crate::utils::home_dir())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

async fn output(path: &Path, args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let mut child = command(path).args(args).spawn()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("OpenCode stdout")?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        bytes.len() as u64 <= limit,
        "OpenCode catalogue exceeds limit"
    );
    ensure!(child.wait().await?.success(), "OpenCode command failed");
    Ok(bytes)
}

fn parse_cost(v: &Value) -> Option<Cost> {
    let rate = |n: &Value| {
        n.as_f64()
            .filter(|n| n.is_finite() && *n >= 0.)
            .map(|n| n * 7.)
    };
    Some(Cost {
        input: rate(&v["input"])?,
        output: rate(&v["output"])?,
        cache_read: rate(&v["cache"]["read"])?,
        cache_write: rate(&v["cache"]["write"])?,
    })
}

fn model(row: &Value) -> Option<Model> {
    let provider = row["providerID"].as_str()?;
    if row["type"] != "chat"
        || row["enabled"] != true
        || !matches!(provider, "opencode" | "opencode-go")
    {
        return None;
    }
    let slug = row["id"].as_str()?;
    let id = format!("{provider}/{slug}");
    future_rpc::cli_adapter::CliAdapter::OpenCode
        .validate("set_models", Some(std::slice::from_ref(&id)))
        .ok()?;
    let mut input = vec!["text".to_string()];
    if row["capabilities"]["input"]
        .as_array()
        .is_some_and(|v| v.iter().any(|k| k == "image"))
    {
        input.push("image".into())
    }
    let variants = row["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str())
        .map(str::to_owned);
    let levels = super::schema::normalize_thinking_levels(PROVIDER, &id, variants);
    let default = row["experimental"]["defaultVariant"]
        .as_str()
        .filter(|v| levels.iter().any(|l| l == v))
        .map(str::to_owned);
    let limit = |key: &str| {
        i32::try_from(row["limit"][key].as_u64()?)
            .ok()
            .filter(|v| *v > 0)
    };
    let label = row["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(slug);
    let family = if provider == "opencode-go" {
        "OpenCode Go"
    } else {
        "OpenCode"
    };
    let prices = row["cost"].as_array();
    let price = prices
        .and_then(|rows| rows.iter().find(|v| v["tier"].is_null()))
        .and_then(parse_cost);
    let mut compat = std::collections::HashMap::new();
    if let Some(prices) = prices {
        let tiers: Vec<_> = prices
            .iter()
            .filter(|p| p["tier"]["type"] == "context")
            .filter_map(|p| Some((p["tier"]["size"].as_u64()?, parse_cost(p)?)))
            .collect();
        if !tiers.is_empty() {
            compat.insert(
                "openCodeTiers".to_owned(),
                serde_json::to_value(tiers).ok()?,
            );
        }
    }
    if price.is_some() {
        compat.insert("openCodePriced".to_owned(), Value::Bool(true));
    }
    Some(Model {
        id,
        provider: PROVIDER.into(),
        name: format!("{family} · {label}"),
        api: "openai-completions".into(),
        base_url: ENDPOINT.into(),
        context_window: limit("context")?,
        max_tokens: limit("output").unwrap_or_default(),
        input,
        output: vec!["text".into()],
        reasoning: !levels.is_empty(),
        thinking_levels: levels,
        default_thinking_level: default,
        cost: price.unwrap_or_default(),
        compat,
        ..Default::default()
    })
}

async fn catalog(path: &Path) -> Result<Vec<Model>> {
    // The background service may initially return an empty or unfiltered
    // catalogue. The CLI's own model list is the authority for availability.
    let ids = String::from_utf8(output(path, &["models"], 1024 * 1024).await?)?;
    let ids: std::collections::HashSet<_> = ids
        .lines()
        .map(str::trim)
        .filter(|id| id.starts_with("opencode/") || id.starts_with("opencode-go/"))
        .collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    for attempt in 0..5 {
        let result: Value = serde_json::from_slice(
            &output(path, &["api", "GET", "/api/model"], 16 * 1024 * 1024).await?,
        )?;
        let mut rows: Vec<_> = result["data"]
            .as_array()
            .context("missing OpenCode v2 models")?
            .iter()
            .filter_map(model)
            .filter(|m| ids.contains(m.id.as_str()))
            .collect();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows.dedup_by(|a, b| a.id == b.id);
        if rows.len() == ids.len() || attempt == 4 {
            return Ok(rows);
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    unreachable!()
}

pub(crate) async fn discover() -> (Status, Vec<Model>) {
    let Some(path) = executable() else {
        return (Status::checked("not_installed", None), vec![]);
    };
    let mut version = None;
    let probe = async {
        let bytes = output(&path, &["--version"], 256).await?;
        let v = std::str::from_utf8(&bytes)?
            .trim()
            .trim_start_matches("opencode ")
            .trim_start_matches('v');
        ensure!(
            semver::Version::parse(v)?.major == 2,
            "requires OpenCode v2"
        );
        version = Some(v.to_owned());
        catalog(&path).await
    };
    let (state, models) = match timeout(Duration::from_secs(15), probe).await {
        Err(_) => ("timeout", vec![]),
        Ok(Err(_)) => ("incompatible", vec![]),
        Ok(Ok(rows)) if rows.is_empty() => ("no_models", rows),
        Ok(Ok(rows)) => ("ready", rows),
    };
    (Status::checked(state, version), models)
}

// Only share the CLI child for steps of the same FutureOS run. A new run,
// model/variant switch, cancellation or failure drops the private server.
#[derive(Clone, Default)]
pub(crate) struct Run(std::sync::Arc<tokio::sync::Mutex<Option<server::Worker>>>);
tokio::task_local! {pub(crate) static RUN: Run;}

#[derive(Debug, thiserror::Error)]
#[error("OpenCode: {0}")]
pub(crate) struct RequestError(String);

pub(super) async fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> Result<ReceiverStream<Event>> {
    let run = RUN.try_with(Clone::clone).unwrap_or_default();
    let generate = async {
        let prompt = protocol::Prompt::new(&target, &request)?;
        let cached = run.0.lock().await.take();
        let mut worker = match cached {
            Some(w) if w.matches(&target) => w,
            _ => server::Worker::new(&target).await?,
        };
        let data = worker.generate(&prompt.value).await?;
        let events = protocol::decode(&target, &request, &prompt.marker, &data)?;
        if events.last().is_some_and(|e| {
            matches!(
                e,
                Event::Finish {
                    reason: super::schema::FinishReason::ToolCalls,
                    ..
                }
            )
        }) {
            *run.0.lock().await = Some(worker);
        }
        Ok::<_, anyhow::Error>(events)
    };
    let events = timeout(
        Duration::from_secs(super::llm_idle_timeout_secs()),
        generate,
    )
    .await
    .map_err(|_| RequestError("generation timed out".into()))?
    .map_err(|e| RequestError(e.to_string()))?;
    let (tx, rx) = mpsc::channel(events.len().max(1));
    for event in events {
        tx.try_send(event)
            .map_err(|_| anyhow::anyhow!("OpenCode event delivery failed"))?;
    }
    Ok(ReceiverStream::new(rx))
}
