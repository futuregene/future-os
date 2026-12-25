//! Bounded Antigravity CLI continuations, never --continue or native chat restore.
mod account;
mod acp;
mod catalog;
pub(crate) use catalog::calibrated;
mod owned;
pub(crate) mod protocol;
mod quota;
mod session;
mod stage;
pub(crate) use session::{forget, reset};
tokio::task_local! {pub(crate) static SESSION:String;}
#[cfg(test)]
mod tests;

use super::{
    codex::Status,
    schema::{ModelRequest, ModelStreamEvent as Event, ResolvedModelTarget},
};
use crate::models::Model;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;
async fn frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Value>> {
    let mut line = vec![];
    let n = reader
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    ensure!(n <= MAX_FRAME, "oversized stream frame");
    Ok(Some(serde_json::from_slice(&line)?))
}

pub(crate) const PROVIDER: &str = "agy-cli";
pub(crate) const ENDPOINT: &str = "stdio://agy";
const MAX_FRAME: usize = 16 * 1024 * 1024;
const THINKING_LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

pub(crate) fn split_variant(id: &str) -> Option<(&str, &str)> {
    let (base, level) = id.rsplit_once('-')?;
    (!base.is_empty() && THINKING_LEVELS.contains(&level)).then_some((base, level))
}

/// Saved adapter model selections may still name the old combined variant.
pub(crate) fn selection_matches(model_id: &str, selected: &str) -> bool {
    model_id == selected || split_variant(selected).is_some_and(|(base, _)| base == model_id)
}

/// Thinking level embedded in a legacy combined AGY model reference
/// (`agy-cli/gemini-helium-high` or bare `gemini-helium-high`), when it names
/// the given base model.
pub(crate) fn legacy_variant_level<'a>(reference: &'a str, base: &str) -> Option<&'a str> {
    let bare = match reference
        .strip_prefix(PROVIDER)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(bare) => bare,
        None if reference.contains('/') => return None,
        None => reference,
    };
    let (variant_base, level) = split_variant(bare)?;
    (variant_base == base).then_some(level)
}

fn effort(level: &str) -> Option<&str> {
    crate::llm::schema::effort_value(level)
}

fn executable() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path).collect();
    dirs.push(crate::utils::home_dir().join(".local/bin"));
    #[cfg(target_os = "macos")]
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.into_iter()
        .filter(|d| d.is_absolute())
        .map(|d| d.join(if cfg!(windows) { "agy.exe" } else { "agy" }))
        .find(|p| p.is_file())
}
fn command(exe: &Path, cwd: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.current_dir(cwd)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("NO_COLOR", "1");
    cmd
}
fn validate_id(id: &str) -> bool {
    future_rpc::cli_adapter::CliAdapter::Agy
        .validate("set_models", Some(&[id.to_owned()]))
        .is_ok()
}
fn context_window(id: &str) -> i32 {
    if id == "gemini-4-neon"
        || id == "gemini-helium"
        || id.starts_with("gemini-4-neon-")
        || id.starts_with("gemini-helium-")
    {
        512_000
    } else {
        128_000
    }
}

fn strip_level_suffix<'a>(label: &'a str, level: &str) -> &'a str {
    let names: &[&str] = match level {
        "low" => &["Low"],
        "medium" => &["Medium"],
        "high" => &["High"],
        "xhigh" => &["XHigh", "Extra"],
        _ => &[],
    };
    for name in names {
        let suffix = format!(" ({name})");
        if let Some(stripped) = label.strip_suffix(&suffix) {
            let stripped = stripped.trim_end();
            if !stripped.is_empty() {
                return stripped;
            }
        }
    }
    label
}

fn model(id: &str, label: &str, api: bool) -> Model {
    let mut model = Model {
        id: id.into(),
        name: format!("Antigravity · {label}"),
        provider: PROVIDER.into(),
        base_url: ENDPOINT.into(),
        api: "openai-completions".into(),
        context_window: context_window(id),
        max_tokens: crate::models::MAX_OUTPUT_TOKENS,
        input: vec!["text".into()],
        output: vec!["text".into()],
        ..Default::default()
    };
    catalog::apply(&mut model, api);
    model
}

