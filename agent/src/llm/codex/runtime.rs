//! Exclusive leases: at most one reader per child. A parked live thread can
//! only be checked out by its own FutureOS session on the owning runtime.
use super::continuation::{Continuation, Prefix, Reply};
use super::{events, ModelRequest, ModelStreamEvent as Event, Server};
use crate::llm::schema::FinishReason;
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tokio::{
    runtime::{Handle, Id},
    sync::{mpsc, oneshot},
    time::{timeout, timeout_at, Instant},
};

const IDLE: Duration = Duration::from_secs(600);
const MAX_IDLE: usize = 4;
type Checkout = oneshot::Sender<oneshot::Sender<Lease>>;
const MAX_THREADS: usize = 32;
const CLEANUP: Duration = Duration::from_secs(2);
// Avoid spending three full RPC deadlines on silent children. The last
// attempt retains the full cold-start allowance for slow installations.
const INITIALIZE_SECONDS: [u64; 3] = [5, 10, 30];
const STARTUP_ATTEMPTS: usize = INITIALIZE_SECONDS.len();
const STARTUP_BACKOFF: [Duration; STARTUP_ATTEMPTS - 1] =
    [Duration::from_millis(250), Duration::from_millis(500)];

// Only a rendezvous handle lives in global state. The owning runtime drops the
// parked child on shutdown; reset/eviction closes the rendezvous immediately.
struct Pool {
    generation: u64,
    idle: VecDeque<(String, Checkout)>,
    // Never place a session lease in this slot, even after thread/close.
    standby: Option<Checkout>,
    warming: Option<oneshot::Sender<()>>,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    generation: 0,
    idle: VecDeque::new(),
    standby: None,
    warming: None,
});

pub(super) fn forget(session: &str) {
    POOL.lock().idle.retain(|(id, _)| id != session);
}

pub(super) fn generation() -> u64 {
    POOL.lock().generation
}

pub(super) fn reset() {
    let mut pool = POOL.lock();
    pool.generation = pool.generation.wrapping_add(1);
    pool.idle.clear();
    pool.standby = None;
    pool.warming = None;
}

// File metadata is a change detector, not an identity. Additionally compare
// the CLI's current account on checkout; never read or cache credentials.
#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    runtime: Id,
    binary: PathBuf,
    home: PathBuf,
    executable: (SystemTime, u64),
    auth: (SystemTime, u64),
    config: Option<(SystemTime, u64)>,
}

impl Stamp {
    fn read(binary: &Path) -> Option<Self> {
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::utils::home_dir().join(".codex"));
        if !home.is_absolute() {
            return None;
        }
        Self::at(binary, home)
    }

    fn at(binary: &Path, home: PathBuf) -> Option<Self> {
        fn stamp(path: &Path) -> std::io::Result<(SystemTime, u64)> {
            let meta = path.metadata()?;
            Ok((meta.modified()?, meta.len()))
        }
        let config = match stamp(&home.join("config.toml")) {
            Ok(stamp) => Some(stamp),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(Self {
            runtime: Handle::current().id(),
            binary: binary.into(),
            executable: stamp(binary).ok()?,
            auth: stamp(&home.join("auth.json")).ok()?,
            config,
            home,
        })
    }
}

pub(super) struct Lease {
    pub(super) server: Server,
    generation: u64,
    stamp: Option<Stamp>,
    account: Value,
    threads: Vec<String>,
    pub(super) session: String,
    pub(super) continuation: Option<Continuation>,
    pub(super) prefix: Option<Prefix>,
    pub(super) resumed: bool,
    pub(super) tier: Option<String>,
    pub(super) effort: Option<String>,
}

pub(super) enum Start {
    New(Value),
    Continue(String),
}

async fn account(server: &mut Server) -> Result<Value> {
    let value = server
        .call("account/read", json!({"refreshToken":false}))
        .await?;
    ensure!(
        super::account_available(&value),
        "run codex login on the host"
    );
    Ok(value)
}

pub(super) async fn acquire(binary: PathBuf, epoch: u64, session: String) -> Result<Lease> {
    if let Some(mut lease) = take_idle(&session).await {
        if lease.valid_for(&binary, epoch).await {
            replenish(&lease);
            return Ok(lease);
        }
    }
    fresh(binary, epoch, session).await
}

// A host under process-launch pressure can stall *every* new exec before
// initialize. Preserve one independently initialized, threadless child while
// Codex is in use. Never wait for speculative startup or retry it in a loop.
fn replenish(lease: &Lease) {
    if !lease.reusable() {
        return;
    }
    let Some(stamp) = &lease.stamp else { return };
    let epoch = lease.generation;
    let mut pool = POOL.lock();
    if pool.generation != epoch
        || pool.standby.as_ref().is_some_and(|tx| !tx.is_closed())
        || pool.warming.as_ref().is_some_and(|tx| !tx.is_closed())
    {
        return;
    }
    let (cancel, cancelled) = oneshot::channel();
    pool.warming = Some(cancel);
    let stamp = stamp.clone();
    tokio::spawn(async move {
        if Stamp::read(&stamp.binary).as_ref() != Some(&stamp) {
            return;
        }
        let result = tokio::select! {
            _ = cancelled => return,
            result = connect_account(&stamp.binary, epoch, Duration::from_secs(30)) => result,
        };
        let Ok((server, account)) = result else {
            return;
        };
        let spare = Lease::new(server, account, Some(stamp), epoch, String::new());
        let mut pool = POOL.lock();
        if pool.generation == epoch && spare.reusable() {
            pool.standby = Some(spare.handoff());
        }
    });
}

