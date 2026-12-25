//! A live process is an optimization, never a source of FutureOS history.
//! Keep only hashes of completed prefixes and lease each worker exclusively.
use super::{
    acp, command, frame,
    owned::Owned,
    protocol::{check_init, Prompt, Reply},
    settings, stage, Event, Output,
};
use crate::{llm::schema::FinishReason, types::Usage};
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::oneshot,
};

fn hash<T: serde::Serialize + ?Sized>(value: &T) -> [u8; 32] {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, value).expect("JSON values have string keys");
    h.finalize().into()
}
struct Prefix {
    messages: usize,
    history: [u8; 32],
    media: usize,
    attachments: [u8; 32],
}
impl Prefix {
    fn matches(&self, p: &Prompt) -> bool {
        p.history.len() > self.messages
            && p.media_offsets[self.messages] == self.media
            && p.images.len() >= self.media
            && hash(&p.history[..self.messages]) == self.history
            && hash(&p.images[..self.media]) == self.attachments
    }
    fn after(p: &mut Prompt, text: &str, events: &[Event]) -> Self {
        let mut content = vec![];
        if !text.is_empty() {
            content.push(json!({"text":text}));
        }
        for e in events {
            if let Event::ToolInputEnd {
                id,
                name,
                arguments,
                ..
            } = e
            {
                content.push(json!({"call":name,"id":id,"arguments":arguments}));
            }
        }
        p.history
            .push(json!({"role":"assistant","content":content}));
        Self {
            messages: p.history.len(),
            history: hash(&p.history),
            media: p.images.len(),
            attachments: hash(&p.images),
        }
    }
}

impl Prompt {
    pub(super) fn input_from(&self, start: usize) -> String {
        let mut body = json!({"history":&self.history[start..]});
        if let Some(n) = self.response_budget {
            body["responseBudgetTokens"] = json!(n);
        }
        if self.tools_enabled() {
            body["hostServer"] = json!(self.server);
        }
        body.to_string()
    }
}