fn catalogue(raw: &str, api: bool) -> Vec<Model> {
    let mut seen = std::collections::HashSet::new();
    let rows: Vec<(&str, &str)> = raw
        .lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            if !validate_id(id)
                || label.is_empty()
                || label.len() > 256
                || label.chars().any(char::is_control)
                || !seen.insert(id)
            {
                return None;
            }
            Some((id, label))
        })
        .collect();
    // agy advertises every model/level combination as its own model ID. Group
    // the native effort suffixes back into one base model so FutureOS offers
    // the model and its thinking level as two independent choices.
    let mut out: Vec<Model> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = Default::default();
    let mut levels: std::collections::HashMap<String, Vec<String>> = Default::default();
    for (id, label) in rows {
        if let Some((base, level)) = split_variant(id) {
            levels
                .entry(base.to_owned())
                .or_default()
                .push(level.to_owned());
            if !index.contains_key(base) {
                let label = strip_level_suffix(label, level);
                index.insert(base.to_owned(), out.len());
                out.push(model(base, label, api));
            }
        } else if let std::collections::hash_map::Entry::Vacant(slot) = index.entry(id.to_owned()) {
            slot.insert(out.len());
            out.push(model(id, label, api));
        }
    }
    for (id, advertised) in levels {
        if let Some(index) = index.get(&id) {
            let m = &mut out[*index];
            m.thinking_levels =
                crate::llm::schema::normalize_thinking_levels(PROVIDER, &m.id, advertised);
            m.reasoning = !m.thinking_levels.is_empty();
            if m.thinking_levels.iter().any(|level| level == "high") {
                m.default_thinking_level = Some("high".into());
            }
        }
    }
    out
}
async fn bounded(reader: impl tokio::io::AsyncRead + Unpin, max: u64) -> Result<Vec<u8>> {
    let mut v = vec![];
    reader.take(max + 1).read_to_end(&mut v).await?;
    ensure!(v.len() as u64 <= max, "oversized CLI response");
    Ok(v)
}
async fn inspect(
    generation: u64,
    path: &Path,
    version: &mut Option<String>,
    quota: &mut quota::Snapshot,
) -> Result<(&'static str, Vec<Model>)> {
    let cwd = tempfile::tempdir()?;
    let mut child = command(path, cwd.path()).arg("--version").spawn()?;
    let bytes = bounded(child.stdout.take().context("version")?, 256).await?;
    ensure!(child.wait().await?.success(), "version probe failed");
    let v = semver::Version::parse(std::str::from_utf8(&bytes)?.trim().trim_start_matches('v'))?;
    *version = Some(v.to_string());
    if v.major != 1 || v < semver::Version::new(1, 6, 3) {
        return Ok(("incompatible", vec![]));
    }
    let mut child = command(path, cwd.path())
        .arg("models")
        .stderr(Stdio::piped())
        .spawn()?;
    // Each command refreshes from the network on subscription accounts. Read
    // the catalogue and the optional usage snapshot within one discovery budget.
    let out = child.stdout.take().context("models")?;
    let err = child.stderr.take().context("diagnostics")?;
    // Login status, model list and quota are independent network calls. Run
    // them together: serial probes took 16-18s here and tripped the overall
    // discovery timeout on the first enable.
    let login = account::probe(path, cwd.path());
    let (out, err, snapshot, probed) = tokio::try_join!(
        bounded(out, 1024 * 1024),
        bounded(err, 65536),
        async { Ok(quota::probe(path, cwd.path(), Duration::from_secs(11)).await) },
        async { Ok(login.await) }
    )?;
    if !child.wait().await?.success() {
        let state = if String::from_utf8_lossy(&err)
            .to_ascii_lowercase()
            .contains("sign in")
        {
            "login_required"
        } else {
            "failed"
        };
        return Ok((state, vec![]));
    }
    *quota = snapshot;
    let rows = catalogue(std::str::from_utf8(&out)?, quota.api());
    if !rows.is_empty() && !account::bind_probed(generation, probed, quota.api())? {
        return Ok(("login_required", vec![]));
    }
    Ok((
        if !rows.is_empty() {
            "ready"
        } else if out.is_empty() {
            "no_models"
        } else {
            "incompatible"
        },
        rows,
    ))
}
pub(crate) async fn discover() -> (Status, Vec<Model>) {
    let Some(path) = executable() else {
        return (Status::checked("not_installed", None), vec![]);
    };
    let mut version = None;
    let mut quota = quota::Snapshot::default();
    let (state, models) = match timeout(
        Duration::from_secs(15),
        inspect(account::begin(), &path, &mut version, &mut quota),
    )
    .await
    {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => ("failed", vec![]),
        Err(_) => ("timeout", vec![]),
    };
    let mut status = Status::checked(state, version);
    if state == "ready" {
        status.agy_quota = Some(quota.payload());
    }
    (status, models)
}