async fn connect_account(binary: &Path, epoch: u64, budget: Duration) -> Result<(Server, Value)> {
    ensure!(generation() == epoch, "Codex adapter was reset");
    let mut server = Server::connect_with_budget(binary.to_path_buf(), budget).await?;
    let account = account(&mut server).await?;
    Ok((server, account))
}

fn retryable_startup(error: &anyhow::Error) -> bool {
    error.is::<super::RoutingTimeout>()
        || error
            .downcast_ref::<super::RpcTimeout>()
            .is_some_and(|e| matches!(e.method.as_str(), "initialize" | "account/read"))
}

pub(super) async fn fresh(binary: PathBuf, epoch: u64, session: String) -> Result<Lease> {
    fresh_with(binary, epoch, session, &INITIALIZE_SECONDS).await
}

async fn fresh_with(
    binary: PathBuf,
    epoch: u64,
    session: String,
    initialize_seconds: &[u64; STARTUP_ATTEMPTS],
) -> Result<Lease> {
    let stamp = Stamp::read(&binary);
    // Startup and account discovery have not submitted any inference input.
    // Retry only their known transient failures and use a new app-server so a
    // late reply cannot cross the retry boundary. A freshly spawned app-server
    // can occasionally stall before its initialize reply while another child
    // starts normally, so allow more than one retry.
    let mut attempt = 1;
    let (server, account) = loop {
        let standby = {
            let mut pool = POOL.lock();
            ensure!(pool.generation == epoch, "Codex adapter was reset");
            pool.standby.take()
        };
        if let Some(tx) = standby {
            if let Some(mut lease) = checkout(tx).await {
                if lease.valid_for(&binary, epoch).await {
                    lease.session = session;
                    replenish(&lease);
                    return Ok(lease);
                }
            }
        }
        let budget = Duration::from_secs(initialize_seconds[attempt - 1]);
        match connect_account(&binary, epoch, budget).await {
            Ok(connected) => break connected,
            Err(error) if attempt < STARTUP_ATTEMPTS && retryable_startup(&error) => {
                tokio::time::sleep(STARTUP_BACKOFF[attempt - 1]).await;
                attempt += 1;
                tracing::debug!(%error, attempt, "retrying Codex app-server startup");
            }
            Err(error) => return Err(error),
        }
    };
    let lease = Lease::new(server, account, stamp, epoch, session);
    replenish(&lease);
    Ok(lease)
}

async fn take_idle(session: &str) -> Option<Lease> {
    let idle = {
        let mut pool = POOL.lock();
        let pos = pool.idle.iter().position(|(key, _)| key == session)?;
        pool.idle.remove(pos)?.1
    };
    checkout(idle).await
}

async fn checkout(idle: Checkout) -> Option<Lease> {
    let (tx, rx) = oneshot::channel();
    idle.send(tx).ok()?;
    timeout(Duration::from_secs(1), rx).await.ok()?.ok()
}

impl Lease {
    fn new(
        server: Server,
        account: Value,
        stamp: Option<Stamp>,
        epoch: u64,
        session: String,
    ) -> Self {
        Self {
            server,
            generation: epoch,
            stamp,
            account,
            threads: Vec::new(),
            resumed: false,
            tier: None,
            effort: None,
            session,
            prefix: None,
            continuation: None,
        }
    }

    async fn valid_for(&mut self, binary: &Path, epoch: u64) -> bool {
        self.generation == epoch
            && self.stamp.is_some()
            && self.stamp == Stamp::read(binary)
            && matches!(self.server._child.try_wait(), Ok(None))
            && matches!(timeout(CLEANUP, account(&mut self.server)).await,
                Ok(Ok(current)) if current == self.account)
            && generation() == epoch
    }

    pub(super) fn check_thread(&mut self, thread: &str) -> Result<()> {
        ensure!(generation() == self.generation, "Codex adapter was reset");
        ensure!(
            !self.threads.iter().any(|id| id == thread),
            "Codex reused an ephemeral thread"
        );
        if let Some(stamp) = &self.stamp {
            ensure!(
                Stamp::read(&stamp.binary).as_ref() == Some(stamp),
                "Codex installation or login changed; retry"
            );
        }
        self.threads.push(thread.to_owned());
        Ok(())
    }

    fn reusable(&self) -> bool {
        // API keys, custom providers and opaque credential stores have no
        // reliable portable identity/change signal. Keep them one-shot.
        !(self.stamp.is_none()
            || self.threads.len() >= MAX_THREADS
            || self.account["account"]["type"] != "chatgpt"
            || ![&self.account["userId"], &self.account["account"]["email"]]
                .iter()
                .any(|v| v.as_str().is_some_and(|s| !s.is_empty())))
    }

