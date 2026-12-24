//! Antigravity CLI headless transport. One process and one turn per request:
//! no --continue, no native project, no cumulative counters across requests.
mod acp;
mod catalog;
mod protocol;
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
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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
fn catalogue(raw: &str, api: bool) -> Vec<Model> {
    let mut seen = std::collections::HashSet::new();
    raw.lines()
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
            // Model IDs already include native effort. Do not combine variants or
            // synthesize --effort values the current account did not advertise.
            let context_window =
                if id.starts_with("gemini-4-neon-") || id.starts_with("gemini-helium-") {
                    512_000
                } else {
                    128_000
                };
            let mut model = Model {
                id: id.into(),
                name: format!("Antigravity · {label}"),
                provider: PROVIDER.into(),
                base_url: ENDPOINT.into(),
                api: "openai-completions".into(),
                context_window,
                max_tokens: crate::models::MAX_OUTPUT_TOKENS,
                input: vec!["text".into()],
                output: vec!["text".into()],
                ..Default::default()
            };
            catalog::apply(&mut model, api);
            Some(model)
        })
        .collect()
}
async fn bounded(reader: impl tokio::io::AsyncRead + Unpin, max: u64) -> Result<Vec<u8>> {
    let mut v = vec![];
    reader.take(max + 1).read_to_end(&mut v).await?;
    ensure!(v.len() as u64 <= max, "oversized CLI response");
    Ok(v)
}
async fn inspect(path: &Path, version: &mut Option<String>) -> Result<(&'static str, Vec<Model>)> {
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
    let (out, err) = tokio::try_join!(
        bounded(child.stdout.take().context("models")?, 1024 * 1024),
        bounded(child.stderr.take().context("diagnostics")?, 65536)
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
    let rows = catalogue(
        std::str::from_utf8(&out)?,
        catalog::api_mode(path, cwd.path()).await,
    );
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
    let (state, models) = match timeout(Duration::from_secs(15), inspect(&path, &mut version)).await
    {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => ("failed", vec![]),
        Err(_) => ("timeout", vec![]),
    };
    (Status::checked(state, version), models)
}

#[derive(Debug, thiserror::Error)]
#[error("Antigravity: {0}")]
pub(crate) struct RequestError(String);

struct Output {
    tx: mpsc::Sender<Event>,
    start: Option<oneshot::Sender<Result<(), RequestError>>>,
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
    target: ResolvedModelTarget,
    request: ModelRequest,
    out: &mut Output,
) -> Result<()> {
    let path = executable().context("install agy and recheck the provider")?;
    let id = &target.model_id;
    ensure!(validate_id(id), "invalid model ID");
    let prompt = protocol::Prompt::new(&target, &request)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.prefix("future-agy-").tempdir()?;
    let agent = format!("future-{}", uuid::Uuid::new_v4().simple());
    let agents = dir.path().join(".agents/agents");
    std::fs::create_dir_all(&agents)?;
    std::fs::write(agents.join(format!("{agent}.md")), prompt.agent(&agent))?;
    if !prompt.images.is_empty() || prompt.tools_enabled() {
        return acp::run(&path, dir.path(), &agent, id, &prompt, out).await;
    }
    let mut child = command(&path, dir.path())
        .args([
            "--no-server",
            // Bound even an orphaned process if the host exits abruptly.
            "--print-timeout",
            "1h",
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--agent",
            &agent,
            "--model",
            id,
            "--settings",
            &settings(dir.path()).to_string(),
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("missing stdout")?);
    let hello = frame(&mut lines)
        .await?
        .context("missing init; check agy login and selected model")?;
    // init.tools lists the whole CLI registry, not the selected agent's tools.
    let conversation = protocol::check_init(&hello, id, &agent)?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let input = format!(
        "{}\n",
        json!({"event":"user","message":{"content":prompt.input}})
    );
    stdin.write_all(input.as_bytes()).await?;
    drop(stdin);
    let mut reply = protocol::Reply::default();
    let mut terminal = None;
    while let Some(frame) = frame(&mut lines).await? {
        ensure!(terminal.is_none(), "unexpected event after result");

        match frame["event"].as_str() {
            Some("step_update") => {
                let step = &frame["step_update"];
                ensure!(step["conversation_id"] == conversation, "foreign step");
                for event in reply.step(step, prompt.tools_enabled())? {
                    out.send(event).await?;
                }
            }
            Some("result") => {
                let result = &frame["result"];
                ensure!(result["conversation_id"] == conversation, "foreign result");
                terminal = Some(reply.finish(result, &prompt)?);
            }
            _ => anyhow::bail!("unexpected agy event"),
        }
    }
    ensure!(
        child.wait().await?.success(),
        "CLI exited without completing the turn"
    );
    for event in terminal.context("missing final response")? {
        out.send(event).await?;
    }
    Ok(())
}
pub(super) async fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> Result<ReceiverStream<Event>> {
    let (tx, rx) = mpsc::channel(64);
    let (start, ready) = oneshot::channel();
    let work = crate::service::work::process_child_work();
    tokio::spawn(async move {
        let _work = work;
        let mut output = Output {
            tx: tx.clone(),
            start: Some(start),
        };
        let result = tokio::select! {biased;
            _=tx.closed()=>return,
            result=dispatch(target,request,&mut output)=>result,
        };
        if let Err(e) = result {
            let error = RequestError(e.to_string());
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
    });
    timeout(Duration::from_secs(super::llm_idle_timeout_secs()), ready)
        .await
        .map_err(|_| RequestError("no response before timeout".into()))?
        .map_err(|_| RequestError("generation stopped".into()))??;
    Ok(ReceiverStream::new(rx))
}