struct Text {
    child: Owned,
    input: ChildStdin,
    lines: BufReader<ChildStdout>,
    conversation: String,
    previous: Usage,
}
impl Text {
    async fn start(
        path: &Path,
        dir: &Path,
        agent: &str,
        id: &str,
        effort: Option<&str>,
    ) -> Result<Self> {
        let log = dir.join("print.log");
        let mut cmd = command(path, dir);
        cmd.env("FUTURE_AGY_STAGE", stage::path(dir));
        cmd.arg("--log-file").arg(&log).args([
            "--no-server",
            "--print-timeout",
            "1h",
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--agent",
            agent,
            "--model",
            id,
        ]);
        if let Some(level) = effort {
            cmd.args(["--effort", level]);
        }
        let mut child = cmd
            .args(["--settings", &settings(dir).to_string()])
            .stdin(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().context("missing stdout")?);
        let hello = frame(&mut lines)
            .await?
            .context("missing init; check agy login and selected model")?;
        let conversation = check_init(&hello, id, agent)?.to_owned();
        let input = child.stdin.take().context("missing stdin")?;
        let startup = super::bounded(tokio::fs::File::open(log).await?, 1024 * 1024).await?;
        let child = Owned::new(child, path, &startup, &conversation)?;
        Ok(Self {
            input,
            child,
            lines,
            conversation,
            previous: Usage::default(),
        })
    }
    async fn stage(&mut self, body: &str, turn: u64) -> Result<()> {
        let input = format!("{}\n", json!({"event":"user","message":{"content":body}}));
        self.input.write_all(input.as_bytes()).await?;
        while let Some(event) = frame(&mut self.lines).await? {
            match event["event"].as_str() {
                Some("result") => {
                    let r = &event["result"];
                    ensure!(
                        r["conversation_id"] == self.conversation
                            && r["num_turns"] == turn
                            && r["status"] == "SUCCESS"
                            && r["response"] == ""
                            && r["usage"]["total_tokens"]
                                == self.previous.prompt_tokens
                                    - self.previous.cache_read_tokens.unwrap_or(0)
                                    + self.previous.completion_tokens,
                        "agy did not confirm context staging without generation"
                    );
                    return Ok(());
                }
                Some("step_update")
                    if event["step_update"]["conversation_id"] == self.conversation
                        && event["step_update"]["step_type"] == "user_input" => {}
                _ => anyhow::bail!("unexpected agy activity during context staging"),
            }
        }
        anyhow::bail!("agy disconnected during context staging")
    }
    async fn turn(
        &mut self,
        p: &Prompt,
        body: &str,
        turn: u64,
        out: &mut Output,
    ) -> Result<(Vec<Event>, String)> {
        let input = format!("{}\n", json!({"event":"user","message":{"content":body}}));
        self.input.write_all(input.as_bytes()).await?;
        let mut reply = Reply::default();
        while let Some(frame) = frame(&mut self.lines).await? {
            match frame["event"].as_str() {
                Some("step_update") => {
                    let step = &frame["step_update"];
                    ensure!(step["conversation_id"] == self.conversation, "foreign step");
                    for event in reply.step(step, false)? {
                        out.send(event).await?;
                    }
                }
                Some("result") => {
                    let result = &frame["result"];
                    ensure!(
                        result["conversation_id"] == self.conversation,
                        "foreign result"
                    );
                    let events = reply.finish(result, p, turn, &mut self.previous)?;
                    return Ok((events, reply.text));
                }
                _ => anyhow::bail!("unexpected agy event"),
            }
        }
        anyhow::bail!("missing final response")
    }
}
enum Transport {
    Text(Text),
    Acp(acp::Client),
}
struct Worker {
    transport: Transport,
    _dir: tempfile::TempDir,
    workspace: std::path::PathBuf,
    server: String,
    key: [u8; 32],
    turn: u64,
    replay_bytes: usize,
}
impl Worker {
    async fn start(
        path: &Path,
        id: &str,
        effort: Option<&str>,
        p: &Prompt,
        acp: bool,
        key: [u8; 32],
    ) -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.prefix("future-agy-").tempdir()?;
        let workspace = dir.path().canonicalize()?;
        let agent = format!("future-{}", uuid::Uuid::new_v4().simple());
        let agents = dir.path().join(".agents/agents");
        std::fs::create_dir_all(&agents)?;
        std::fs::write(agents.join(format!("{agent}.md")), p.agent(&agent))?;
        stage::install(&workspace)?;
        let transport = if acp {
            Transport::Acp(acp::Client::start(path, &workspace, &agent, id, effort, p).await?)
        } else {
            Transport::Text(Text::start(path, &workspace, &agent, id, effort).await?)
        };
        Ok(Self {
            transport,
            _dir: dir,
            workspace,
            server: p.server.clone(),
            key,
            turn: 0,
            replay_bytes: 0,
        })
    }
    async fn stage(&mut self, body: &str) -> Result<()> {
        stage::arm(&self.workspace)?;
        self.turn += 1;
        match &mut self.transport {
            Transport::Text(t) => t.stage(body, self.turn).await?,
            Transport::Acp(c) => c.stage(body, self.turn).await?,
        }
        stage::confirm(&self.workspace)
    }
    fn alive(&mut self) -> bool {
        let child = match &mut self.transport {
            Transport::Acp(c) => &mut c.child,
            Transport::Text(c) => &mut c.child,
        };
        child.alive()
    }
}
// Evict cheap-to-rebuild sessions before expensive staged contexts. Never
// retain more workers, and never share one across sessions or runtimes.
struct Idle {
    expensive: bool,
    session: String,
    runtime: tokio::runtime::Id,
    checkout: oneshot::Sender<oneshot::Sender<(Worker, Prefix)>>,
}
static POOL: Mutex<(u64, VecDeque<Idle>)> = Mutex::new((0, VecDeque::new()));
pub(crate) fn reset() {
    super::catalog::invalidate();
    let mut pool = POOL.lock();
    pool.0 = pool.0.wrapping_add(1);
    pool.1.clear();
}
pub(crate) fn forget(session: &str) {
    let mut pool = POOL.lock();
    pool.0 = pool.0.wrapping_add(1);
    pool.1.retain(|i| i.session != session);
}
async fn checkout(session: &str) -> (u64, Option<(Worker, Prefix)>) {
    let (epoch, entry) = {
        let mut pool = POOL.lock();
        let entry = pool
            .1
            .iter()
            .position(|v| v.session == session)
            .and_then(|i| pool.1.remove(i));
        (pool.0, entry)
    };
    let (tx, rx) = oneshot::channel();
    if let Some(entry) = entry {
        if entry.runtime == tokio::runtime::Handle::current().id()
            && entry.checkout.send(tx).is_ok()
        {
            return (epoch, rx.await.ok());
        }
    }
    (epoch, None)
}
fn park(epoch: u64, session: String, worker: Worker, prefix: Prefix) {
    if session.is_empty() {
        return;
    }
    let mut pool = POOL.lock();
    let Ok(_admission) = crate::service::work::process_background() else {
        return;
    };
    if pool.0 != epoch {
        return;
    }
    pool.1
        .retain(|v| v.session != session && !v.checkout.is_closed());
    if pool.1.len() >= 4 {
        let victim = pool.1.iter().position(|e| !e.expensive).unwrap_or(0);
        pool.1.remove(victim);
    }
    let (tx, rx) = oneshot::channel::<oneshot::Sender<(Worker, Prefix)>>();
    let expensive = worker.replay_bytes > stage::STEP_BYTES;
    pool.1.push_back(Idle {
        expensive,
        session,
        runtime: tokio::runtime::Handle::current().id(),
        checkout: tx,
    });
    let idle = crate::service::work::process_auxiliary_work();
    tokio::spawn(async move {
        let _idle = idle;
        let ttl = if expensive { 900 } else { 300 };
        if let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(ttl), rx).await {
            let _ = reply.send((worker, prefix));
        }
    });
}