    fn park(self) {
        if !self.reusable() {
            return;
        }
        let mut pool = POOL.lock();
        if pool.generation != self.generation {
            return;
        }
        pool.idle
            .retain(|(key, idle)| key != &self.session && !idle.is_closed());
        if pool.idle.len() >= MAX_IDLE {
            pool.idle.pop_front();
        }
        pool.idle.push_back((self.session.clone(), self.handoff()));
    }

    fn handoff(mut self) -> Checkout {
        let (tx, rx) = oneshot::channel::<oneshot::Sender<Lease>>();
        tokio::spawn(async move {
            tokio::select! {
                _ = self.server._child.wait() => (),
                _ = tokio::time::sleep(IDLE) => (),
                reply = rx => if let Ok(reply) = reply { let _ = reply.send(self); },
            }
        });
        tx
    }

    pub(super) async fn inject(
        mut self,
        thread: &str,
        history: Vec<Value>,
        effort: &str,
        request: &ModelRequest,
        tx: &mpsc::Sender<Event>,
    ) -> Result<()> {
        self.server
            .call(
                "thread/inject_items",
                json!({"threadId":thread,"items":Value::Array(history)}),
            )
            .await?;
        self.infer(
            thread,
            Start::New(super::turn_params(thread, effort)),
            request,
            tx,
        )
        .await
    }