#[derive(Debug, thiserror::Error)]
#[error("Antigravity: {0}")]
pub(crate) struct RequestError(String);

// Only a local cold replay rejection, before any invocation, may ask the
// normal compaction path to retry. Never replay a CLI error or partial turn.
#[derive(Debug, thiserror::Error)]
#[error("Antigravity: {0}")]
pub(crate) struct ReplayLimit(pub(super) String);

struct Output {
    tx: mpsc::Sender<Event>,
    start: Option<oneshot::Sender<Result<()>>>,
}
impl Output {
    async fn send(&mut self, event: Event) -> Result<()> {
        if let Some(start) = self.start.take() {
            let _ = start.send(Ok(()));
        }
        self.tx
            .send(event)
            .await
            .map_err(|_| anyhow::anyhow!("stream closed"))
    }
}
fn settings(dir: &Path) -> Value {
    json!({"trustedWorkspaces":[dir],"agentMode":"","allowNonWorkspaceAccess":false,
        "toolPermission":"strict","disableSlashCommands":true,"useG1Credits":false,
        "permissions":{"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","mcp(*)","unsandboxed(*)"]}})
}
async fn dispatch(
    session: String,
    target: ResolvedModelTarget,
    request: ModelRequest,
    out: &mut Output,
) -> Result<()> {
    let path = executable().context("install agy and recheck the provider")?;
    let id = &target.model_id;
    ensure!(validate_id(id), "invalid model ID");
    let effort = effort(&target.generation.thinking_level);
    let prompt = protocol::Prompt::new(&target, &request)?;
    session::run(session, &path, id, effort, prompt, out).await
}
pub(super) async fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> Result<ReceiverStream<Event>> {
    let (tx, rx) = mpsc::channel(64);
    let (start, ready) = oneshot::channel();
    let work = crate::service::work::process_child_work();
    let session = SESSION.try_with(Clone::clone).unwrap_or_default();
    tokio::spawn(protocol::inherit_pdfs(async move {
        let _work = work;
        let mut output = Output {
            tx: tx.clone(),
            start: Some(start),
        };
        let result = tokio::select! {biased;
            _=tx.closed()=>return,
            result=dispatch(session,target,request,&mut output)=>result,
        };
        if let Err(e) = result {
            let error = if e.is::<ReplayLimit>() {
                e
            } else {
                RequestError(e.to_string()).into()
            };
            if let Some(start) = output.start.take() {
                let _ = start.send(Err(error));
            } else {
                let _ = tx
                    .send(Event::Error {
                        message: error.to_string(),
                    })
                    .await;
            }
        }
    }));
    timeout(Duration::from_secs(super::llm_idle_timeout_secs()), ready)
        .await
        .map_err(|_| RequestError("no response before timeout".into()))?
        .map_err(|_| RequestError("generation stopped".into()))??;
    Ok(ReceiverStream::new(rx))
}
