//! An exclusive lease, never a shared reader or a conversation cache. A child
//! must leave its last thread successfully before it can serve another request.
use super::{events, ModelRequest, ModelStreamEvent as Event, Server};
use crate::llm::schema::FinishReason;
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tokio::{
    runtime::{Handle, Id},
    sync::{mpsc, oneshot},
    time::{timeout, timeout_at, Instant},
};

const IDLE: Duration = Duration::from_secs(45);
const MAX_THREADS: usize = 32;
const CLEANUP: Duration = Duration::from_secs(2);

// Only a rendezvous handle lives in global state. The owning runtime drops the
// parked child on shutdown; reset/eviction closes the rendezvous immediately.
struct Pool {
    generation: u64,
    idle: Option<oneshot::Sender<oneshot::Sender<Lease>>>,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    generation: 0,
    idle: None,
});

pub(super) fn generation() -> u64 {
    POOL.lock().generation
}

pub(super) fn reset() {
    let mut pool = POOL.lock();
    pool.generation = pool.generation.wrapping_add(1);
    pool.idle = None;
}

// File metadata is a change detector, not an identity. Additionally compare
// the CLI's current account on checkout; never read or cache credentials.
#[derive(PartialEq, Eq)]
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
}

async fn account(server: &mut Server) -> Result<Value> {
    let value = server
        .call("account/read", json!({"refreshToken":false}))
        .await?;
    ensure!(
        !value["account"].is_null() || value["requiresOpenaiAuth"] == false,
        "run codex login on the host"
    );
    Ok(value)
}

pub(super) async fn acquire(binary: PathBuf, epoch: u64) -> Result<Lease> {
    let stamp = Stamp::read(&binary);
    if let Some(mut lease) = take_idle().await {
        if lease.generation == epoch
            && lease.stamp == stamp
            && matches!(lease.server._child.try_wait(), Ok(None))
            && matches!(timeout(CLEANUP, account(&mut lease.server)).await,
                Ok(Ok(current)) if current == lease.account)
            && generation() == epoch
        {
            return Ok(lease);
        }
    }
    // Never replay a turn on failure. A stale or dead process can be replaced
    // here because it has not yet received any of this inference's input.
    ensure!(generation() == epoch, "Codex adapter was reset");
    let mut server = Server::connect(binary).await?;
    let account = account(&mut server).await?;
    Ok(Lease {
        server,
        generation: epoch,
        stamp,
        account,
        threads: Vec::new(),
    })
}

async fn take_idle() -> Option<Lease> {
    let idle = POOL.lock().idle.take()?;
    let (tx, rx) = oneshot::channel();
    idle.send(tx).ok()?;
    timeout(Duration::from_secs(1), rx).await.ok()?.ok()
}

impl Lease {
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

    fn park(mut self) {
        // API keys, custom providers and opaque credential stores have no
        // reliable portable identity/change signal. Keep them one-shot.
        if self.stamp.is_none()
            || self.threads.len() >= MAX_THREADS
            || self.account["account"]["type"] != "chatgpt"
            || ![&self.account["userId"], &self.account["account"]["email"]]
                .iter()
                .any(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        {
            return;
        }
        let (tx, rx) = oneshot::channel();
        let mut pool = POOL.lock();
        if pool.generation != self.generation {
            return;
        }
        pool.idle = Some(tx);
        tokio::spawn(async move {
            tokio::select! {
                _ = self.server._child.wait() => (),
                _ = tokio::time::sleep(IDLE) => (),
                reply = rx => if let Ok(reply) = reply { let _ = reply.send(self); },
            }
        });
    }

    pub(super) async fn infer(
        mut self,
        thread: &str,
        params: Value,
        request: &ModelRequest,
        tx: &mpsc::Sender<Event>,
    ) -> Result<()> {
        // A notification or dynamic request can beat the turn/start response.
        // Buffer only until we know the authoritative turn id. Injection also
        // emits raw copies of the history; never replay those as live calls.
        ensure!(generation() == self.generation, "Codex adapter was reset");
        let mut early = std::collections::VecDeque::new();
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
        let turn = started["turn"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("missing Codex turn ID")?;
        let mut state = events::Turn::new(turn.to_owned());
        let content_idle = Duration::from_secs(super::super::llm_idle_timeout_secs());
        let mut deadline = Instant::now() + content_idle;
        let mut batch_end = None;
        loop {
            let frame = match early.pop_front() {
                Some(frame) => Some(frame),
                None if Instant::now() >= deadline && state.pending_calls() > 0 => None,
                None if Instant::now() >= deadline => anyhow::bail!("Codex response timed out"),
                None => match timeout_at(deadline, self.server.next()).await {
                    Ok(result) => Some(result?),
                    Err(_) if state.pending_calls() > 0 => None,
                    Err(_) => anyhow::bail!("Codex response timed out"),
                },
            };
            let before = state.pending_calls();
            let mut output = match frame {
                Some(frame) => state.decode(&frame, thread, request)?,
                None => state.finish_calls()?,
            };
            if matches!(output.last(), Some(Event::Finish { .. })) {
                // Interrupt instead of acknowledging any calls. This also
                // flushes usage on servers that send it only at turn end.
                if matches!(
                    timeout(CLEANUP, self.close_thread(thread, turn, &mut output)).await,
                    Ok(Ok(()))
                ) {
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
                if let Some(total) = events::usage(&p["tokenUsage"]["total"]) {
                    *usage = Some(total);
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

async fn publish(tx: &mpsc::Sender<Event>, events: Vec<Event>) -> Result<()> {
    for event in events {
        timeout(Duration::from_secs(30), tx.send(event))
            .await
            .context("Codex stream stalled")?
            .map_err(|_| anyhow::anyhow!("stream closed"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    async fn early_calls_are_grouped_in_model_order_and_interrupted_not_answered() {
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
            lease.infer("t", json!({}), &request, &tx),
        )
        .await
        .unwrap()
        .unwrap();
        let mut reused = take_idle().await.unwrap();
        assert_eq!(reused.server._child.id(), Some(pid));
        assert!(reused.check_thread("t").is_err());
        reused.park();
        reset();
        assert!(take_idle().await.is_none());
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