    pub(super) async fn infer(
        mut self,
        thread: &str,
        start: Start,
        request: &ModelRequest,
        tx: &mpsc::Sender<Event>,
    ) -> Result<()> {
        // A notification or dynamic request can beat the turn/start response.
        // Buffer only until we know the authoritative turn id. Injection also
        // emits raw copies of the history; never replay those as live calls.
        ensure!(generation() == self.generation, "Codex adapter was reset");
        let mut early = std::collections::VecDeque::new();
        let turn = match start {
            Start::Continue(turn) => turn,
            Start::New(params) => {
                let started = self
                    .server
                    .call_with("turn/start", params, |frame| {
                        if frame["method"] == "rawResponseItem/completed"
                            && (frame["params"]["item"]["type"] != "function_call"
                                || frame["params"]["turnId"] == "auto-compact-0")
                        {
                            return Ok(());
                        }
                        ensure!(early.len() < 512, "too many events before Codex turn/start");
                        early.push_back(frame);
                        Ok(())
                    })
                    .await?;
                started["turn"]["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .context("missing Codex turn ID")?
                    .to_owned()
            }
        };
        let turn = turn.as_str();
        let mut state = events::Turn::new(turn.to_owned());
        state.resumed = self.resumed;
        state.tier.clone_from(&self.tier);
        state.effort.clone_from(&self.effort);
        let mut reply = Reply::default();
        let content_idle = Duration::from_secs(super::super::llm_idle_timeout_secs());
        let mut deadline = Instant::now() + content_idle;
        let mut batch_end = None;
        loop {
            let frame = match early.pop_front() {
                Some(frame) => Some(frame),
                None if Instant::now() >= deadline && state.pending_calls() > 0 => None,
                None if Instant::now() >= deadline => {
                    return Err(response_timeout_error(batch_end.is_some(), content_idle))
                }
                None => match timeout_at(deadline, self.server.next()).await {
                    Ok(result) => Some(result?),
                    Err(_) if state.pending_calls() > 0 => None,
                    Err(_) => {
                        return Err(response_timeout_error(batch_end.is_some(), content_idle))
                    }
                },
            };
            let before = state.pending_calls();
            let mut output = match frame {
                Some(frame) => {
                    let output = state.decode(&frame, thread, request)?;
                    reply.request(&frame)?;
                    output
                }
                None => state.finish_calls()?,
            };
            reply.record(&output);
            if let Some(Event::Finish { reason, .. }) = output.last() {
                // Without raw response accounting the only available number
                // may be cumulative. Keep such servers on fresh threads.
                // Viewed images disappear from the host projection at the next
                // user turn. Retire that thread on completion, but keep the
                // checked child warm. Pending tools still need the same thread.
                let temporary_views = *reason == FinishReason::Stop
                    && request.messages.iter().any(super::is_view_observation);
                if !temporary_views
                    && matches!(reason, FinishReason::Stop | FinishReason::ToolCalls)
                    && self.reusable()
                    && state.can_resume()
                {
                    if let Some(prefix) = self.prefix.take() {
                        self.continuation = Some(reply.finish(prefix, thread, turn)?);
                        self.park();
                        return publish(tx, output).await;
                    }
                }
                self.prefix = None;
                // Interrupt instead of acknowledging any calls. This also
                // flushes usage on servers that send it only at turn end.
                if matches!(
                    timeout(CLEANUP, self.close_thread(thread, turn, &mut output)).await,
                    Ok(Ok(()))
                ) {
                    // The next checkout will start a new thread; its fallback
                    // token counts are no longer cumulative over an old one.
                    self.resumed = false;
                    self.park();
                } else {
                    drop(self);
                }
                return publish(tx, output).await;
            }
            if state.pending_calls() > before || (batch_end.is_none() && state.awaiting_requests())
            {
                // Older CLIs may lack raw completion events. Give them a
                // bounded quiet window, with a hard cap even under chatter.
                let now = Instant::now();
                let cap = *batch_end.get_or_insert(now + Duration::from_secs(15));
                let grace = if state.has_raw_calls() {
                    Duration::from_secs(5)
                } else {
                    Duration::from_millis(750)
                };
                deadline = cap.min(now + grace);
            } else if batch_end.is_none() && !output.is_empty() {
                deadline = Instant::now() + content_idle;
            }
            publish(tx, output).await?;
        }
    }

    async fn close_thread(&mut self, thread: &str, turn: &str, output: &mut [Event]) -> Result<()> {
        let Some(Event::Finish { reason, usage }) = output.last_mut() else {
            anyhow::bail!("missing Codex finish");
        };
        let mut capture = |frame: Value| {
            ensure!(
                frame.get("id").is_none(),
                "unexpected request during cleanup"
            );
            let p = &frame["params"];
            if frame["method"] == "thread/tokenUsage/updated"
                && p["threadId"] == thread
                && p["turnId"] == turn
            {
                if let Some(current) = events::reported_usage(p, self.resumed) {
                    usage.get_or_insert_default().merge_later_chunk(&current);
                }
            }
            Ok(())
        };
        if *reason == FinishReason::ToolCalls {
            self.server
                .call_with(
                    "turn/interrupt",
                    json!({"threadId":thread,"turnId":turn}),
                    &mut capture,
                )
                .await?;
        }
        let result = self
            .server
            .call_with("thread/unsubscribe", json!({"threadId":thread}), capture)
            .await?;
        ensure!(
            result["status"] == "unsubscribed",
            "Codex thread still subscribed"
        );
        Ok(())
    }
}

/// A quiet batch grace is a protocol stall, not the content-idle timeout the
/// run loop retries; keep it distinguishable.
fn response_timeout_error(in_tool_batch: bool, content_idle: Duration) -> anyhow::Error {
    if in_tool_batch {
        anyhow::anyhow!("Codex response timed out")
    } else {
        super::idle_timeout_error(content_idle.as_secs())
    }
}

async fn publish(tx: &mpsc::Sender<Event>, events: Vec<Event>) -> Result<()> {
    for event in events {
        timeout(Duration::from_secs(30), tx.send(event))
            .await
            .context("Codex stream stalled")?
            .map_err(|_| anyhow::anyhow!("stream closed"))?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod standby_tests;

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::TEST_POOL;
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn cold_account_setup_retries_transient_startup_but_not_authentication() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = TEST_POOL.lock().await;
        for (mode, attempts) in [
            ("recover", 2),
            ("recover-late", 3),
            ("timeout", 3),
            ("login", 1),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("fake-codex");
            std::fs::write(binary.with_extension("mode"), mode).unwrap();
            std::fs::write(&binary, r#"#!/bin/sh
set -eu
read_msg() { IFS= read -r line; printf '%s\n' "$line" >> "$0.requests"; }
read_msg
printf '%s\n' '{"id":1,"result":{}}'
read_msg
read_msg
mode=$(cat "$0.mode")
n=0
if [ -f "$0.attempts" ]; then n=$(cat "$0.attempts"); fi
n=$((n + 1))
printf '%s' "$n" > "$0.attempts"
if [ "$mode" = login ]; then
    printf '%s\n' '{"id":2,"error":{"code":401,"message":"private account data"}}'
elif [ "$mode" = timeout ] \
    || { [ "$mode" = recover ] && [ "$n" -le 1 ]; } \
    || { [ "$mode" = recover-late ] && [ "$n" -le 2 ]; }; then
    printf '%s\n' '{"id":2,"error":{"message":"workspace routing discovery timed out: private account data"}}'
else
    printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt"}}}'
fi
"#).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
            // The fake app-server answers immediately, but a real child start
            // under full-suite process-launch load can outlast the 5s first
            // attempt. A timed-out handshake would truncate the transcript and
            // consume an attempt, so keep the fake handshakes well inside
            // their budget.
            let result = fresh_with(
                binary.clone(),
                generation(),
                String::new(),
                &[60; STARTUP_ATTEMPTS],
            )
            .await;
            if matches!(mode, "recover" | "recover-late") {
                assert!(
                    result.is_ok(),
                    "routing timeout should recover on a new child ({mode})"
                );
            } else {
                let error = result.err().expect("startup should fail");
                assert_eq!(
                    error.is::<super::super::LoginRequired>(),
                    mode == "login",
                    "{error}"
                );
                assert_eq!(
                    error.is::<super::super::RoutingTimeout>(),
                    mode == "timeout",
                    "{error}"
                );
                assert!(!error.to_string().contains("private account data"));
            }
            let requests = std::fs::read_to_string(binary.with_extension("requests")).unwrap();
            let methods: Vec<String> = requests
                .lines()
                .map(|line| {
                    serde_json::from_str::<Value>(line).unwrap()["method"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect();
            assert_eq!(
                methods,
                ["initialize", "initialized", "account/read"].repeat(attempts),
                "{mode}"
            );
        }
    }

    #[test]
    fn only_startup_handshake_failures_are_retryable() {
        let rpc = |method: &str| -> anyhow::Error {
            super::super::RpcTimeout {
                method: method.into(),
            }
            .into()
        };
        assert!(retryable_startup(&rpc("initialize")));
        assert!(retryable_startup(&rpc("account/read")));
        assert!(!retryable_startup(&rpc("thread/start")));
        assert!(retryable_startup(&super::super::RoutingTimeout.into()));
        assert!(!retryable_startup(&super::super::LoginRequired.into()));
    }

    #[tokio::test]
    async fn forgetting_a_session_releases_only_its_own_parked_thread() {
        let _serial = super::super::TEST_POOL.lock().await;
        let (first, mut rx1) = oneshot::channel();
        let (second, mut rx2) = oneshot::channel();
        let id1 = crate::utils::generate_id();
        let id2 = crate::utils::generate_id();
        POOL.lock()
            .idle
            .extend([(id1.clone(), first), (id2.clone(), second)]);
        crate::llm::forget_cli_session(&id1);
        assert!(matches!(
            rx1.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        crate::llm::forget_cli_session(&id2);
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    #[tokio::test]
    async fn change_detection_requires_file_backed_auth_and_tracks_config_and_binary() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("codex");
        let auth = temp.path().join("auth.json");
        std::fs::write(&binary, "executable").unwrap();
        let stamp = || Stamp::at(&binary, temp.path().to_owned());
        assert!(stamp().is_none());
        std::fs::write(&auth, "fixture").unwrap();
        let first = stamp().unwrap();
        assert!(stamp() == Some(first));
        let login = stamp();
        std::fs::write(&auth, "different login").unwrap();
        assert!(stamp() != login);
        let account = stamp();
        std::fs::write(temp.path().join("config.toml"), "").unwrap();
        assert!(stamp() != account);
        let config = stamp();
        std::fs::write(&binary, "replacement").unwrap();
        assert!(stamp() != config);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resumes_the_same_process_and_thread_with_only_the_new_response_usage() {
        let _serial = TEST_POOL.lock().await;
        reset();
        use crate::types::{AgentMessage, ContentBlock, FunctionDef, ToolDef};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("fake-codex");
        std::fs::write(&binary, r#"#!/bin/sh
set -eu
read_msg() { IFS= read -r line || [ -n "$line" ]; printf '%s\n' "$line" >> "$0.log"; }
read_msg
echo '{"id":1,"result":{}}'
read_msg
read_msg
cat <<'JSON'
{"method":"rawResponseItem/completed","params":{"threadId":"t","turnId":"u","item":{"type":"function_call","call_id":"c1"}}}
{"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","responseId":"r1","usage":{"inputTokens":100,"cachedInputTokens":50,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":110}}}
{"id":2,"result":{"turn":{"id":"u"}}}
{"method":"item/tool/call","id":7,"params":{"threadId":"t","turnId":"u","callId":"c1","tool":"read","arguments":{}}}
JSON
read_msg
cat <<'JSON'
{"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","responseId":"r2","usage":{"inputTokens":200,"cachedInputTokens":100,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":210}}}
{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"last":{"inputTokens":200,"cachedInputTokens":100,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":210},"total":{"inputTokens":300,"cachedInputTokens":150,"cacheWriteInputTokens":40,"outputTokens":20,"totalTokens":630}}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","id":"m2","text":"done"}}}
{"method":"turn/completed","params":{"threadId":"t","turnId":"u","turn":{"id":"u","status":"completed"}}}
JSON
read_msg
cat <<'JSON'
{"id":3,"result":{"turn":{"id":"v"}}}
{"method":"rawResponse/completed","params":{"threadId":"t","turnId":"v","responseId":"r3","usage":{"inputTokens":300,"outputTokens":10,"totalTokens":310}}}
{"method":"turn/completed","params":{"threadId":"t","turnId":"v","turn":{"id":"v","status":"completed"}}}
JSON
read_msg
echo '{"id":4,"result":{"status":"unsubscribed"}}'
read_msg
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(dir.path().join("auth.json"), "fixture").unwrap();
        let server = Server::connect(binary.clone()).await.unwrap();
        let pid = server._child.id().unwrap();
        let request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![ToolDef {
                tool_type: "function".into(),
                function: FunctionDef {
                    name: "read".into(),
                    description: String::new(),
                    parameters: json!({}),
                },
            }],
        };
        let user =
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]});
        let lease = Lease {
            generation: generation(),
            server,
            threads: vec!["t".into()],
            resumed: false,
            tier: None,
            effort: None,
            session: "s".into(),
            prefix: Some(Prefix::new(&json!({}), "", std::slice::from_ref(&user))),
            continuation: None,
            stamp: Stamp::at(&binary, dir.path().to_owned()),
            account: json!({"account":{"type":"chatgpt"}, "userId":"fixture"}),
        };
        let (tx, mut rx) = mpsc::channel(32);
        timeout(
            Duration::from_secs(4),
            lease.infer("t", Start::New(json!({})), &request, &tx),
        )
        .await
        .unwrap()
        .unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(
            matches!(events.last(), Some(Event::Finish { reason: FinishReason::ToolCalls, usage: Some(u) }) if u.prompt_tokens == 100 && u.total_tokens == 110)
        );
        assert!(take_idle("other").await.is_none());
        let mut lease = take_idle("s").await.unwrap();
        assert_eq!(lease.server._child.id(), Some(pid));
        let previous = lease.continuation.take().unwrap();
        assert_eq!(
            (previous.thread.as_str(), previous.turn.as_str()),
            ("t", "u")
        );
        let request2 = ModelRequest {
            messages: vec![AgentMessage {
                role: "tool".into(),
                content: vec![ContentBlock::tool_result("c1", "ok", false)],
                ..Default::default()
            }],
            ..request.clone()
        };
        let history = vec![
            user,
            json!({"type":"function_call","name":"read","call_id":"c1","arguments":"{}"}),
            json!({"type":"function_call_output","call_id":"c1","output":"ok"}),
        ];
        let (super::super::continuation::Resume::Answer(answers), prefix) = previous
            .resume(&json!({}), "", &history, &request2)
            .unwrap()
        else {
            panic!("expected a tool answer");
        };
        assert_eq!(answers.len(), 1);
        for answer in answers {
            lease.server.send(answer).await.unwrap();
        }
        lease.prefix = Some(prefix);
        lease.resumed = true;
        timeout(
            Duration::from_secs(4),
            lease.infer("t", Start::Continue("u".into()), &request2, &tx),
        )
        .await
        .unwrap()
        .unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::TextDelta { text, .. } if text == "done")));
        assert!(
            matches!(events.last(), Some(Event::Finish { reason: FinishReason::Stop, usage: Some(u) }) if u.prompt_tokens == 200 && u.completion_tokens == 10 && u.total_tokens == 210 && u.cache_read_tokens == Some(100) && u.cache_write_tokens == Some(20))
        );
        assert!(take_idle("other").await.is_none());
        let mut parked = take_idle("s").await.unwrap();
        assert_eq!(parked.server._child.id(), Some(pid));
        let next = parked.continuation.take().unwrap();
        let mut history = history;
        history.push(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}));
        parked.park();
        let mut reused = take_idle("s").await.unwrap();
        assert_eq!(reused.server._child.id(), Some(pid));
        history.push(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"next"}]}),
        );
        let mut next_request = request2;
        let resumed = next.resume(&json!({}), "", &history, &next_request);
        assert!(matches!(
            resumed,
            Some((super::super::continuation::Resume::Inject(4), _))
        ));
        // A final reply after a temporary view must keep only a clean
        // process, not a continuation containing pixels from a previous run.
        reused.prefix = Some(resumed.unwrap().1);
        next_request.messages.push(AgentMessage {
            role: "user".into(),
            metadata: Some(serde_json::Map::from_iter([(
                "viewImage".into(),
                json!(["image-call"]),
            )])),
            ..Default::default()
        });
        reused
            .infer("t", Start::New(json!({})), &next_request, &tx)
            .await
            .unwrap();
        assert!(
            matches!(rx.try_recv(), Ok(Event::Finish{usage: Some(u), ..}) if u.total_tokens == 310)
        );
        let mut clean = take_idle("s").await.unwrap();
        assert_eq!(clean.server._child.id(), Some(pid));
        assert!(!clean.resumed && clean.continuation.is_none() && clean.prefix.is_none());
        assert!(clean.reusable());
        assert_eq!(clean.threads, ["t"]);
        assert!(clean.check_thread("t").is_err());
        // This fixture uses a synthetic home, not the caller's CODEX_HOME.
        // Recycling the process must not drop the identity check on a new thread.
        assert!(clean
            .check_thread("fresh")
            .unwrap_err()
            .to_string()
            .contains("installation or login changed"));
        let log = std::fs::read_to_string(binary.with_extension("log")).unwrap();
        let methods: Vec<_> = log
            .lines()
            .filter_map(|line| {
                let frame: Value = serde_json::from_str(line).unwrap();
                frame["method"].as_str().map(str::to_owned)
            })
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "initialized",
                "turn/start",
                "turn/start",
                "thread/unsubscribe"
            ]
        );
        reset();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_resumes_a_session_and_accounts_each_response_once() {
        use crate::types::{AgentMessage, ContentBlock, FunctionDef, ToolDef};
        use std::os::unix::fs::PermissionsExt;
        // PATH, CODEX_HOME and the parked lease belong to this fixture alone.
        if crate::test_support::reexec_env_test() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("codex");
        std::fs::write(&binary, r#"#!/bin/sh
set -eu
if [ "$1" = --fixture-ready ]; then exit 0; fi
# Only the foreground child's transcript belongs to this assertion.
log="$0.log"
if [ -f "$log" ]; then log="$0.standby"; fi
read_msg() { IFS= read -r line || [ -n "$line" ]; printf '%s\n' "$line" >> "$log"; }
read_msg
echo '{"id":1,"result":{}}'
read_msg
read_msg
echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"t@example.com"},"userId":"user","requiresOpenaiAuth":true}}'
read_msg
echo '{"id":3,"result":{"isolatedDynamicTools":true,"model":"test-model","thread":{"ephemeral":true,"id":"t1"}}}'
read_msg
echo '{"id":4,"result":{}}'
read_msg
cat <<'JSON'
{"method":"rawResponseItem/completed","params":{"threadId":"t1","turnId":"u1","item":{"type":"function_call","call_id":"c1"}}}
{"method":"rawResponse/completed","params":{"threadId":"t1","turnId":"u1","responseId":"r1","usage":{"inputTokens":100,"cachedInputTokens":50,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":110}}}
{"id":5,"result":{"turn":{"id":"u1"}}}
{"method":"item/tool/call","id":7,"params":{"threadId":"t1","turnId":"u1","callId":"c1","tool":"read","arguments":{}}}
JSON
read_msg
echo '{"id":6,"result":{"account":{"type":"chatgpt","email":"t@example.com"},"userId":"user","requiresOpenaiAuth":true}}'
read_msg
cat <<'JSON'
{"method":"rawResponse/completed","params":{"threadId":"t1","turnId":"u1","responseId":"r2","usage":{"inputTokens":200,"cachedInputTokens":100,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":210}}}
{"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u1","tokenUsage":{"last":{"inputTokens":200,"cachedInputTokens":100,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":210},"total":{"inputTokens":300,"cachedInputTokens":150,"cacheWriteInputTokens":40,"outputTokens":20,"totalTokens":630}}}}
{"method":"item/completed","params":{"threadId":"t1","turnId":"u1","item":{"type":"agentMessage","id":"m2","text":"done"}}}
{"method":"turn/completed","params":{"threadId":"t1","turnId":"u1","turn":{"id":"u1","status":"completed"}}}
JSON
read_msg
echo '{"id":7,"result":{"account":{"type":"chatgpt","email":"t@example.com"},"userId":"user","requiresOpenaiAuth":true}}'
read_msg
echo '{"id":8,"result":{}}'
read_msg
cat <<'JSON'
{"id":9,"result":{"turn":{"id":"u2"}}}
{"method":"rawResponse/completed","params":{"threadId":"t1","turnId":"u2","responseId":"r3","usage":{"inputTokens":300,"cachedInputTokens":150,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":310}}}
{"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u2","tokenUsage":{"last":{"inputTokens":300,"cachedInputTokens":150,"cacheWriteInputTokens":20,"outputTokens":10,"totalTokens":310},"total":{"inputTokens":600,"cachedInputTokens":300,"cacheWriteInputTokens":60,"outputTokens":30,"totalTokens":940}}}}
{"method":"item/completed","params":{"threadId":"t1","turnId":"u2","item":{"type":"agentMessage","id":"m3","text":"again"}}}
{"method":"turn/completed","params":{"threadId":"t1","turnId":"u2","turn":{"id":"u2","status":"completed"}}}
JSON
read_msg
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(dir.path().join("auth.json"), "fixture").unwrap();
        // Pay the OS's first execution of the new script before the RPC
        // budget starts. This mode never reads or records a protocol frame.
        assert!(std::process::Command::new(&binary)
            .arg("--fixture-ready")
            .status()
            .unwrap()
            .success());
        let path = format!(
            "{}:{}",
            dir.path().display(),
            std::env::var_os("PATH")
                .unwrap_or_default()
                .to_string_lossy()
        );
        std::env::set_var("PATH", &path);
        std::env::set_var("CODEX_HOME", dir.path());
        let row = super::super::model(&json!({"model":"test-model"})).unwrap();
        let target =
            super::super::ResolvedModelTarget::from_model(&row, String::new(), None, None).unwrap();
        let tool = ToolDef {
            tool_type: "function".into(),
            function: FunctionDef {
                name: "read".into(),
                description: String::new(),
                parameters: json!({}),
            },
        };
        let user = AgentMessage {
            role: "user".into(),
            content: vec![ContentBlock::text("hello")],
            ..Default::default()
        };
        let first = ModelRequest {
            model: "test-model".into(),
            system_prompt: "sys".into(),
            messages: vec![user.clone()],
            tools: vec![tool.clone()],
        };
        let (tx, mut rx) = mpsc::channel(64);
        timeout(
            Duration::from_secs(4),
            super::super::run(&target, &first, &tx, generation(), "s".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ToolInputEnd { id, .. } if id == "c1")));
        assert!(
            matches!(events.last(), Some(Event::Finish { reason: FinishReason::ToolCalls, usage: Some(u) }) if u.total_tokens == 110)
        );
        let second = ModelRequest {
            messages: vec![
                user,
                AgentMessage {
                    role: "assistant".into(),
                    content: vec![ContentBlock::tool_call(
                        "c1",
                        "read",
                        json!({}),
                        Default::default(),
                    )],
                    ..Default::default()
                },
                AgentMessage {
                    role: "tool".into(),
                    content: vec![ContentBlock::tool_result("c1", "ok", false)],
                    ..Default::default()
                },
            ],
            ..first.clone()
        };
        let (tx, mut rx) = mpsc::channel(64);
        timeout(
            Duration::from_secs(4),
            super::super::run(&target, &second, &tx, generation(), "s".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::TextDelta { text, .. } if text == "done")));
        assert!(
            matches!(events.last(), Some(Event::Finish { reason: FinishReason::Stop, usage: Some(u) }) if u.total_tokens == 210 && u.cache_read_tokens == Some(100) && u.cache_write_tokens == Some(20))
        );
        let next = ModelRequest {
            messages: vec![
                second.messages[0].clone(),
                second.messages[1].clone(),
                second.messages[2].clone(),
                AgentMessage {
                    role: "assistant".into(),
                    content: vec![ContentBlock::text("done")],
                    ..Default::default()
                },
                AgentMessage {
                    role: "user".into(),
                    content: vec![ContentBlock::text("next")],
                    ..Default::default()
                },
            ],
            ..first.clone()
        };
        let (tx, mut rx) = mpsc::channel(64);
        timeout(
            Duration::from_secs(4),
            super::super::run(&target, &next, &tx, generation(), "s".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::TextDelta { text, .. } if text == "again")));
        assert!(
            matches!(events.last(), Some(Event::Finish { reason: FinishReason::Stop, usage: Some(u) }) if u.total_tokens == 310)
        );
        let log = std::fs::read_to_string(binary.with_extension("log")).unwrap();
        let injects: Vec<_> = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|frame| frame["method"] == "thread/inject_items")
            .collect();
        assert_eq!(injects.len(), 2);
        assert_eq!(
            injects[1]["params"]["items"],
            json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"next"}]}])
        );
        let methods: Vec<_> = log
            .lines()
            .filter_map(|line| {
                let frame: Value = serde_json::from_str(line).unwrap();
                frame["method"].as_str().map(str::to_owned)
            })
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "initialized",
                "account/read",
                "thread/start",
                "thread/inject_items",
                "turn/start",
                "account/read",
                "account/read",
                "thread/inject_items",
                "turn/start"
            ]
        );
        reset();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn early_calls_are_grouped_in_model_order_and_interrupted_not_answered() {
        let _serial = TEST_POOL.lock().await;
        use crate::types::{FunctionDef, ToolDef};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("fake-codex");
        std::fs::write(&binary, r#"#!/bin/sh
set -eu
read_msg() { IFS= read -r line; printf '%s\n' "$line" >> "$0.log"; }
read_msg
echo '{"id":1,"result":{}}'
read_msg
read_msg
cat <<'JSON'
{"method":"rawResponseItem/completed","params":{"threadId":"t","turnId":"auto-compact-0","item":{"type":"function_call","call_id":"historic"}}}
{"method":"rawResponseItem/completed","params":{"threadId":"t","turnId":"u","item":{"type":"function_call","call_id":"a"}}}
{"method":"rawResponseItem/completed","params":{"threadId":"t","turnId":"u","item":{"type":"function_call","call_id":"b"}}}
{"method":"item/tool/call","id":2,"params":{"threadId":"t","turnId":"u","callId":"b","tool":"read","arguments":{"path":"second"}}}
{"id":2,"result":{"turn":{"id":"u"}}}
{"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","usage":{"totalTokens":41}}}
{"method":"item/tool/call","id":3,"params":{"threadId":"t","turnId":"u","callId":"a","tool":"read","arguments":{"path":"first"}}}
JSON
read_msg
echo '{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"total":{"totalTokens":42,"cachedInputTokens":3}}}}'
echo '{"id":3,"result":{}}'
read_msg
echo '{"id":4,"result":{"status":"unsubscribed"}}'
read_msg
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::connect(binary.clone()).await.unwrap();
        let pid = server._child.id().unwrap();
        std::fs::write(dir.path().join("auth.json"), "fixture").unwrap();
        let lease = Lease {
            generation: generation(),
            server,
            threads: vec!["t".into()],
            resumed: false,
            tier: None,
            effort: None,
            session: String::new(),
            prefix: None,
            continuation: None,
            stamp: Stamp::at(&binary, dir.path().to_owned()),
            account: json!({"account":{"type":"chatgpt"}, "userId":"fixture"}),
        };
        let request = ModelRequest {
            model: "test".into(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![ToolDef {
                tool_type: "function".into(),
                function: FunctionDef {
                    name: "read".into(),
                    description: String::new(),
                    parameters: json!({}),
                },
            }],
        };
        let (tx, mut rx) = mpsc::channel(8);
        timeout(
            Duration::from_secs(4),
            lease.infer("t", Start::New(json!({})), &request, &tx),
        )
        .await
        .unwrap()
        .unwrap();
        let mut reused = take_idle("").await.unwrap();
        assert_eq!(reused.server._child.id(), Some(pid));
        assert!(reused.check_thread("t").is_err());
        reused.park();
        reset();
        assert!(take_idle("").await.is_none());
        for (i, expected) in ["a", "b"].into_iter().enumerate() {
            assert!(matches!(rx.try_recv(), Ok(Event::ToolInputStart { index, .. }) if index == i));
            assert!(
                matches!(rx.try_recv(), Ok(Event::ToolInputEnd { id, index, .. }) if id == expected && index == i)
            );
        }
        assert!(
            matches!(rx.try_recv(), Ok(Event::Finish {reason: FinishReason::ToolCalls, usage: Some(u)}) if u.total_tokens == 42 && u.cache_read_tokens == Some(3))
        );
        assert!(rx.try_recv().is_err());
        let log = std::fs::read_to_string(binary.with_extension("log")).unwrap();
        let methods: Vec<_> = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["method"].clone())
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "initialized",
                "turn/start",
                "turn/interrupt",
                "thread/unsubscribe"
            ]
        );
    }
}
