//! Thin gRPC client for FutureAgent — the ONLY surface this control plane
//! uses to drive the agent. No direct agent function calls (same contract as
//! `channels/src/grpc_client.rs`).
//!
//! Responsibilities here are purely transport: build RpcCommands, parse
//! responses, subscribe to the event stream. All goal-plane *policy* lives in
//! `state.rs` / `runtime/` — this module must stay policy-free.

use anyhow::{anyhow, Result};
use future_rpc::connection::VerifiedAgentClient;
use future_rpc::proto::{RpcCommand, StreamEvent, StreamRequest};
use serde_json::Value;

/// Agent transport selector, mirroring the TUI/CLI clients: the per-user local
/// IPC endpoint by default (the `auto` sentinel), or an explicit TCP address
/// via FUTURE_GOAL_AGENT_ADDR — which tests use to point the control plane at
/// a mock server (mirrors the BROWSER_LAUNCHER_OVERRIDE test-hook precedent).
pub fn agent_addr() -> String {
    std::env::var("FUTURE_GOAL_AGENT_ADDR")
        .unwrap_or_else(|_| future_rpc::transport::AUTO_ENDPOINT.to_string())
}

/// What the agent reported at the end of one bounded turn (agent_end).
#[derive(Debug, Clone)]
pub struct RunSummary {
    pub run_id: String,
    /// Canonical terminal state: `completed` / `cancelled` / `error` /
    /// `incomplete` (mirrors the agent's agent_end `state` field).
    pub terminal_state: String,
    pub error: Option<String>,
    /// Tool names invoked this turn, in order.
    pub tools: Vec<String>,
    /// Latest assistant text this turn (bounded rolling tail). Full text chunks
    /// remain in the live journal when enabled; this is not a full transcript.
    pub text: String,
    /// usage payload from agent_end, when present.
    pub usage: Option<Value>,
    pub duration_ms: Option<i64>,
    /// Sub-classification of an `incomplete` terminal state. Set from the
    /// agent's `agent_end.truncation` block when the AGENT judged the model
    /// stream truncated (it carries turn/tool progress); `None` when the turn
    /// ended any other way OR when the loop saw the event stream close without
    /// a terminal event (no `agent_end` at all — the goal plane's own "closed
    /// without a state" case, distinct from an agent-reported truncation).
    pub truncation: Option<Value>,
}

/// Cumulative token/cost accounting for a session (from get_state).
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionTotals {
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost: f64,
}

/// Artifact-activity proxy: write/edit execution resets the idle clock. Shell
/// may mutate files OR merely poll; do not infer material progress from its name.
/// Reading and computation may be productive without invoking these tools.
pub fn is_write_class_tool(name: &str) -> bool {
    matches!(name, "write" | "edit")
}

/// O3: per-turn progress signals observed on the event stream. Shared between
/// `run_turn` (writer) and the run loop (reader) so the budget-truncation
/// path can still evaluate progress after dropping the turn future. Atomics:
/// written from the stream task, read from the loop task.
#[derive(Debug)]
pub struct TurnProgressTracker {
    /// Wall-clock epoch secs at turn start (the idle baseline when no
    /// write-class tool ever starts).
    turn_start_at: std::sync::atomic::AtomicU64,
    /// Wall-clock epoch secs of the last write-class tool start; 0 = none.
    last_write_tool_at: std::sync::atomic::AtomicU64,
    /// Total tool_start events observed (all classes).
    tool_calls_total: std::sync::atomic::AtomicU32,
}

/// Immutable snapshot of [`TurnProgressTracker`] for turn-end evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnProgressSnapshot {
    pub turn_start_at: u64,
    /// `None` when no write-class tool started this turn.
    pub last_write_tool_at: Option<u64>,
    pub tool_calls_total: u32,
}

