//! A live process is an optimization, never a source of FutureOS history.
//! Keep only hashes of completed prefixes and lease each worker exclusively.
use super::{
    acp, command, frame,
    protocol::{check_init, Prompt, Reply},
    settings, Event, Output,
};
use crate::{llm::schema::FinishReason, types::Usage};
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    sync::oneshot,
};

// agy 1.6.3 trims the *assembled* text at 192,000 bytes, independently
// of the token window. Leave room for CLI tags, the clock and media paths.
const TURN_BYTES: usize = 180_000;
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
    pub(super) fn input_from(&self, start: usize, omitted: bool) -> String {
        let mut body = json!({"history":&self.history[start..]});
        if omitted {
            body["earlierTurnsOmitted"] = json!(true);
        }
        if self.tools_enabled() {
            body["hostServer"] = json!(self.server);
        }
        body.to_string()
    }
    // Never split a user turn from its tool calls/results. A cold rebuild
    // may drop complete *older* turns; a single oversized turn must fail.
    fn input(&self, start: usize, media: usize) -> Result<String> {
        let allowance = TURN_BYTES.saturating_sub((self.images.len() - media).saturating_mul(1024));
        let body = self.input_from(start, false);
        if body.len() <= allowance {
            return Ok(body);
        }
        if start == 0 && self.images.is_empty() {
            let starts = &self.user_starts;
            let i = starts.partition_point(|&s| self.input_from(s, true).len() > allowance);
            if let Some(&s) = starts.get(i) {
                return Ok(self.input_from(s, true));
            }
        }
        anyhow::bail!("agy text exceeds the safe per-turn limit ({allowance} UTF-8 bytes); split the latest input or compact the session. Nothing was sent")
    }
}

struct Text {
    child: Child,
    input: ChildStdin,
    lines: BufReader<ChildStdout>,
    conversation: String,
    previous: Usage,
}
impl Text {
    async fn start(path: &Path, dir: &Path, agent: &str, id: &str) -> Result<Self> {
        let mut child = command(path, dir)
            .args([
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
                "--settings",
                &settings(dir).to_string(),
            ])
            .stdin(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().context("missing stdout")?);
        let hello = frame(&mut lines)
            .await?
            .context("missing init; check agy login and selected model")?;
        let conversation = check_init(&hello, id, agent)?.to_owned();
        Ok(Self {
            input: child.stdin.take().context("missing stdin")?,
            child,
            lines,
            conversation,
            previous: Usage::default(),
        })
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
    server: String,
    key: [u8; 32],
    turn: u64,
}
impl Worker {
    async fn start(path: &Path, id: &str, p: &Prompt, acp: bool, key: [u8; 32]) -> Result<Self> {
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
        std::fs::write(agents.join(format!("{agent}.md")), p.agent(&agent))?;
        let transport = if acp {
            Transport::Acp(acp::Client::start(path, dir.path(), &agent, id, p).await?)
        } else {
            Transport::Text(Text::start(path, dir.path(), &agent, id).await?)
        };
        Ok(Self {
            transport,
            _dir: dir,
            server: p.server.clone(),
            key,
            turn: 0,
        })
    }
    fn alive(&mut self) -> bool {
        let child = match &mut self.transport {
            Transport::Acp(c) => &mut c.child,
            Transport::Text(c) => &mut c.child,
        };
        matches!(child.try_wait(), Ok(None))
    }
}
struct Idle {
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
    if pool.0 != epoch {
        return;
    }
    pool.1
        .retain(|v| v.session != session && !v.checkout.is_closed());
    if pool.1.len() >= 4 {
        pool.1.pop_front();
    }
    let (tx, rx) = oneshot::channel::<oneshot::Sender<(Worker, Prefix)>>();
    pool.1.push_back(Idle {
        session,
        runtime: tokio::runtime::Handle::current().id(),
        checkout: tx,
    });
    tokio::spawn(async move {
        if let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(300), rx).await {
            let _ = reply.send((worker, prefix));
        }
    });
}

pub(super) async fn run(
    session: String,
    path: &Path,
    id: &str,
    mut p: Prompt,
    out: &mut Output,
) -> Result<()> {
    let acp = !p.images.is_empty() || p.tools_enabled();
    let home = crate::utils::home_dir();
    // Never read authentication material. Treat CLI configuration changes
    // as a cold start even when the advertised model ID is unchanged.
    let settings_stamp = std::fs::metadata(home.join(".gemini/antigravity-cli/settings.json"))
        .and_then(|m| m.modified())
        .ok();
    let key = hash(&(
        id,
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
    let (mut worker, body, media) = if let Some((worker, prefix)) = reused {
        p.server.clone_from(&worker.server);
        let body = p.input(prefix.messages, prefix.media)?;
        (worker, body, prefix.media)
    } else {
        let body = p.input(0, 0)?;
        (Worker::start(path, id, &p, acp, key).await?, body, 0)
    };
    worker.turn += 1;
    let (events, text) = match &mut worker.transport {
        Transport::Text(c) => c.turn(&p, &body, worker.turn, out).await?,
        Transport::Acp(c) => c.turn(&p, &body, media, worker.turn, out).await?,
    };
    if matches!(
        events.last(),
        Some(Event::Finish {
            reason: FinishReason::Stop | FinishReason::ToolCalls,
            ..
        })
    ) && !out.tx.is_closed()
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
    fn oversized_history_keeps_the_latest_whole_turn_and_routing() {
        let (target, mut r) = fixture();
        r.messages[0].content = vec![ContentBlock::text("中".repeat(64000))];
        let p = Prompt::new(&target, &r).unwrap();
        assert!(p.input(0, 0).is_err());
        r.messages
            .push(AgentMessage::new_user("assistant", json!("old answer")));
        r.messages
            .push(AgentMessage::new_user("user", json!("latest")));
        let p = Prompt::new(&target, &r).unwrap();
        let input: serde_json::Value = serde_json::from_str(&p.input(0, 0).unwrap()).unwrap();
        assert_eq!(input["history"].as_array().unwrap().len(), 1);
        assert_eq!(input["history"][0]["content"][0]["text"], "latest");
        assert_eq!(input["earlierTurnsOmitted"], true);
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
        assert!(!p
            .input(prefix.messages, prefix.media)
            .unwrap()
            .contains("hello"));
        p.images[0]["data"] = json!("Yg==");
        assert!(!prefix.matches(&p));
        p.images[0]["data"] = json!("YQ==");
        p.history[1]["content"][0]["text"] = json!("edited");
        assert!(!prefix.matches(&p));
    }
}
