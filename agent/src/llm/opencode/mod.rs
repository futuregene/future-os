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
    sync::Arc,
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

// Only the paid OpenCode Go group is imported. The unauthenticated public
// `opencode/` free models cannot be driven through FutureOS's replaced system
// prompt, so they are excluded from discovery and selection entirely.
fn model(row: &Value) -> Option<Model> {
    let provider = row["providerID"].as_str()?;
    if row["type"] != "chat" || row["enabled"] != true || provider != "opencode-go" {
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
    let family = "OpenCode Go";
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
        .filter(|id| id.starts_with("opencode-go/"))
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
    // A list with no Go models is not yet a complete Go catalogue: retry a
    // public-only cold start the same way the old public list was retried.
    let complete = !rows.is_empty() && rows.len() == ids.len();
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

// OpenCode v2 advertises public models even without a connection. Go may
// use the ordinary OpenCode account; a third-party login is not sufficient.
// Read only integration metadata, never auth files, labels or connection IDs.
fn connected(value: &Value) -> Option<bool> {
    let mut unknown = false;
    for row in value["data"].as_array()? {
        if !matches!(row["id"].as_str(), Some("opencode" | "opencode-go")) {
            continue;
        }
        let Some(connections) = row["connections"].as_array() else {
            unknown = true;
            continue;
        };
        for item in connections {
            if !item.is_object() {
                unknown = true;
                continue;
            }
            match (item["type"].as_str(), &item["status"]) {
                (Some("credential" | "env"), Value::Null) => return Some(true),
                (_, status) if status["status"] == "needs_auth" => (),
                _ => unknown = true,
            }
        }
    }
    (!unknown).then_some(false)
}

async fn connection(path: &Path) -> Option<bool> {
    let raw = timeout(
        Duration::from_secs(3),
        output(path, &["api", "GET", "/api/integration"], 4 * 1024 * 1024),
    )
    .await
    .ok()?
    .ok()?;
    connected(&serde_json::from_slice(&raw).ok()?)
}

fn checked_catalog(
    version: Option<String>,
    rows: Vec<Model>,
    connected: Option<bool>,
) -> (Status, Vec<Model>) {
    if connected.is_none() {
        // A missing or malformed integration snapshot cannot authorize Go,
        // even if a previous account's catalogue is still loaded by the CLI.
        return (Status::checked("failed", version), Vec::new());
    }
    let state = if !rows.is_empty() {
        "ready"
    } else if connected == Some(false) {
        // No Go models and no login: nothing to import, ask to connect.
        "login_required"
    } else {
        "no_models"
    };
    (Status::checked(state, version), rows)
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
        // Let one CLI initialize its local store first. Competing cold starts
        // can fail before the server announces readiness. Re-read a missing
        // connection after warming the catalogue rather than caching a race.
        let initial = connection(&path).await;
        let models = catalog(&path).await?;
        // Also detect logout while the catalogue was warming. A late failed
        // probe must not revive a previously authenticated model list.
        let latest = connection(&path).await;
        let login = match (initial, latest) {
            (Some(false), None) => Some(false),
            (_, value) => value,
        };
        Ok::<_, anyhow::Error>((models, login))
    };
    let (state, models) = match timeout(Duration::from_secs(15), probe).await {
        Err(_) => ("timeout", vec![]),
        Ok(Err(_)) if version.is_some() => ("failed", vec![]),
        Ok(Err(_)) => ("incompatible", vec![]),
        Ok(Ok((rows, login))) => return checked_catalog(version, rows, login),
    };
    (Status::checked(state, version), models)
}

// A live transport belongs to one invocation of the run loop, not merely
// to a conversation. Dropping the run wakes its cleanup task on every exit.
tokio::task_local! {pub(crate) static SESSION: Arc<Run>;}
pub(crate) struct Run {
    session: String,
    id: uuid::Uuid,
}

impl Run {
    pub(crate) fn new(session: &str) -> Arc<Self> {
        Arc::new(Self {
            session: session.to_owned(),
            id: uuid::Uuid::new_v4(),
        })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        POOL.lock().retire(self.id);
    }
}

struct Idle {
    session: String,
    runtime: tokio::runtime::Id,
    run: Option<uuid::Uuid>,
    checkout: Checkout<server::Worker>,
}

type Checkout<T> = oneshot::Sender<oneshot::Sender<T>>;
struct Pool {
    epoch: u64,
    idle: VecDeque<Idle>,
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
        if self.epoch != epoch
            || self.clean_slot().is_some()
            || self.spare.as_ref().is_some_and(|(_, tx)| !tx.is_closed())
        {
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
    POOL.lock().idle.retain(|entry| entry.session != session);
}

// Called after an explicit, validated model selection, not when restoring
// history or probing a catalog. No user prompt or generation is involved.
pub(crate) fn on_model_selected(model: &str) {
    if model
        .split_once('/')
        .is_none_or(|(provider, _)| provider != PROVIDER)
        || tokio::runtime::Handle::try_current().is_err()
    {
        return;
    }
    let pending = {
        let mut pool = POOL.lock();
        let epoch = pool.epoch;
        pool.reserve(epoch)
    };
    let Some(mut rx) = pending else {
        return;
    };
    tokio::spawn(async move {
        // A one-shot CLI often selects a model immediately before sending.
        // Let it take the ordinary cold path rather than race two launches.
        tokio::select! {
            _ = &mut rx => return,
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        // Dropping the rendezvous on reset cancels even an in-flight startup.
        let warm = async {
            let _work = crate::service::work::process_child_work();
            let spare = timeout(Duration::from_secs(15), server::Spare::warm()).await??;
            tracing::debug!("OpenCode private server prewarmed");
            Ok::<_, anyhow::Error>(spare)
        };
        let checkout =
            async { Ok::<_, anyhow::Error>(timeout(Duration::from_secs(120), rx).await??) };
        if let Ok((spare, reply)) = tokio::try_join!(warm, checkout) {
            let _ = reply.send(spare);
        }
    });
}

async fn take_spare(epoch: u64) -> Option<server::Spare> {
    // A live run can never be borrowed. For a cleaned idle worker, consume
    // only its process; Worker::new verifies the binary and account again.
    let recycled = {
        let mut pool = POOL.lock();
        if pool.epoch != epoch {
            return None;
        }
        pool.clean_slot().and_then(|pos| pool.idle.remove(pos))
    };
    if let Some(entry) = recycled {
        if let Some(spare) = receive(entry.checkout)
            .await
            .and_then(server::Worker::recycle)
        {
            return Some(spare);
        }
    }
    let send = POOL.lock().claim(epoch)?;
    let (tx, rx) = oneshot::channel();
    send.send(tx).ok()?;
    // A slow speculative startup must not hold a real request for its full deadline.
    timeout(Duration::from_secs(3), rx).await.ok()?.ok()
}

impl Pool {
    fn clean_slot(&self) -> Option<usize> {
        self.idle.iter().rposition(|entry| {
            entry.run.is_none()
                && !entry.checkout.is_closed()
                && entry.runtime == tokio::runtime::Handle::current().id()
        })
    }

    fn checkout(&mut self, run: &Run) -> Option<Checkout<server::Worker>> {
        let pos = self.idle.iter().position(|e| {
            e.session == run.session
                && e.run.is_none_or(|id| id == run.id)
                && e.runtime == tokio::runtime::Handle::current().id()
        })?;
        Some(self.idle.remove(pos)?.checkout)
    }

    fn retire(&mut self, id: uuid::Uuid) {
        self.idle.retain(|entry| entry.run != Some(id));
    }

    fn reserve_worker(&mut self, run: &Run, epoch: u64, continuing: bool) -> Option<Pending> {
        if run.session.is_empty() {
            return None;
        }
        let (tx, rx) = oneshot::channel::<oneshot::Sender<server::Worker>>();
        if self.epoch != epoch {
            return None;
        }
        self.idle
            .retain(|e| e.session != run.session && !e.checkout.is_closed());
        if self.idle.len() >= 4 {
            self.idle.pop_front();
        }
        self.idle.push_back(Idle {
            session: run.session.clone(),
            runtime: tokio::runtime::Handle::current().id(),
            run: continuing.then_some(run.id),
            checkout: tx,
        });
        Some(rx)
    }
}

async fn take(run: &Run) -> Option<server::Worker> {
    let send = POOL.lock().checkout(run)?;
    receive(send).await
}

async fn receive(send: Checkout<server::Worker>) -> Option<server::Worker> {
    let (tx, rx) = oneshot::channel();
    send.send(tx).ok()?;
    rx.await.ok()
}

type Pending = oneshot::Receiver<oneshot::Sender<server::Worker>>;

// Keep the work guard in the caller until ownership transfers or cleanup
// completes. A slow tool, reset, eviction or run drop retires the transport.
async fn handoff(rx: Pending, worker: server::Worker) {
    let mut worker = match timeout(Duration::from_secs(60), rx).await {
        Ok(Ok(reply)) => match reply.send(worker) {
            Ok(()) => return,
            Err(worker) => worker,
        },
        _ => worker,
    };
    worker.release(false).await;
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
    if let Some(worker) = active.as_mut() {
        if !timeout(
            Duration::from_secs(3),
            worker.matches(&target, &prompt.tools),
        )
        .await
        .unwrap_or(false)
        {
            worker.release(false).await;
            *active = None;
        }
    }
    let worker = match active {
        Some(worker) => worker,
        None => active.insert(server::Worker::new(&target, prompt.tools, session, epoch).await?),
    };
    ensure!(POOL.lock().epoch == epoch, "adapter disabled");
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
    match data {
        server::NativeReply::Complete(data) => protocol::finish(&target, &request, &data),
        server::NativeReply::Unfinished(reason) => Ok(vec![Event::Finish {
            reason,
            usage: None,
        }]),
    }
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
    let run = SESSION
        .try_with(Arc::clone)
        .unwrap_or_else(|_| Run::new(""));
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
        // Receive ownership outside the cancellation select. Otherwise a
        // ready oneshot could drop a live session without retiring it.
        let mut active = take(&run).await;
        let result = tokio::select! {
            biased;
            _=tx.closed()=>None,
            result=dispatch(target,request,&run.session,epoch,&mut output,&mut active)=>Some(result),
            _=idle=>Some(Err(anyhow::anyhow!("generation idle timeout"))),
        };
        if let Some(mut worker) = active {
            match result {
                Some(Ok(events)) if !tx.is_closed() && is_tool_batch(&events) => {
                    let pending = if worker.can_continue() {
                        POOL.lock().reserve_worker(&run, epoch, true)
                    } else {
                        None
                    };
                    drop(tx);
                    drop(run);
                    if let Some(rx) = pending {
                        tokio::join!(output.deliver(events), handoff(rx, worker));
                    } else {
                        tokio::join!(output.deliver(events), worker.release(false));
                    }
                    return;
                }
                Some(Ok(ref events))
                    if matches!(
                        events.last(),
                        Some(Event::Finish {
                            reason: super::schema::FinishReason::Cancelled
                                | super::schema::FinishReason::Incomplete,
                            ..
                        })
                    ) =>
                {
                    worker.release(true).await
                }
                Some(Ok(ref events)) => {
                    worker.release(false).await;
                    if worker.reusable()
                        && !tx.is_closed()
                        && matches!(events.last(), Some(Event::Finish { .. }))
                    {
                        if let Some(rx) = POOL.lock().reserve_worker(&run, epoch, false) {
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