impl TurnProgressTracker {
    pub fn new(turn_start_at: u64) -> Self {
        Self {
            turn_start_at: std::sync::atomic::AtomicU64::new(turn_start_at),
            last_write_tool_at: std::sync::atomic::AtomicU64::new(0),
            tool_calls_total: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Record one `tool_start` event (the live-log wall_ts doubles as the
    /// observation clock, same as the streamed events).
    pub fn observe_tool_start(&self, tool: &str, at: u64) {
        use std::sync::atomic::Ordering;
        self.tool_calls_total.fetch_add(1, Ordering::Relaxed);
        if is_write_class_tool(tool) {
            self.last_write_tool_at.store(at, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> TurnProgressSnapshot {
        use std::sync::atomic::Ordering;
        let last = self.last_write_tool_at.load(Ordering::Relaxed);
        TurnProgressSnapshot {
            turn_start_at: self.turn_start_at.load(Ordering::Relaxed),
            last_write_tool_at: (last != 0).then_some(last),
            tool_calls_total: self.tool_calls_total.load(Ordering::Relaxed),
        }
    }
}

pub struct AgentClient {
    // None exists only for the test fixture that must fail before any RPC.
    inner: Option<VerifiedAgentClient>,
}

/// First present key on the payload's `usage` object, as a token count.
///
/// A provider that reports no usage simply omits the object, so a miss is 0
/// rather than an error.
fn read_usage_u64(usage: Option<&Value>, keys: &[&str]) -> u64 {
    keys.iter()
        .find_map(|key| usage?.get(*key)?.as_u64())
        .unwrap_or(0)
}

/// First present key on the payload's `usage` object, as a money amount.
fn read_usage_f64(usage: Option<&Value>, keys: &[&str]) -> f64 {
    keys.iter()
        .find_map(|key| usage?.get(*key)?.as_f64())
        .unwrap_or(0.0)
}

impl AgentClient {
    /// Connect through the shared per-user transport discovery: an explicit
    /// TCP address (FUTURE_GOAL_AGENT_ADDR, or a test mock addr) is tried
    /// exclusively; the `auto` sentinel selects only the local endpoint. Same
    /// target-selection boundary as the TUI/CLI clients.
    pub async fn connect(addr: &str) -> Result<Self> {
        let verified = future_rpc::connection::connect_verified(
            addr,
            future_rpc::connection::EXPECTED_AGENT_VERSION,
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(3),
        )
        .await
        .map_err(|e| anyhow!("Failed to connect to agent: {e}"))?;
        Ok(Self {
            inner: Some(verified),
        })
    }

    /// A test-only client with no verified transport. Tests that fail before
    /// the first RPC (e.g. a ledger write the fault seam rejects) need the type;
    /// reaching an RPC here fails without opening a network connection.
    #[cfg(test)]
    pub(crate) fn unreachable_for_test() -> Self {
        Self { inner: None }
    }

    async fn call(&mut self, cmd_type: &str, session_id: &str, extra: RpcCommand) -> Result<Value> {
        let request = future_rpc::command_policy::request_with_timeout(RpcCommand {
            id: uuid::Uuid::new_v4().to_string(),
            r#type: cmd_type.to_string(),
            session_id: session_id.to_string(),
            ..extra
        });
        let response = self
            .inner
            .as_mut()
            .ok_or_else(|| anyhow!("Agent client has no verified connection"))?
            .execute_command(request)
            .await
            .map_err(|e| anyhow!("gRPC '{cmd_type}' failed: {e}"))?
            .into_inner();
        if !response.success {
            let code = Some(response.error_code.as_str())
                .filter(|c| !c.is_empty())
                .unwrap_or("unknown");
            let msg = Some(response.error.as_str())
                .filter(|e| !e.is_empty())
                .unwrap_or("unknown error");
            return Err(anyhow!("Command '{cmd_type}' failed [{code}]: {msg}"));
        }
        // Typed-first decode: the agent retired command-response dual-write, so
        // typed commands (e.g. `prompt`) carry their payload in the typed
        // `payload` oneof with an EMPTY `data` string. Reading `data` directly
        // returned Null for every typed command, which surfaced downstream as
        // "prompt response missing run_id: null". Decode the typed payload first;
        // keep the strict JSON parse for untyped commands so a malformed `data`
        // string still surfaces as an error instead of silently becoming Null.
        if response.payload.is_some() {
            return Ok(future_rpc::decode::response_data(&response));
        }
        if response.data.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&response.data)
            .map_err(|e| anyhow!("'{cmd_type}' returned invalid JSON: {e}"))
    }

    /// List models available from the agent (from auth.json / models.json,
    /// merged with the built-in catalog). Returns the raw list_models payload.
    pub async fn list_models(&mut self) -> Result<Value> {
        self.call("list_models", "", Default::default()).await
    }

    /// Create a fresh, isolated session for this goal. One goal = one session
    /// (LoopX: durable identity is the goal, not a chat thread). `title` is a
    /// human-readable session name (the goal objective, truncated) surfaced in
    /// agent session lists instead of an empty/default name.
    pub async fn new_session(&mut self, cwd: &str, title: &str) -> Result<String> {
        self.new_child_session(cwd, title, None).await
    }

    /// Start an isolated worker context while retaining its conversation
    /// lineage for clients such as the Desktop sidebar.
    pub async fn new_child_session(
        &mut self,
        cwd: &str,
        title: &str,
        parent_session: Option<&str>,
    ) -> Result<String> {
        let resp = self
            .call(
                "new_session",
                "",
                RpcCommand {
                    cwd: cwd.to_string(),
                    name: title.to_string(),
                    parent_session: parent_session.unwrap_or_default().to_string(),
                    ..Default::default()
                },
            )
            .await?;
        resp["sessionId"]
            .as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("new_session response missing sessionId: {resp}"))
    }

    /// Append the stable goal boundary (objective + acceptance + rules) to the
    /// built-in system prompt. Done once per session: set_system_prompt would
    /// REPLACE the built-in identity/tool instructions, which is not what we
    /// want — the agent stays a normal agent, just governed.
    pub async fn append_system_prompt(&mut self, session_id: &str, text: &str) -> Result<()> {
        self.call(
            "append_system_prompt",
            session_id,
            RpcCommand {
                system_prompt: text.to_string(),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// Select the model for this session (e.g. "future/deepseek-flash").
    pub async fn set_model(&mut self, session_id: &str, model: &str) -> Result<()> {
        self.call(
            "set_model",
            session_id,
            RpcCommand {
                model_id: model.to_string(),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// Set the thinking level: "off" | "minimal" | "low" | "medium" | "high" | "xhigh".
    pub async fn set_thinking_level(&mut self, session_id: &str, level: &str) -> Result<()> {
        self.call(
            "set_thinking_level",
            session_id,
            RpcCommand {
                level: level.to_string(),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// The session's current `(model, thinking_level)` from `get_state`.
    ///
    /// Two callers rely on this. A dispatch reads the SUPERVISOR session's
    /// configuration so a worker can inherit it (the supervisor is where the
    /// operator's choice for this work actually lives). Every dispatch then
    /// reads its own worker session back, so the run header records the values
    /// that took effect instead of what the caller meant to set.
    ///
    /// Best-effort by design: a session the agent cannot load (deleted, never
    /// persisted) yields `Ok(None)` rather than failing the dispatch — an
    /// unreadable supervisor must degrade to "agent default", not to "no
    /// worker".
    pub async fn session_settings(&mut self, session_id: &str) -> Result<Option<(String, String)>> {
        if session_id.trim().is_empty() {
            return Ok(None);
        }
        let state = match self
            .call("get_state", session_id, RpcCommand::default())
            .await
        {
            Ok(state) => state,
            // A missing session is not a dispatch failure (see the doc comment).
            Err(_) => return Ok(None),
        };
        if state.is_null() {
            return Ok(None);
        }
        let model = state
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let thinking = state
            .get("thinkingLevel")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if model.is_empty() && thinking.is_empty() {
            return Ok(None);
        }
        Ok(Some((model.to_string(), thinking.to_string())))
    }

    /// Enqueue one bounded turn. Returns the canonical run_id.
    ///
    /// Idempotency: the caller owns `client_request_id`; re-sending the same
    /// key must NOT double-execute (the agent dedups via knows_request).
    pub async fn prompt(
        &mut self,
        session_id: &str,
        message: &str,
        client_request_id: &str,
    ) -> Result<String> {
        self.prompt_with_policy(session_id, message, client_request_id, "enqueue_if_busy")
            .await
    }

    /// Deliver a supervisor outbox batch with the coalescing follow-up policy:
    /// while the orchestrator is busy, every batch that arrives queues behind
    /// its run and the run boundary folds them into ONE turn, so a long worker
    /// phase produces one reconciliation prompt instead of one run per batch.
    ///
    /// Safe for this caller precisely because batches are fire-and-forget state
    /// syncs: a folded batch never gets a run of its own, and this client never
    /// waits on the run id it received (unlike `--follow-up` / the IM bridges,
    /// which must keep plain `enqueue_if_busy`).
    pub async fn prompt_coalescing(
        &mut self,
        session_id: &str,
        message: &str,
        client_request_id: &str,
    ) -> Result<String> {
        self.prompt_with_policy(session_id, message, client_request_id, "enqueue_coalescing")
            .await
    }

    async fn prompt_with_policy(
        &mut self,
        session_id: &str,
        message: &str,
        client_request_id: &str,
        busy_policy: &str,
    ) -> Result<String> {
        let resp = self
            .call(
                "prompt",
                session_id,
                RpcCommand {
                    message: message.to_string(),
                    client_request_id: client_request_id.to_string(),
                    busy_policy: busy_policy.to_string(),
                    ..Default::default()
                },
            )
            .await?;
        resp["run_id"]
            .as_str()
            .or_else(|| resp["runId"].as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("prompt response missing run_id: {resp}"))
    }

    /// Abort the currently active run — the supervisor's mid-turn steering
    /// interrupt: stops the in-flight LLM stream so the next turn can pick up
    /// the steering instruction from the ledger.
    pub async fn abort(&mut self, session_id: &str) -> Result<()> {
        self.call("abort", session_id, Default::default()).await?;
        Ok(())
    }

    /// Send a prompt with `supersede_session`: atomically abort the active run
    /// and queue this prompt as its successor. This is the agent-layer
    /// equivalent of the loop's abort-then-next-turn steering; it is exposed
    /// for hosts that drive a raw agent session directly rather than through
    /// the loop's bounded-turn loop.
    pub async fn prompt_superseding(
        &mut self,
        session_id: &str,
        message: &str,
        client_request_id: &str,
    ) -> Result<String> {
        self.prompt_with_policy(session_id, message, client_request_id, "supersede_session")
            .await
    }

    /// Delete the agent session backing a run — closes its persistence
    /// journal and reclaims the on-disk session state (~/.future/agent/sessions/).
    /// The loop no longer deletes sessions at run end (they are retained for
    /// explicit resume); this is the operator-visible hook to reclaim one.
    /// Fails with a retryable error if the session still has an active run.
    pub async fn delete_session(&mut self, session_id: &str) -> Result<()> {
        self.call("delete_session", session_id, Default::default())
            .await?;
        Ok(())
    }

    /// Cumulative session token/cost totals (for per-turn accounting we take
    /// the delta between two calls).
    pub async fn session_totals(&mut self, session_id: &str) -> Result<SessionTotals> {
        let s = self
            .call("get_state", session_id, Default::default())
            .await?;
        // The typed `get_state` payload carries usage in its nested `usage`
        // object (`GetStatePayload` → `SessionUsage`, camelCase). The former
        // top-level `tokensIn` / `tokensOut` / `totalCost` keys no longer exist
        // on the agent — reading them silently returned zeros, which is why
        // every run record reported `tokens_*_delta: 0` and `cost_delta: 0.0`
        // while the agent's own session accounting held the real figures.
        //
        // No fallback to the retired keys: a fallback is what let the test
        // fixture keep emitting the old shape and hide this. The snake_case
        // spellings are accepted because the payload reaches us through the
        // generic typed decode, and the TUI's usage reader tolerates both.
        let usage = s.get("usage");
        let tokens_in = read_usage_u64(usage, &["inputTokens", "input_tokens"]);
        let tokens_out = read_usage_u64(usage, &["outputTokens", "output_tokens"]);
        let cost = read_usage_f64(usage, &["costCny", "cost_cny"]);
        Ok(SessionTotals {
            tokens_in,
            tokens_out,
            cost,
        })
    }

    /// Whether a session still exists and accepts commands (`get_state` is a
    /// cheap liveness probe). Used by the caller to decide resume-vs-fresh: a
    /// retained session that no longer exists (agent restarted, session
    /// expired) must fall back to a fresh session rather than fail the run.
    pub async fn session_alive(&mut self, session_id: &str) -> bool {
        self.session_totals(session_id).await.is_ok()
    }

    /// What the agent currently says about one run id: active, queued, already
    /// terminal (with its verdict), interrupted by an agent restart, or
    /// unknown. `get_state` names the run in its request, so this is one
    /// round trip and no new command.
    pub async fn run_status(&mut self, session_id: &str, run_id: &str) -> Result<RunStatus> {
        let state = self
            .call(
                "get_state",
                session_id,
                RpcCommand {
                    run_id: run_id.to_string(),
                    ..Default::default()
                },
            )
            .await?;
        Ok(parse_run_status(&state, run_id))
    }

    /// Name a session this run created from its first exchange: ask the
    /// agent's tool-free title generator and save the suggestion.
    ///
    /// `Ok(None)` is the normal "not this turn's business" outcome: the session
    /// is not on its first turn (already has history, a name, or a run), or the
    /// suggestion went stale while the model was thinking. `Err` means the
    /// attempt itself failed and is worth logging — either way the CALLER must
    /// treat both as non-fatal: title generation is an extra model call on the
    /// session's own model and can be refused (no provider, no credits), time
    /// out, or return nothing, none of which may affect the turn that just
    /// succeeded.
    ///
    /// The guard rails match the desktop app's first-turn titling:
    /// - **Nothing runs for a conversation that is not on its first turn.**
    ///   The check refuses before spending a model call, and `queryCount`
    ///   counts the session's user messages, so this also holds for a session
    ///   another client pushed a second prompt into.
    /// - **Nothing is written without re-checking.** The same condition is
    ///   re-read after the model call: a name written by the user (or another
    ///   client) while the model was thinking, and a follow-up prompt that
    ///   landed in the same window, both invalidate the suggestion.
    ///
    /// `language` is the desktop app's `titleLanguage` (`en`/`zh`); the agent
    /// rejects anything else.
    pub async fn title_first_turn(
        &mut self,
        session_id: &str,
        language: &str,
    ) -> Result<Option<String>> {
        let Some(before) = self.first_turn_baseline(session_id).await? else {
            return Ok(None);
        };
        let suggestion = self
            .call(
                "generate_session_title",
                session_id,
                RpcCommand {
                    mode: language.to_string(),
                    ..Default::default()
                },
            )
            .await?;
        let title = suggestion["title"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            return Err(anyhow!("the model returned no title"));
        }
        // The user may have renamed the conversation, or sent another prompt,
        // while the model was working. Never apply stale work.
        if self.first_turn_baseline(session_id).await? != Some(before) {
            return Ok(None);
        }
        self.call(
            "set_session_name",
            session_id,
            RpcCommand {
                name: title.clone(),
                ..Default::default()
            },
        )
        .await?;
        Ok(Some(title))
    }

    /// The state a first-turn title must agree with before AND after the model
    /// call, or `None` when the session is not on its first turn at all — the
    /// `None` case is what lets a caller say "this is not my business" without
    /// confusing it with a failure.
    ///
    /// The value compared is the session's name. `queryCount == 1` already
    /// established that no second prompt existed; a different name afterwards
    /// is therefore a rename by the user (or another client) while the model
    /// was thinking, and a `queryCount` that is no longer 1 means a follow-up
    /// landed in the same window. Either way the suggestion is stale.
    async fn first_turn_baseline(&mut self, session_id: &str) -> Result<Option<String>> {
        let state = self
            .call("get_state", session_id, Default::default())
            .await?;
        if state["queryCount"].as_u64() != Some(1) || state["isStreaming"].as_bool() == Some(true) {
            return Ok(None);
        }
        Ok(Some(
            state["sessionName"].as_str().unwrap_or("").to_string(),
        ))
    }

    /// Session ids with an in-flight run (the agent's in-memory streaming
    /// set). This is the authoritative "is a worker's turn actively running
    /// right now" signal for `worker stop` / `worker list` — it never touches
    /// disk and never hydrates a session.
    pub async fn list_streaming_sessions(&mut self) -> Result<Vec<String>> {
        let v = self
            .call("list_streaming_sessions", "", Default::default())
            .await?;
        Ok(v["sessionIds"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Raw `list_sessions` payload scoped to `cwd` (empty = all). Useful for
    /// reconciling which agent sessions exist on disk and their streaming
    /// status; returns the agent's `{sessions: [...]}` object as-is.
    pub async fn list_sessions(&mut self, cwd: &str) -> Result<serde_json::Value> {
        let v = self
            .call(
                "list_sessions",
                "",
                RpcCommand {
                    cwd: cwd.to_string(),
                    ..Default::default()
                },
            )
            .await?;
        Ok(v)
    }

    /// Subscribe to one canonical run from its beginning (atomic attach closes
    /// the prompt-ack -> subscribe loss window) and collect events until
    /// `agent_end` (or the stream closes / errors).
    /// `live_log`: when set, every streamed event is teed to this JSONL file
    /// so operators can watch a long turn live (`goal status` shows one line
    /// otherwise).
    ///
    /// O5: when the stream terminates with a gap-class error (the agent's
    /// `DataLoss` "event stream gap" — its replay ring lagged), reconnect
    /// once after a 2s backoff on the same session and resume from the last
    /// observed idx (atomic attach replays everything after the cursor, so
    /// nothing double-counts). A second consecutive gap-class failure —
    /// including a failed reconnect — terminates the turn carrying the
    /// original error.
    ///
    /// Attach race: `prompt` can answer with a run id the broadcaster does not
    /// own yet — the run was accepted while the previous one was still
    /// finalizing, so it sits in the queue — and the attach is then refused
    /// with `FailedPrecondition: run … is not the active run`. That is not a
    /// turn failure: ask the agent what it thinks of that run id
    /// ([`RunStatus`]) and wait while it is queued or starting, adopt the
    /// agent's own verdict when it already finished, and only fail when the
    /// run is genuinely gone. Measured before this: resuming a session whose
    /// previous run had just completed killed the worker instantly.
    pub async fn run_turn(
        &mut self,
        session_id: &str,
        run_id: &str,
        live_log: Option<&std::path::Path>,
        progress: Option<&TurnProgressTracker>,
    ) -> Result<RunSummary> {
        let mut summary = RunSummary {
            run_id: run_id.to_string(),
            terminal_state: "incomplete".to_string(),
            error: None,
            tools: vec![],
            text: String::new(),
            usage: None,
            duration_ms: None,
            truncation: None,
        };
        // O5: resume cursor (last event idx actually observed) and the
        // original gap error (carried if the retry also fails).
        let mut after_idx: i64 = -1;
        let mut first_gap_error: Option<String> = None;
        let mut attach_waits: u32 = 0;
        loop {
            let request = tonic::Request::new(StreamRequest {
                session_id: session_id.to_string(),
                run_id: run_id.to_string(),
                event_types: vec![],
                after_idx,
                atomic_attach: true,
                global_events: false,
            });
            // The attach result is taken before the match so the borrow of
            // `self` ends here: the error arm below asks the agent for the
            // run's status, which needs `&mut self` again.
            let attached = self
                .inner
                .as_mut()
                .ok_or_else(|| anyhow!("Agent client has no verified connection"))?
                .stream_events(request)
                .await;
            let mut stream = match attached {
                Ok(resp) => resp.into_inner(),
                Err(e) => {
                    let attach_err = format!("Failed to attach to run {run_id}: {e}");
                    // Even a generic refusal can race a queued or finished run.
                    // Retry only the original subscription, never the prompt.
                    let race = is_attach_race(e.code(), e.message());
                    let status = self.run_status(session_id, run_id).await;
                    let reason = match status {
                        Ok(RunStatus::Terminal {
                            state,
                            error,
                            usage,
                            duration_ms,
                        }) => {
                            summary.terminal_state = terminal_state_of(&state);
                            summary.error = error;
                            summary.usage = usage;
                            summary.duration_ms = duration_ms;
                            // A status receipt isn't a transcript. Don't run a
                            // validator or repeat effects to recover missing text.
                            if summary.terminal_state == "completed" {
                                summary.error = Some(format!(
                                    "{} run {run_id} completed without a terminal stream; inspect original evidence",
                                    crate::executor::UNRESOLVED_RUN
                                ));
                            }
                            return Ok(summary);
                        }
                        Ok(RunStatus::Interrupted { .. }) => {
                            "interrupted by an agent restart; inspect partial effects"
                        }
                        Ok(RunStatus::Unknown) => "the agent does not know this run id",
                        Err(_) if !race || attach_waits >= ATTACH_RACE_RETRIES => {
                            "run status unavailable"
                        }
                        Ok(RunStatus::Active | RunStatus::Queued)
                            if attach_waits >= ATTACH_RACE_RETRIES =>
                        {
                            "run still active or queued"
                        }
                        _ => {
                            attach_waits += 1;
                            tokio::time::sleep(ATTACH_RACE_BACKOFF).await;
                            continue;
                        }
                    };
                    let attach_err = format!(
                        "{} {attach_err} ({reason})",
                        crate::executor::UNRESOLVED_RUN
                    );
                    return match first_gap_error {
                        Some(original) => {
                            Err(anyhow!("{original} (reconnect also failed: {attach_err})"))
                        }
                        None => Err(anyhow!("{attach_err}")),
                    };
                }
            };
            match consume_run_stream(&mut stream, run_id, &mut summary, live_log, progress).await {
                StreamOutcome::Done | StreamOutcome::Closed => return Ok(summary),
                StreamOutcome::Failed { status, last_idx } => {
                    after_idx = last_idx;
                    let gap_err = format!("stream error on run {run_id}: {status}");
                    if !is_stream_gap(&status) {
                        return Err(anyhow!("{gap_err}"));
                    }
                    if let Some(original) = first_gap_error.take() {
                        // Second consecutive gap — terminate the turn with
                        // the original error (O5: 把原错误带上).
                        return Err(anyhow!("{original} (retry also failed: {gap_err})"));
                    }
                    first_gap_error = Some(gap_err);
                    tokio::time::sleep(STREAM_GAP_RETRY_BACKOFF).await;
                }
            }
        }
    }
}

/// O5: backoff between a stream-gap disconnect and the reconnect attempt.
const STREAM_GAP_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

/// How many times a refused attach is re-asked while the run is queued or
/// starting. The wait is for the run in front of it to finish finalizing, so
/// the budget is time-bounded and generous: a session that just completed a
/// turn persists its terminal entries first, and the queued run starts only
/// after that.
const ATTACH_RACE_RETRIES: u32 = 60;

/// Backoff between two attach attempts in the race above.
const ATTACH_RACE_BACKOFF: std::time::Duration = std::time::Duration::from_millis(500);

/// O5: gap-class stream errors. The agent terminates the event stream with
/// `DataLoss` when its per-run replay ring lagged (message: "event stream
/// gap … reconnect with atomic attach"). Those are recoverable by reconnect
/// + cursor resume; anything else fails the turn immediately.
fn is_stream_gap(status: &tonic::Status) -> bool {
    status.code() == tonic::Code::DataLoss
        || status
            .message()
            .to_ascii_lowercase()
            .contains("event stream gap")
}

/// Whether an attach was refused because the run does not own the broadcast
/// stream yet. `SseBroadcaster::attach` answers exactly this when the run id
/// it was given is not the one currently streaming — which covers both "the
/// run is queued behind a finalizing predecessor" and "the run already
/// terminated before we attached". Neither is a lost turn, so the caller
/// resolves it with [`AgentClient::run_status`] instead of failing.
fn is_attach_race(code: tonic::Code, message: &str) -> bool {
    code == tonic::Code::FailedPrecondition
        && message
            .to_ascii_lowercase()
            .contains("is not the active run")
}

/// What the agent says about a run id this client is holding. Used only to
/// resolve a refused attach, so it carries no policy: the goal plane decides
/// what a state means for the turn.
#[derive(Debug, Clone, PartialEq)]
pub enum RunStatus {
    /// The run owns the session's broadcast stream right now.
    Active,
    /// Accepted, queued behind the run in front of it.
    Queued,
    /// Already finished; the agent's own terminal verdict for that run.
    Terminal {
        state: String,
        error: Option<String>,
        usage: Option<Value>,
        duration_ms: Option<i64>,
    },
    /// Began but never committed, because the agent process restarted.
    Interrupted { error: Option<String> },
    /// The session knows nothing about this run id.
    Unknown,
}

/// Read one field by any of its spellings. The typed `get_state` payload is
/// camelCase; the JSON fallback historically used snake_case, and a client
/// that only accepts one of them silently reads `null` (the retired-usage-key
/// bug). Tolerant on read, canonical on write.
fn read_field<'a>(value: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names
        .iter()
        .find_map(|name| value.get(*name))
        .filter(|v| !v.is_null())
}

fn read_str(value: &Value, names: &[&str]) -> Option<String> {
    read_field(value, names)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Map a run object (`activeRun` / `requestedRun` / …) to the goal plane's
/// canonical terminal state. The agent speaks `completed` / `failed` /
/// `cancelled` / `interrupted`; the goal plane speaks
/// `completed` / `incomplete` / `error`, and `turn_succeeded` keys on
/// `completed` with no error.
fn terminal_state_of(state: &str) -> String {
    match state.to_ascii_lowercase().as_str() {
        "completed" => "completed".to_string(),
        "incomplete" | "interrupted" => "incomplete".to_string(),
        _ => "error".to_string(),
    }
}

/// Pure projection of a `get_state` payload onto [`RunStatus`] for `run_id`.
/// Absence is `Unknown` — never "assume completed", which would turn a lost
/// run into a successful turn.
pub fn parse_run_status(state: &Value, run_id: &str) -> RunStatus {
    let is_run = |value: &Value| {
        read_field(value, &["runId", "run_id"])
            .and_then(Value::as_str)
            .is_some_and(|id| id == run_id)
    };
    if let Some(active) = read_field(state, &["activeRun", "active_run"]) {
        if is_run(active) {
            return RunStatus::Active;
        }
    }
    if let Some(queued) =
        read_field(state, &["queuedRuns", "queued_runs"]).and_then(Value::as_array)
    {
        if queued.iter().any(is_run) {
            return RunStatus::Queued;
        }
    }
    if let Some(terminal) = read_field(state, &["requestedRun", "requested_run"]) {
        if is_run(terminal) {
            let Some(status) = read_str(
                terminal,
                &["status", "state", "terminalState", "terminal_state"],
            ) else {
                return RunStatus::Unknown;
            };
            match status.to_ascii_lowercase().as_str() {
                "running" | "active" | "starting" => return RunStatus::Active,
                "queued" => return RunStatus::Queued,
                "completed" | "failed" | "error" | "cancelled" | "canceled" | "incomplete" => (),
                "interrupted" => {
                    return RunStatus::Interrupted {
                        error: read_str(terminal, &["error"]),
                    }
                }
                _ => return RunStatus::Unknown,
            }
            return RunStatus::Terminal {
                state: status,
                error: read_str(terminal, &["error"]),
                usage: read_field(terminal, &["usage"]).cloned(),
                duration_ms: read_field(terminal, &["durationMs", "duration_ms"])
                    .and_then(Value::as_i64),
            };
        }
    }
    if let Some(interrupted) = read_field(state, &["interruptedRun", "interrupted_run"]) {
        if is_run(interrupted) {
            return RunStatus::Interrupted {
                error: read_str(interrupted, &["error"]),
            };
        }
    }
    RunStatus::Unknown
}

/// How one stream subscription ended (O5).
enum StreamOutcome {
    /// A terminal event (`agent_end` / run `error` event) was consumed.
    Done,
    /// The subscription closed cleanly without a terminal event.
    Closed,
    /// Transport failure — the `status` plus the last event idx actually
    /// observed (the resume cursor for a gap retry).
    Failed {
        status: tonic::Status,
        last_idx: i64,
    },
}

/// Consume one subscription until it terminates; `summary` accumulates
/// across reconnect attempts (each attempt replays only idx > last cursor,
/// so nothing double-counts).
async fn consume_run_stream(
    stream: &mut tonic::Streaming<StreamEvent>,
    run_id: &str,
    summary: &mut RunSummary,
    live_log: Option<&std::path::Path>,
    progress: Option<&TurnProgressTracker>,
) -> StreamOutcome {
    use std::io::Write;
    use tokio_stream::StreamExt;
    // One buffered writer for the whole subscription. The previous code
    // opened + appended + closed the live-log file once per event; a
    // thinking-heavy turn emits tens of thousands of deltas, so that path
    // cost ~50k open/close syscalls and starved the event drain — which then
    // lagged the agent's bounded broadcast ring and died with `DataLoss`
    // ("event stream gap"). Reusing a single buffered handle keeps the drain
    // ahead of the event rate. Best-effort: a failed open degrades to no-tee
    // (the live log is observational, not load-bearing).
    let mut live_writer: Option<std::io::BufWriter<std::fs::File>> = live_log
        .and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        })
        .map(std::io::BufWriter::new);
    let mut last_idx: i64 = -1;
    while let Some(ev) = stream.next().await {
        let ev = match ev {
            Ok(ev) => ev,
            Err(status) => return StreamOutcome::Failed { status, last_idx },
        };
        if ev.run_id != run_id {
            // Stale tail from a previous run on the same session (or a
            // supersede) — ignore foreign events.
            continue;
        }
        // Resume cursor: the last event of THIS run, even when its payload
        // is malformed (attach replays strictly idx > cursor).
        last_idx = ev.idx;
        let Some(data) = parse_data(&ev) else {
            continue;
        };
        if let Some(writer) = live_writer.as_mut() {
            let wall_ts = crate::state::now_epoch();
            let mut line = serde_json::json!({
                "type": ev.r#type.as_str(),
                "idx": ev.idx,
                "wall_ts": wall_ts,
            });
            if ev.r#type == "tool_start" {
                if let Some(n) = data.get("tool_name").and_then(|v| v.as_str()) {
                    line["tool"] = serde_json::Value::String(n.to_string());
                }
                // phase distinguishes the provider's input-stream start
                // ("input") from the actual execution start ("execution") —
                // one tool call emits BOTH, so consumers counting starts
                // (idle detection, tail rendering) can dedup on it.
                if let Some(p) = data.get("phase").and_then(|v| v.as_str()) {
                    line["phase"] = serde_json::Value::String(p.to_string());
                }
            }
            // Keep complete reply text on disk before reducing the in-memory
            // summary. Final outcomes must remain recoverable after truncation.
            if ev.r#type == "text_chunk" {
                if let Some(text) = data.get("text") {
                    line["text"] = text.clone();
                }
            }
            // Tee usage so the read-only dashboard can expose real-time
            // in/out tokens + cost for an in-flight run (each request emits
            // exactly one `usage` event, so summing them never double-counts).
            if ev.r#type == "usage" {
                if let Some(u) = data.get("usage") {
                    line["usage"] = u.clone();
                }
            }
            let _ = writeln!(writer, "{}", line);
        }
        // O3: fold tool_start into the progress tracker (write-class
        // starts reset the idle clock; all starts count).
        if ev.r#type == "tool_start" && data.get("phase").and_then(|p| p.as_str()) != Some("input")
        {
            if let (Some(progress), Some(name)) =
                (progress, data.get("tool_name").and_then(|v| v.as_str()))
            {
                progress.observe_tool_start(name, crate::state::now_epoch());
            }
        }
        match ev.r#type.as_str() {
            "tool_start" if data.get("phase").and_then(|p| p.as_str()) != Some("input") => {
                if let Some(name) = data.get("tool_name").and_then(|v| v.as_str()) {
                    summary.tools.push(name.to_string());
                }
            }
            "text_chunk" => {
                if let Some(text) = data.get("text").and_then(|v| v.as_str()) {
                    // Separator on sentence boundaries: the agent streams one
                    // text_chunk sequence PER assistant message, and adjacent
                    // messages concatenate without whitespace (observed:
                    // "the code.Let me", "SKILL.md.Now"). When the previous
                    // chunk ended a sentence (. ! ? or CJK equivalent) and
                    // the next begins a letter, insert a space. Mid-word
                    // streaming never trips this (no terminator before the
                    // letter), and "3.14" / "example.com/x" keep their dots
                    // (digit / separator follow, not a letter).
                    if let (Some(prev_last), Some(next_first)) =
                        (summary.text.chars().last(), text.chars().next())
                    {
                        let sentence_end =
                            matches!(prev_last, '.' | '!' | '?' | '。' | '！' | '？');
                        if sentence_end
                            && next_first.is_alphabetic()
                            && !prev_last.is_whitespace()
                            && !text.starts_with(' ')
                        {
                            summary.text.push(' ');
                        }
                    }
                    summary.text.push_str(text);
                    if summary.text.len() > 8_000 {
                        summary.text = crate::completion::tail(&summary.text, 8_000);
                    }
                }
            }
            // The terminal error can omit the compaction phase entirely.
            // Do not end a run on this event alone: the agent may recover.
            "compaction_failed" => summary.error = Some("compaction_failed".into()),
            "compaction_committed" => summary.error = None,
            "agent_end" => {
                let error = data.get("error").and_then(|v| v.as_str());
                summary.terminal_state = data
                    .get("state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("completed")
                    .to_string();
                summary.error = if summary.terminal_state == "error" && summary.error.is_some() {
                    Some(format!("compaction_failed: {}", error.unwrap_or_default()))
                } else {
                    error.map(String::from)
                };
                summary.usage = data.get("usage").cloned();
                summary.duration_ms = data.get("duration_ms").and_then(|v| v.as_i64());
                // The agent's own truncation verdict (model stream cut off
                // mid-run) — carries turn/tool progress. Distinct from the
                // loop's "stream closed without a terminal event" case below.
                summary.truncation = data.get("truncation").cloned();
                return StreamOutcome::Done;
            }
            "error" => {
                let msg = data
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown error");
                summary.error = Some(if summary.error.is_some() {
                    format!("compaction_failed: {msg}")
                } else {
                    msg.to_string()
                });
                summary.terminal_state = "error".to_string();
                return StreamOutcome::Done;
            }
            _ => {}
        }
    }
    if let Some(mut writer) = live_writer {
        let _ = writer.flush();
    }
    StreamOutcome::Closed
}

fn parse_data(ev: &StreamEvent) -> Option<Value> {
    if ev.data.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(&ev.data).ok()
}
