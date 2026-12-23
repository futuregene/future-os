//! OpenCode v2 CLI. Only the CLI handles provider credentials. FutureOS owns
//! history, tool execution, permission checks and accounting. Never invoke the
//! interactive agent, --auto or an unqualified/default model.
mod events;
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
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::VecDeque;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::sync::oneshot;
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
            .map(|n| n * crate::models::gpt::CNY_PER_USD)
    };
    Some(Cost {
        input: rate(&v["input"])?,
        output: rate(&v["output"])?,
        cache_read: rate(&v["cache"]["read"])?,
        cache_write: rate(&v["cache"]["write"])?,
    })
}

// A zero base price is insufficient: a long-context tier may be paid.
// Never derive free eligibility from a user price override or a name alone.
fn zero_priced(prices: &[Value]) -> bool {
    prices.iter().any(|p| p["tier"].is_null())
        && prices.iter().all(|p| {
            parse_cost(p).is_some_and(|cost| {
                [cost.input, cost.output, cost.cache_read, cost.cache_write]
                    .iter()
                    .all(|v| *v == 0.)
            })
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
        compat.insert("openCodeFree".into(), Value::Bool(zero_priced(prices)));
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
        declared_input_limit: limit("input").map(|n| n as u64),
        declared_output_limit: limit("output"),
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

async fn catalog_snapshot(path: &Path) -> Result<(Vec<Model>, bool)> {
    let (list, metadata) = tokio::try_join!(
        output(path, &["models"], 1024 * 1024),
        output(path, &["api", "GET", "/api/model"], 16 * 1024 * 1024)
    )?;
    let ids: std::collections::HashSet<_> = std::str::from_utf8(&list)?
        .lines()
        .map(str::trim)
        .filter(|id| id.starts_with("opencode/") || id.starts_with("opencode-go/"))
        .collect();
    let result: Value = serde_json::from_slice(&metadata)?;
    let mut rows: Vec<_> = result["data"]
        .as_array()
        .context("missing OpenCode v2 models")?
        .iter()
        .filter_map(model)
        .filter(|m| ids.contains(m.id.as_str()))
        .collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows.dedup_by(|a, b| a.id == b.id);
    let complete = rows.len() == ids.len() && rows.iter().any(|m| m.id.starts_with("opencode-go/"));
    Ok((rows, complete))
}

async fn catalog(path: &Path) -> Result<Vec<Model>> {
    // During cold start *both* sources can briefly agree on the public-only
    // catalogue. Refresh both rather than filtering against the first list
    // forever. A normal public-only install remains valid after the grace period.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let (mut rows, mut complete) = catalog_snapshot(path).await?;
    for delay in [350, 700, 1400] {
        if complete {
            break;
        }
        let next = async {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            catalog_snapshot(path).await
        };
        match tokio::time::timeout_at(deadline, next).await {
            Ok(Ok(snapshot)) => (rows, complete) = snapshot,
            _ => break,
        }
    }
    Ok(rows)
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

// Reuse a private process, never a CLI session. Like Codex, only a live
// rendezvous is global: runtime shutdown drops even an idle child immediately.

tokio::task_local! {pub(crate) static SESSION: String;}
type Checkout<T> = oneshot::Sender<oneshot::Sender<T>>;
struct Pool {
    epoch: u64,
    idle: VecDeque<(String, tokio::runtime::Id, Checkout<server::Worker>)>,
    spare: Option<(tokio::runtime::Id, Checkout<server::Spare>)>,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    epoch: 0,
    idle: VecDeque::new(),
    spare: None,
});
impl Pool {
    fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.idle.clear();
        self.spare = None;
    }

    fn reserve(&mut self, epoch: u64) -> Option<oneshot::Receiver<oneshot::Sender<server::Spare>>> {
        if self.epoch != epoch || self.spare.as_ref().is_some_and(|(_, tx)| !tx.is_closed()) {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.spare = Some((tokio::runtime::Handle::current().id(), tx));
        Some(rx)
    }

    fn claim(&mut self, epoch: u64) -> Option<Checkout<server::Spare>> {
        if self.epoch != epoch {
            return None;
        }
        self.spare
            .take_if(|(runtime, _)| *runtime == tokio::runtime::Handle::current().id())
            .map(|(_, tx)| tx)
    }
}

pub(crate) fn reset_runtime() {
    POOL.lock().reset();
}

pub(super) fn forget(session: &str) {
    POOL.lock().idle.retain(|(id, _, _)| id != session);
}

// At most one speculative child. It has never received a prompt, tools,
// session or cache key. Only the owning runtime may hand it out, once.
fn prewarm(epoch: u64) {
    let Some(rx) = POOL.lock().reserve(epoch) else {
        return;
    };
    tokio::spawn(async move {
        // Dropping the rendezvous on reset cancels even an in-flight startup.
        let warm = async {
            let _work = crate::service::work::process_child_work();
            timeout(Duration::from_secs(15), server::Spare::warm()).await?
        };
        let checkout =
            async { Ok::<_, anyhow::Error>(timeout(Duration::from_secs(120), rx).await??) };
        if let Ok((spare, reply)) = tokio::try_join!(warm, checkout) {
            let _ = reply.send(spare);
        }
    });
}

async fn take_spare(epoch: u64) -> Option<server::Spare> {
    let send = POOL.lock().claim(epoch)?;
    let (tx, rx) = oneshot::channel();
    send.send(tx).ok()?;
    // A slow speculative startup must not hold a real request for its full deadline.
    timeout(Duration::from_secs(3), rx).await.ok()?.ok()
}

async fn take(session: &str) -> Option<server::Worker> {
    let send = {
        let mut pool = POOL.lock();
        let pos = pool
            .idle
            .iter()
            .position(|(s, r, _)| s == session && *r == tokio::runtime::Handle::current().id())?;
        pool.idle.remove(pos)?.2
    };
    let (tx, rx) = oneshot::channel();
    send.send(tx).ok()?;
    rx.await.ok()
}

type Pending = oneshot::Receiver<oneshot::Sender<server::Worker>>;

// Publish a rendezvous before delivering a tool batch, never the worker
// itself. Even an immediate next step must wait for confirmed removal.
fn reserve_worker(session: String, epoch: u64) -> Option<Pending> {
    if session.is_empty() {
        return None;
    }
    let (tx, rx) = oneshot::channel::<oneshot::Sender<server::Worker>>();
    let mut pool = POOL.lock();
    if pool.epoch != epoch {
        return None;
    }
    pool.idle
        .retain(|(s, _, tx)| s != &session && !tx.is_closed());
    if pool.idle.len() >= 4 {
        pool.idle.pop_front();
    }
    pool.idle
        .push_back((session, tokio::runtime::Handle::current().id(), tx));
    Some(rx)
}

fn park(rx: Pending, worker: server::Worker) {
    if !worker.reusable() {
        return;
    }
    tokio::spawn(async move {
        if let Ok(Ok(reply)) = timeout(Duration::from_secs(600), rx).await {
            let _ = reply.send(worker);
        }
    });
}

#[derive(Debug, thiserror::Error)]
#[error("OpenCode: {0}")]
pub(crate) struct RequestError(String);

struct Output {
    tx: mpsc::Sender<Event>,
    start: Option<oneshot::Sender<Result<(), RequestError>>>,
    progress: tokio::sync::watch::Sender<tokio::time::Instant>,
}
impl Output {
    async fn deliver(mut self, events: Vec<Event>) {
        for event in events {
            if self.send(event).await.is_err() {
                break;
            }
        }
    }

    async fn send(&mut self, event: Event) -> Result<()> {
        if let Some(start) = self.start.take() {
            let _ = start.send(Ok(()));
        }
        self.tx
            .send(event)
            .await
            .map_err(|_| anyhow::anyhow!("receiver closed"))?;
        self.progress.send_replace(tokio::time::Instant::now());
        Ok(())
    }
}

async fn dispatch(
    target: ResolvedModelTarget,
    request: ModelRequest,
    session: &str,
    epoch: u64,
    output: &mut Output,
    active: &mut Option<server::Worker>,
) -> Result<Vec<Event>> {
    let started = std::time::Instant::now();
    let prompt = protocol::Prompt::new(&target, &request)?;
    let reused = timeout(Duration::from_secs(3), async {
        let mut worker = take(session).await?;
        worker
            .matches(&target, &prompt.tools)
            .await
            .then_some(worker)
    })
    .await
    .ok()
    .flatten();
    let worker = active.insert(match reused {
        Some(w) => w,
        None => server::Worker::new(&target, prompt.tools, session, epoch).await?,
    });
    ensure!(POOL.lock().epoch == epoch, "adapter disabled");
    if worker.steps == 0 && worker.reusable() {
        prewarm(epoch);
    }
    tracing::debug!(
        step = worker.steps + 1,
        setup_ms = started.elapsed().as_millis(),
        "OpenCode provider generation"
    );
    // Attach only the locally validated model ID, not a server-supplied label.
    let data = worker
        .generate(prompt.value, output)
        .await
        .map_err(|error| anyhow::anyhow!("{}: {error}", target.model_id))?;
    protocol::finish(&target, &request, &data)
}

fn is_tool_batch(events: &[Event]) -> bool {
    matches!(
        events.last(),
        Some(Event::Finish {
            reason: super::schema::FinishReason::ToolCalls,
            ..
        })
    )
}

pub(super) async fn stream(
    target: ResolvedModelTarget,
    request: ModelRequest,
) -> Result<ReceiverStream<Event>> {
    let session = SESSION.try_with(Clone::clone).unwrap_or_default();
    let epoch = POOL.lock().epoch;
    let (tx, rx) = mpsc::channel(64);
    let (start, ready) = oneshot::channel();
    let (progress, mut changed) = tokio::sync::watch::channel(tokio::time::Instant::now());
    let work = crate::service::work::process_child_work();
    tokio::spawn(async move {
        let _work = work;
        let mut output = Output {
            tx: tx.clone(),
            start: Some(start),
            progress,
        };
        let idle = async {
            let duration = Duration::from_secs(super::llm_idle_timeout_secs());
            loop {
                let last = *changed.borrow_and_update();
                if tokio::time::timeout_at(last + duration, changed.changed())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        };
        // Keep the child alive across cancellation until this call's private
        // session has been retired. Dropping a request must not strand history.
        let mut active = None;
        let result = tokio::select! {
            biased;
            _=tx.closed()=>None,
            result=dispatch(target,request,&session,epoch,&mut output,&mut active)=>Some(result),
            _=idle=>Some(Err(anyhow::anyhow!("generation idle timeout"))),
        };
        if let Some(mut worker) = active {
            match result {
                Some(Ok(events)) if !tx.is_closed() && is_tool_batch(&events) => {
                    let pending = reserve_worker(session, epoch);
                    // Drop both senders as soon as delivery completes. Keep the
                    // work guard until cleanup finishes, even on receiver drop.
                    drop(tx);
                    tokio::join!(output.deliver(events), worker.release(false));
                    if let Some(rx) = pending {
                        park(rx, worker);
                    }
                    return;
                }
                Some(Ok(ref events)) => {
                    worker.release(false).await;
                    if !tx.is_closed() && matches!(events.last(), Some(Event::Finish { .. })) {
                        if let Some(rx) = reserve_worker(session, epoch) {
                            park(rx, worker);
                        }
                    }
                }
                _ => worker.release(true).await,
            }
        }
        let Some(result) = result else { return };
        match result {
            Ok(events) => output.deliver(events).await,
            Err(e) => {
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
        }
    });
    // Preserve actionable quota/login errors before the first delta. Never
    // replay an inference simply because the event feed was interrupted.
    ready
        .await
        .map_err(|_| RequestError("generation stopped".into()))??;
    Ok(ReceiverStream::new(rx))
}