pub(super) async fn run(
    session: String,
    path: &Path,
    id: &str,
    effort: Option<&str>,
    mut p: Prompt,
    out: &mut Output,
) -> Result<()> {
    let acp = !p.images.is_empty() || p.tools_enabled();
    let home = crate::utils::home_dir();
    // Never read authentication material. Treat CLI configuration changes
    // as a cold start even when the advertised model ID is unchanged.
    let prefs = home.join(".gemini/antigravity-cli/settings.json");
    let binding = super::account::Binding::current()?;
    binding.verify(path).await?;
    if acp {
        acp::check_credits(&prefs)?;
    }
    let settings_stamp = std::fs::metadata(&prefs).and_then(|m| m.modified()).ok();
    let key = hash(&(
        binding.generation(),
        id,
        effort,
        path,
        acp,
        p.agent("host"),
        std::fs::metadata(path)?.modified().ok(),
        home,
        settings_stamp,
    ));
    let (epoch, saved) = checkout(&session).await;
    let reused = saved
        .filter(|(w, prefix)| w.key == key && prefix.matches(&p))
        .and_then(|(mut w, h)| w.alive().then_some((w, h)));
    let (start, media) = reused
        .as_ref()
        .map_or((0, 0), |(_, h)| (h.messages, h.media));
    if let Some((worker, _)) = &reused {
        p.server.clone_from(&worker.server);
    }
    // Check only bytes that this particular prompt will transmit. On a cold
    // restart the full prefix is included; never drop historical attachments.
    if let Err(e) = acp::check_prompt(&p.media_sizes[media..]) {
        if let Some((worker, prefix)) = reused {
            park(epoch, session, worker, prefix);
        }
        return Err(e);
    }
    let body = p.input_from(start);
    let parts = match stage::parts(&body, acp, p.images.len() - media) {
        Ok(parts) => parts,
        Err(e) => {
            // A local rejection must not itself destroy the last valid cache.
            if let Some((worker, prefix)) = reused {
                park(epoch, session, worker, prefix);
            } else if p.history.iter().any(|m| m["role"] == "tool") && !session.is_empty() {
                return Err(super::ReplayLimit(e.to_string()).into());
            }
            return Err(e);
        }
    };
    let continued = reused.is_some();
    let fragment_count = parts.len();
    let mut worker = match reused {
        Some((w, _)) => w,
        None => {
            let worker = Worker::start(path, id, effort, &p, acp, key).await?;
            // A fresh CLI can load a different login during startup. Never send
            // any part of the transcript until its route is still confirmed.
            binding.verify(path).await?;
            worker
        }
    };
    // The first ACP prompt may be forwarded to the native title model.
    // Use an empty-of-data control step before attaching any media.
    if worker.turn == 0 && (parts.len() > 1 || !p.images.is_empty()) {
        worker.stage("Start isolated FutureOS session.").await?;
    }
    let (last, earlier) = parts.split_last().context("empty agy request")?;
    for (i, chunk) in earlier.iter().enumerate() {
        worker
            .stage(&format!(
                "Transcript part {}/{}:\n{chunk}",
                i + 1,
                parts.len()
            ))
            .await?;
    }
    // Count the complete transcript delta, not just its final fragment.
    worker.replay_bytes = worker.replay_bytes.saturating_add(body.len());
    let body = if earlier.is_empty() {
        body
    } else {
        format!("Transcript part {0}/{0}:\n{last}", parts.len())
    };
    worker.turn += 1;
    let (mut events, text) = match &mut worker.transport {
        Transport::Text(c) => c.turn(&p, &body, worker.turn, out).await?,
        Transport::Acp(c) => c.turn(&p, &body, media, worker.turn, out).await?,
    };
    for event in &mut events {
        if let Event::Finish { usage: Some(u), .. } | Event::Usage(u) = event {
            let info = u
                .provider_metadata
                .get_or_insert_with(Default::default)
                .entry("agy")
                .or_insert_with(|| json!({}));
            info["continued"] = json!(continued);
            info["fragments"] = json!(fragment_count);
            tracing::debug!(model=%id,continued,fragment_count, input=u.prompt_tokens, cache_read=?u.cache_read_tokens,"Antigravity usage");
        }
    }
    if matches!(
        events.last(),
        Some(Event::Finish {
            reason: FinishReason::Stop | FinishReason::ToolCalls,
            ..
        })
    ) && binding.reusable()
        && !out.tx.is_closed()
    {
        let prefix = Prefix::after(&mut p, &text, &events);
        park(epoch, session, worker, prefix);
    }
    for e in events {
        out.send(e).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    use crate::types::{AgentMessage, ContentBlock};

    #[test]
    fn cold_rebuild_preserves_early_turns_and_host_routing() {
        let (target, mut r) = fixture();
        r.messages[0].content = vec![ContentBlock::text("中".repeat(64000))];
        r.messages
            .push(AgentMessage::new_user("assistant", json!("old answer")));
        r.messages
            .push(AgentMessage::new_user("user", json!("latest")));
        let p = Prompt::new(&target, &r).unwrap();
        let body = p.input_from(0);
        let joined = stage::parts(&body, true, 0).unwrap().concat();
        let input: serde_json::Value = serde_json::from_str(&joined).unwrap();
        assert_eq!(input["history"].as_array().unwrap().len(), 3);
        assert_eq!(input["history"][2]["content"][0]["text"], "latest");
        assert_eq!(input["hostServer"], p.server);
    }
    #[test]
    fn append_requires_identical_text_and_pixels() {
        let (t, mut r) = fixture();
        r.messages[0]
            .content
            .push(ContentBlock::image("data:image/png;base64,YQ=="));
        let mut p = Prompt::new(&t, &r).unwrap();
        let prefix = Prefix::after(&mut p, "ack", &[]);
        r.messages
            .push(AgentMessage::new_user("assistant", json!("ack")));
        r.messages
            .push(AgentMessage::new_user("user", json!("next")));
        let mut p = Prompt::new(&t, &r).unwrap();
        assert!(prefix.matches(&p));
        assert!(!p.input_from(prefix.messages).contains("hello"));
        p.images[0]["data"] = json!("Yg==");
        assert!(!prefix.matches(&p));
        p.images[0]["data"] = json!("YQ==");
        p.history[1]["content"][0]["text"] = json!("edited");
        assert!(!prefix.matches(&p));
    }
}
