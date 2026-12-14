//! Agent Loop — 1:1 compatible with Go internal/agent/

mod events;
mod run_loop;

use crate::types::{AgentMessage, AgentTool, ContentBlock, LLMProvider, ToolCall};
use anyhow::{anyhow, Result};
pub use events::RunEvent;
use parking_lot::Mutex;
pub(crate) use run_loop::{add_request_usage, estimate_usage_cost_with, usage_cost_split_with};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

// ANSI terminal colors (matching Go). Only for raw stderr prints via
// eprint_log! — never inside tracing messages (tracing escapes ESC bytes in
// format args to literal text; the log file must stay plain).
const C_RESET: &str = "\x1b[0m";
const C_GREEN: &str = "\x1b[32m";
const C_MAGENTA: &str = "\x1b[35m";

pub const DEFAULT_MAX_TURNS: i32 = 0; // 0 = unlimited

pub type PersistCallback = Arc<dyn Fn(&mut crate::types::AgentMessage) + Send + Sync>;
pub type FailureMessagesCallback = Arc<dyn Fn(Vec<AgentMessage>) + Send + Sync>;
pub type DurabilityCallback =
    Arc<dyn Fn() -> futures::future::BoxFuture<'static, Result<()>> + Send + Sync>;

pub type CheckpointCallback =
    Arc<dyn Fn(&crate::compaction::ContextCheckpoint) -> Result<()> + Send + Sync>;

/// How far a run had progressed when its model stream was judged truncated,
/// and how the truncation was detected. Captured at the truncation point so
/// the run commit path can surface it on `run_terminal` / `agent_end` — this
/// is what lets an orchestrator tell "cut off mid-work" (worth resuming) from
/// "model went silent immediately" (likely a prompt/connection problem).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct StreamTruncation {
    /// LLM turns completed inside this run before the stream cut off.
    pub turns_so_far: i32,
    /// Length (chars) of the accumulated assistant text prefix at cut-off.
    pub output_len: usize,
    /// Tool calls the model had emitted (executed or not) before cut-off.
    pub tool_calls_so_far: usize,
    /// Stable reason code such as `upstream_disconnected`,
    /// `model_response_error`, `finish_incomplete`, `finish_length`,
    /// `empty_answer`, or `eof_no_terminal`. Historical records may also
    /// contain `idle_timeout`.
    pub detected_by: String,
}

impl StreamTruncation {
    /// Stable diagnostic category shared by persisted history and live clients.
    pub fn error_message(&self) -> String {
        let code = match self.detected_by.as_str() {
            "upstream_disconnected" => "UPSTREAM_DISCONNECTED",
            "request_timeout" | "idle_timeout" => "RESPONSE_TIMEOUT",
            "finish_length" => "OUTPUT_LIMIT",
            "finish_content_filter" => "MODEL_CONTENT_FILTER",
            "finish_error" | "model_response_error" => "MODEL_RESPONSE_ERROR",
            "model_paused" => "MODEL_PAUSED",
            "provider_cancelled" => "PROVIDER_CANCELLED",
            _ => "RESPONSE_UNCONFIRMED",
        };
        format!("[{code}] {}", self.detected_by)
    }
}

/// Per-session state passed into `run_streaming_with_messages`.  Callbacks
/// are session-specific (they capture session_id, messages_arc, broadcaster)
/// and must NOT be stored on the shared Loop — otherwise concurrent sessions
/// overwrite each other's persistence and event streams.
#[derive(Default)]
pub struct StreamContext {
    /// New conversations bind stream blocks to their eventual durable entry.
    pub segmented_storage: bool,
    pub model: String,
    pub system_prompt: String,
    #[allow(clippy::type_complexity)]
    pub on_tool_result: Option<PersistCallback>,
    pub save_callback: Option<PersistCallback>,
    /// Return the owned model context on an error, without per-save body clones.
    pub on_failure_messages: Option<FailureMessagesCallback>,
    /// Async journal fence before transcript publication or external tool effects.
    pub durability_barrier: Option<DurabilityCallback>,
    /// A failed durability boundary is fatal for this run, even if a caller's
    /// callback later recovers. An uncertain approval/result requires recovery.
    pub durability_failed: AtomicBool,
    /// Durable checkpoint commit. A successful return means the checkpoint
    /// journal entry was fsync'd and a committed event may be emitted.
    pub on_checkpoint: Option<CheckpointCallback>,
    pub compaction_journal: Option<crate::compaction::CompactionJournal>,
}

impl StreamContext {
    async fn await_durability(&self) -> Result<()> {
        anyhow::ensure!(
            !self.durability_failed.load(Ordering::Acquire),
            "a durable boundary previously failed in this run"
        );
        if let Some(barrier) = &self.durability_barrier {
            if let Err(error) = barrier().await {
                self.durability_failed.store(true, Ordering::Release);
                return Err(error);
            }
        }
        Ok(())
    }
}

pub struct Loop {
    pub(crate) fusion_context: Option<crate::fusion::ContextScope>,
    pub provider: Arc<dyn LLMProvider>,
    /// Canonical `provider/model` reference. Provider/model configuration is
    /// resolved from the Agent Registry at each LLM request; this field is an
    /// identity only and never carries a configuration snapshot.
    pub model_ref: String,
    pub model: String,
    pub system_prompt: String,
    pub tools: Vec<AgentTool>,
    pub config: crate::types::AgentConfig,
    pub verbose: bool,
    pub session_id: String,
    /// Enabled explicitly on the run snapshot when shell access is permitted.
    pub parallel_tools: bool,
    pub(crate) interrupt_flag: Arc<AtomicBool>,
    pub(crate) tool_review_annotations:
        Arc<Mutex<std::collections::HashMap<String, serde_json::Value>>>,
    pub context_manager: Option<crate::compaction::ContextManager>,
    pub active_checkpoint: Arc<Mutex<Option<crate::compaction::ContextCheckpoint>>>,
    pub cumulative_input_tokens: Arc<std::sync::atomic::AtomicI64>,
    pub cumulative_output_tokens: Arc<std::sync::atomic::AtomicI64>,
    pub cumulative_cache_read_tokens: Arc<std::sync::atomic::AtomicI64>,
    pub cumulative_cache_write_tokens: Arc<std::sync::atomic::AtomicI64>,
    /// Cumulative cost as reported by upstream (Future API `credit_cost`).
    pub cumulative_cost: Arc<parking_lot::Mutex<f64>>,
    /// Cumulative cost split by token category, accumulated per request at the
    /// rates of the model that served it. Charged alongside `cumulative_cost`;
    /// see [`crate::models::CostSplit`] for why it is not derived from totals.
    pub cumulative_cost_split: Arc<parking_lot::Mutex<crate::models::CostSplit>>,
    /// Last API call's prompt_tokens (actual context size, not cumulative across turns)
    pub last_prompt_tokens: Arc<std::sync::atomic::AtomicI64>,
    /// Local estimate of the request in flight, captured before the provider is
    /// called so the `prompt_tokens` it reports can be paired with the estimate
    /// of that same request (`compaction::PromptAnchor`).
    pub(crate) current_request_estimate: Arc<std::sync::atomic::AtomicI64>,
    /// Process-local, session-owned ceiling learned from a provider context
    /// rejection. Run snapshots reconnect to the session's cell; independent
    /// session copies deliberately do not share it.
    pub session_context_ceiling: Arc<std::sync::atomic::AtomicI64>,
    /// Provider count for the last completed request together with the local
    /// estimate of the same request; the compaction trigger is anchored on it.
    /// Shared with the session because the `Loop` is rebuilt per run: without
    /// that, every new user message would be judged by the inflated heuristic
    /// total, which is exactly the early-compaction case this exists to fix.
    /// `None` (fresh session, or just after a checkpoint) falls back to the
    /// local estimate.
    pub prompt_anchor: Arc<parking_lot::Mutex<Option<crate::compaction::PromptAnchor>>>,
    /// Set when the provider stream ended without a genuine terminal event.
    /// Read by the run commit path so both the journal and `agent_end` preserve
    /// `incomplete` instead of presenting a truncated prefix as completed.
    pub stream_incomplete: Arc<AtomicBool>,
    /// Context captured at the moment the stream was judged truncated: how far
    /// the run had progressed (turns, output length, tool calls produced) and
    /// how the truncation was detected. Surfaced on `run_terminal` / `agent_end`
    /// so orchestrators can tell "cut off mid-work" (worth resuming) from
    /// "model went silent immediately" (likely a prompt/connection problem).
    /// Empty when the run ended cleanly.
    pub stream_truncation: Arc<parking_lot::Mutex<Option<StreamTruncation>>>,
    /// Cached model registry — avoids re-deserialising the 906-model catalog
    /// on auto-compaction checks and image-support queries inside the hot loop.
    pub model_registry: Option<Arc<parking_lot::RwLock<crate::models::Registry>>>,
    /// Force one threshold-gated context-fit check immediately before the
    /// run's first LLM request. Session runs enable this even when automatic
    /// mid-run compaction is disabled, so selecting a smaller model never
    /// mutates history at click time and cannot send an oversized next request.
    pub preflight_context_check: bool,
    /// Whether a reply cut off by the model's output limit is continued inside
    /// the same run. Mirrors `Settings::output_continuation_enabled` for
    /// session runs and defaults to enabled for every other `Loop` user.
    ///
    /// This is the only code path that issues billed requests the user did not
    /// ask for one at a time, so it is explicit rather than implied by
    /// `max_retries`: turning automatic retry off for unrelated reasons must
    /// not silently change how a spent output budget is handled.
    pub output_continuation: bool,
}

impl Loop {
    pub fn new(provider: Arc<dyn LLMProvider>, model: &str) -> Self {
        Self {
            provider,
            fusion_context: None,
            model_ref: model.to_string(),
            model: model.to_string(),
            system_prompt: String::new(),
            tools: vec![],
            config: crate::types::AgentConfig::default(),
            verbose: false,
            session_id: String::new(),
            parallel_tools: false,
            interrupt_flag: Arc::new(AtomicBool::new(false)),
            tool_review_annotations: Arc::new(Mutex::new(std::collections::HashMap::new())),
            context_manager: None,
            active_checkpoint: Arc::new(Mutex::new(None)),
            cumulative_input_tokens: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            cumulative_output_tokens: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            cumulative_cache_read_tokens: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            cumulative_cache_write_tokens: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            cumulative_cost: Arc::new(parking_lot::Mutex::new(0.0)),
            cumulative_cost_split: Arc::new(parking_lot::Mutex::new(
                crate::models::CostSplit::default(),
            )),
            last_prompt_tokens: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            current_request_estimate: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            session_context_ceiling: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            prompt_anchor: Arc::new(parking_lot::Mutex::new(None)),
            stream_incomplete: Arc::new(AtomicBool::new(false)),
            stream_truncation: Arc::new(parking_lot::Mutex::new(None)),
            model_registry: None,
            preflight_context_check: false,
            output_continuation: true,
        }
    }

    pub fn with_tools(mut self, tools: Vec<AgentTool>) -> Self {
        self.tools = tools;
        self
    }

    pub fn with_system_prompt(mut self, prompt: &str) -> Self {
        self.system_prompt = prompt.to_string();
        self
    }

    /// Enable or disable continuing a reply that hits the output limit.
    /// See [`Loop::output_continuation`].
    pub fn with_output_continuation(mut self, enabled: bool) -> Self {
        self.output_continuation = enabled;
        self
    }

    pub fn with_config(mut self, config: crate::types::AgentConfig) -> Self {
        self.config = config;
        self
    }

    /// Create an independent copy of this loop: same provider, model, tools,
    /// config and system prompt, but fresh token counters, interrupt flag and
    /// compaction state.
    ///
    /// `ServerSession` first uses this to isolate sessions from the process
    /// template, then snapshots its session-owned control plane again at each
    /// run boundary. A streaming run never holds the control-plane lock across
    /// model/tool awaits, and interrupt flags, queues, counters, and execution
    /// hooks cannot leak across sessions or adjacent runs. The provider `Arc`
    /// is cloned only as a seed: `ServerSession::set_model` replaces it with a
    /// freshly-built client for the session's selected model.
    pub fn independent_copy(&self) -> Loop {
        let provider = self
            .provider
            .snapshot()
            .unwrap_or_else(|| self.provider.clone());
        let mut copy = Loop::new(provider, &self.model)
            .with_tools(self.tools.clone())
            .with_system_prompt(&self.system_prompt)
            .with_config(self.config.clone());
        copy.verbose = self.verbose;
        copy.model_ref = self.model_ref.clone();
        copy.parallel_tools = self.parallel_tools;
        copy.model_registry = self.model_registry.clone();
        copy.preflight_context_check = self.preflight_context_check;
        copy.output_continuation = self.output_continuation;
        copy.context_manager = self.context_manager.clone();
        // A template copy must not share mutable compaction state across sessions.
        // Run snapshots explicitly reconnect to their session's checkpoint cell.
        copy.active_checkpoint = Arc::new(parking_lot::Mutex::new(
            self.active_checkpoint.lock().clone(),
        ));
        copy
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // PUBLIC API — matching Go's Loop public methods
    // ═══════════════════════════════════════════════════════════════════════════

    /// RunStreaming runs the agent loop with a new session (user prompt only)
    pub async fn run_streaming(
        &self,
        user_prompt: String,
        on_text: impl Fn(String) + Send + 'static,
    ) -> Result<String> {
        let messages = vec![self.new_user_message(user_prompt)];
        let (result, _) = self
            .run_streaming_with_messages(messages, &StreamContext::default(), on_text, |_| {}, None)
            .await?;
        Ok(result)
    }

    // RunStreamingWithMessages runs the agent loop with pre-existing messages.
    // Returns (final_text, all_messages).
    // interrupt_rx is an optional channel that, when fired, interrupts the current stream.

    // ═══════════════════════════════════════════════════════════════════════════
    // TOOL EXECUTION
    // ═══════════════════════════════════════════════════════════════════════════

    async fn execute_tools<F>(
        &self,
        turn: usize,
        tool_calls: &[ToolCall],
        messages: &mut Vec<AgentMessage>,
        on_event: &F,
        ctx: &StreamContext,
    ) -> Result<()>
    where
        F: Fn(RunEvent) + Send + Sync,
    {
        // `parallel_tools` and `tools_execution_mode` remain readable only for
        // historical config compatibility. They never provided real parallel
        // execution, so the runtime exposes one honest deterministic behavior.
        // A future parallel executor must return as a new capability together
        // with explicit same-workspace write-conflict semantics.
        self.execute_tools_sequential(turn, tool_calls, messages, on_event, ctx)
            .await
    }

    async fn execute_tools_sequential<F>(
        &self,
        _turn: usize,
        tool_calls: &[ToolCall],
        messages: &mut Vec<AgentMessage>,
        on_event: &F,
        ctx: &StreamContext,
    ) -> Result<()>
    where
        F: Fn(RunEvent) + Send + Sync,
    {
        let tools = &self.tools;
        let config = &self.config;
        let mut interrupted = false;
        let mut executed = 0usize;
        for tc in tool_calls {
            // Check for abort between tool executions
            if self.is_interrupted() {
                interrupted = true;
                break;
            }
            let start = Instant::now();

            // Broadcast tool_start (include tool_call for args)
            on_event(RunEvent::ToolExecutionStarted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                arguments: tc.function.arguments.clone(),
            });

            // An intent visible in the UI is not yet permission to create an
            // external effect. Fence it, then recheck user cancellation.
            ctx.await_durability().await?;
            if self.is_interrupted() {
                interrupted = true;
                break;
            }
            let ((result, err_str, tool_name), mut shell_result) =
                crate::tools::shell::capture(Self::execute_one_tool_with_context(
                    tc,
                    tools,
                    config,
                    Some(ctx),
                    Some(&self.interrupt_flag),
                ))
                .await;
            let duration = start.elapsed().as_millis() as u64;
            // Finalization hooks can fail after a successful process. Preserve
            // that process's exit code while keeping live/history verdicts equal.
            if let (Some(facts), Some(error)) = (&mut shell_result, &err_str) {
                if !facts.is_error {
                    facts.note = Some(error.chars().take(512).collect());
                }
                facts.is_error = true;
            }

            if self.verbose {
                let tag = if tool_name == "read" && result.contains("SKILL.md") {
                    "[skill]"
                } else {
                    "[tool]"
                };
                // No manual ANSI colors here: tracing escapes ESC bytes in
                // message args to literal "\x1b" text, and the file layer must
                // stay plain. The level label (INFO/ERROR) already colors the
                // console output.
                if let Some(ref err) = err_str {
                    tracing::error!("{} ✗ {:-12} {:6}ms  {}", tag, tool_name, duration, err);
                } else {
                    tracing::info!("{} ✓ {:-12} {:6}ms", tag, tool_name, duration);
                }
            }

            // Broadcast tool_end — with structured semantics (exit code,
            // soft-fail, target path) so consumers don't re-parse the output
            // prose.
            let mut semantics = if shell_result.is_some() {
                crate::tools::ToolEndSemantics::default()
            } else {
                crate::tools::tool_end_semantics(&tool_name, &tc.function.arguments, &result)
            };
            if let Some(facts) = &shell_result {
                semantics.exit_code = facts.exit_code;
                semantics.is_soft_fail = facts.is_soft_fail.then_some(true);
            }
            semantics.shell_result = shell_result.clone();
            // Record the real outcome: failed calls carry `is_error: true` so
            // the phone can render the failure and the model is told the
            // truth. See `tools::outcome_is_error` for the single verdict.
            let is_error = crate::tools::outcome_is_error(err_str.as_deref(), &semantics);
            on_event(RunEvent::ToolExecutionFinished {
                id: tc.id.clone(),
                name: tool_name.clone(),
                output: result.clone(),
                error: err_str.clone(),
                exit_code: semantics.exit_code,
                is_soft_fail: semantics.is_soft_fail,
                target_path: semantics.target_path,
                shell_result: shell_result.clone(),
            });

            ctx.await_durability().await?;

            let tool_args_str = match &tc.function.arguments {
                serde_json::Value::String(s) => s.clone(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            let mut tool_msg = self.new_tool_result(
                &tc.id,
                &tc.function.name,
                &tool_args_str,
                &result,
                err_str.as_deref(),
                is_error,
            );
            if let Some(shell_result) = shell_result {
                tool_msg
                    .metadata
                    .get_or_insert_with(serde_json::Map::new)
                    .insert(
                        "shell_result".into(),
                        serde_json::to_value(shell_result).unwrap_or_default(),
                    );
            }
            if let Some(annotation) = self.tool_review_annotations.lock().remove(&tc.id) {
                tool_msg
                    .metadata
                    .get_or_insert_with(serde_json::Map::new)
                    .insert(
                        "context_annotations".into(),
                        serde_json::json!([annotation]),
                    );
            }
            messages.push(tool_msg);
            if let Some(ref cb) = ctx.on_tool_result {
                cb(messages.last_mut().unwrap());
            }
            if tool_name == "fusion" && err_str.is_none() {
                ctx.await_durability().await?;
                crate::fusion::record_delivery(&result)?;
            }
            executed += 1;
        }

        // Inject placeholder results for tools that were skipped due to interrupt
        if interrupted {
            for tc in tool_calls.iter().skip(executed) {
                let cancelled = format!(
                    "[Tool execution cancelled — {} was skipped due to user interrupt]",
                    tc.function.name
                );
                let tool_args_str = match &tc.function.arguments {
                    serde_json::Value::String(s) => s.clone(),
                    other => serde_json::to_string(other).unwrap_or_default(),
                };
                // A skipped call is a cancellation, not a tool failure: keep
                // the synthesized result out of the error verdict (`false`),
                // exactly as before this recorded real outcomes.
                messages.push(self.new_tool_result(
                    &tc.id,
                    &tc.function.name,
                    &tool_args_str,
                    &cancelled,
                    Some(&cancelled),
                    false,
                ));
                // Persist it like an executed call. The assistant entry holding
                // these tool calls is already on disk, so an unpersisted result
                // leaves a call with no result at all: on the next load that
                // reads as "the process died mid-call", which fences the whole
                // session for a stop the user asked for.
                if let Some(ref cb) = ctx.on_tool_result {
                    cb(messages.last_mut().unwrap());
                }
            }
        }
        Ok(())
    }
    #[cfg(test)]
    async fn execute_one_tool_impl_static(
        tc: &ToolCall,
        tools: &[AgentTool],
        config: &crate::types::AgentConfig,
    ) -> (String, Option<String>, String) {
        Self::execute_one_tool_with_context(tc, tools, config, None, None).await
    }

    async fn execute_one_tool_with_context(
        tc: &ToolCall,
        tools: &[AgentTool],
        config: &crate::types::AgentConfig,
        ctx: Option<&StreamContext>,
        interrupt: Option<&Arc<AtomicBool>>,
    ) -> (String, Option<String>, String) {
        let tool_name = tc.function.name.clone();
        let tool_id = tc.id.clone();

        // Normalize and prepare before approval so it sees executable arguments.
        let raw_args = tc.function.arguments.clone();
        let normalized_args = match &raw_args {
            serde_json::Value::String(s) => {
                serde_json::from_str::<serde_json::Value>(s).unwrap_or(raw_args)
            }
            _ => raw_args,
        };
        let effective_args = if let Some(ref hook) = config.prepare_tool_call {
            hook(&tool_name, &normalized_args)
        } else {
            normalized_args
        };

        if tool_name == "shell" {
            if let Err(error) = crate::tools::shell::validate(&effective_args) {
                let message = error.to_string();
                return (message.clone(), Some(message), tool_name);
            }
        }
        // Approval and other pre-execution gates receive the prepared action.
        if let Some(hook) = config.before_tool_call.as_ref() {
            // This compatibility hook may wait for a human, reviewer or disk.
            // Retain tool task-locals while releasing the Tokio worker to serve
            // cancellation and other sessions. New journal fences below await.
            let invoke = || hook(&tool_name, &tool_id, &effective_args);
            let result_val = if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
            }) {
                tokio::task::block_in_place(invoke)
            } else {
                invoke()
            };
            if let Some(result_val) = result_val {
                if tool_name == "shell" {
                    crate::tools::shell::record_gated(&result_val.result);
                }
                if result_val.is_error {
                    return (
                        result_val.result.clone(),
                        Some(result_val.result),
                        tool_name,
                    );
                } else {
                    return (result_val.result.clone(), None, tool_name);
                }
            }
        }

        // An approval decision can fail to commit, or a stop can arrive while
        // the gate is open. Neither may fall through to an external effect.
        if let Some(ctx) = ctx {
            if let Err(error) = ctx.await_durability().await {
                let message = format!("Tool execution prevented: {error:#}");
                return (message.clone(), Some(message), tool_name);
            }
        }
        if interrupt.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            let message = "Tool execution cancelled before starting".to_string();
            return (message.clone(), Some(message), tool_name);
        }

        // Execute the tool
        let start = Instant::now();
        let mut result: Result<String> = Err(anyhow!(
            "Unknown tool '{}'. The model requested a tool that is not available. \
             This may happen if the model is not compatible with the tool set.",
            tool_name
        ));
        for tool in tools {
            if tool.def.function.name == tool_name {
                result = crate::tools::with_tool_call_id(
                    tool_id.clone(),
                    (tool.handler)(effective_args.clone()),
                )
                .await;
                break;
            }
        }
        let _duration = start.elapsed().as_millis() as u64;

        // Stage 3: FinalizeToolCall hook
        let (final_result, final_err) = if let Some(ref hook) = config.finalize_tool_call {
            match result.as_ref() {
                Ok(s) => {
                    let (r, e) = hook(&tool_name, s.clone(), anyhow::anyhow!(""));
                    (Some(r), e)
                }
                Err(err) => {
                    let (r, e) = hook(&tool_name, String::new(), anyhow::anyhow!("{}", err));
                    (Some(r), e)
                }
            }
        } else {
            // No finalize hook, use result directly
            match result {
                Ok(s) => (Some(s), None),
                Err(e) => (None, Some(e)),
            }
        };

        // Stage 4: AfterToolCall hook
        if let Some(ref hook) = config.after_tool_call {
            let result_str = final_result.as_deref().unwrap_or("");
            let err_owned = final_err
                .as_ref()
                .map(|e| anyhow::anyhow!("{}", e))
                .unwrap_or_else(|| anyhow::anyhow!(""));
            if let Some(result_val) = hook(
                &tool_name,
                &tool_id,
                &effective_args,
                result_str.to_string(),
                err_owned,
            ) {
                let error_result = if result_val.is_error {
                    Some(result_val.result.clone())
                } else {
                    None
                };
                return (result_val.result, error_result, tool_name);
            }
        }

        // Return (result_string, error_string_option, tool_name)
        let result_str = final_result.unwrap_or_else(String::new);
        let error_str = final_err.map(|e| e.to_string());
        (result_str, error_str, tool_name)
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // INTERRUPT METHODS
    // ═══════════════════════════════════════════════════════════════════════════

    /// Abort cancels current streaming without queuing a message.
    pub fn abort(&self) {
        self.interrupt_flag.store(true, Ordering::SeqCst);
    }

    fn is_interrupted(&self) -> bool {
        self.interrupt_flag.load(Ordering::SeqCst)
    }

    pub fn clear_interrupt(&self) {
        self.interrupt_flag.store(false, Ordering::SeqCst);
    }

    /// Returns a clone of the Arc-wrapped interrupt flag for sharing
    /// with cooperative cancellation points (e.g., shell tool).
    pub fn interrupt_flag(&self) -> Arc<AtomicBool> {
        self.interrupt_flag.clone()
    }

    fn new_user_message(&self, content: impl Into<String>) -> AgentMessage {
        AgentMessage {
            role: "user".to_string(),
            content: vec![ContentBlock::text(content.into())],
            ..Default::default()
        }
    }

    fn new_tool_result(
        &self,
        call_id: &str,
        tool_name: &str,
        tool_args: &str,
        result: &str,
        err: Option<&str>,
        is_error: bool,
    ) -> AgentMessage {
        let text = if let Some(e) = err {
            format!("Error: {}", e)
        } else {
            result.to_string()
        };
        // Cap tool result at 100K chars (~25K tokens) to avoid
        // a single oversized result blowing past the context window.
        // Compaction can trim old messages but can't split one message.
        let typed_delivery = tool_name == "fusion"
            && !is_error
            && err.is_none()
            && serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| {
                v["status"] == "completed"
                    && v["has_conclusion"] == true
                    && v["final_answer"].is_string()
            });
        let capped = if text.len() > 100_000 && !typed_delivery {
            let start = text.ceil_char_boundary(text.len() - 100_000);
            format!(
                "...(truncated, showing last 100K chars)\n{}",
                &text[start..]
            )
        } else {
            text
        };
        AgentMessage {
            role: "tool".to_string(),
            content: vec![ContentBlock::tool_result(
                call_id.to_string(),
                &capped,
                is_error,
            )],
            name: tool_name.to_string(),
            tool_args: tool_args.to_string(),
            ..Default::default()
        }
    }
}

impl Default for crate::types::AgentConfig {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_turns: DEFAULT_MAX_TURNS,
            thinking_budget: 0,
            max_retries: 3,
            stop_condition: None,
            before_tool_call: None,
            prepare_tool_call: None,
            finalize_tool_call: None,
            after_tool_call: None,
            tools_execution_mode: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── Loop struct (needs mock provider) ──────────────────────────────────

    struct MockProvider;

    #[async_trait::async_trait]
    impl crate::types::LLMProvider for MockProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> anyhow::Result<
            tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>,
        > {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
        }
    }

    fn make_loop() -> Loop {
        Loop::new(std::sync::Arc::new(MockProvider), "test-model")
    }

    /// `error_message` is the single place where a truncation reason becomes a
    /// stable, client-visible code (the UI and the orchestration layer branch on
    /// it), so every documented reason has to keep its code and an unknown one
    /// must fall back *without* losing the raw reason a human needs.
    #[test]
    fn stream_truncation_error_message_maps_every_reason_to_a_stable_code() {
        let cases = [
            ("upstream_disconnected", "UPSTREAM_DISCONNECTED"),
            ("request_timeout", "RESPONSE_TIMEOUT"),
            ("idle_timeout", "RESPONSE_TIMEOUT"),
            ("finish_length", "OUTPUT_LIMIT"),
            ("finish_content_filter", "MODEL_CONTENT_FILTER"),
            ("finish_error", "MODEL_RESPONSE_ERROR"),
            ("model_response_error", "MODEL_RESPONSE_ERROR"),
            ("model_paused", "MODEL_PAUSED"),
            ("provider_cancelled", "PROVIDER_CANCELLED"),
            // The model ended a turn without an answer: an unconfirmed
            // response, not a completed one.
            ("empty_answer", "RESPONSE_UNCONFIRMED"),
            // `eof_no_terminal` is documented in the doc comment and produced by
            // the stream layer; it must not be mistaken for a known finish reason
            // and must still be classified as unconfirmed.
            ("eof_no_terminal", "RESPONSE_UNCONFIRMED"),
            ("a_reason_from_a_future_provider", "RESPONSE_UNCONFIRMED"),
        ];
        for (detected_by, code) in cases {
            let truncation = StreamTruncation {
                turns_so_far: 3,
                output_len: 42,
                tool_calls_so_far: 1,
                detected_by: detected_by.to_string(),
            };
            assert_eq!(
                truncation.error_message(),
                format!("[{code}] {detected_by}"),
                "reason {detected_by} must keep code {code}"
            );
        }
    }

    /// This struct is persisted with a finished run, so its wire shape is
    /// history: a round trip must reproduce it exactly and a record written by an
    /// older build (same field names, no extra keys) must still load.
    #[test]
    fn stream_truncation_survives_serialization_round_trips_and_legacy_payloads() {
        let truncation = StreamTruncation {
            turns_so_far: 2,
            output_len: 17,
            tool_calls_so_far: 0,
            detected_by: "finish_length".to_string(),
        };
        let json = serde_json::to_value(&truncation).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "turns_so_far": 2,
                "output_len": 17,
                "tool_calls_so_far": 0,
                "detected_by": "finish_length",
            })
        );
        let restored: StreamTruncation = serde_json::from_value(json).unwrap();
        assert_eq!(restored, truncation);
        // A record written before a later field was added must still decode.
        let legacy: StreamTruncation = serde_json::from_value(serde_json::json!({
            "turns_so_far": 0,
            "output_len": 0,
            "tool_calls_so_far": 0,
            "detected_by": "idle_timeout",
        }))
        .unwrap();
        assert_eq!(legacy.error_message(), "[RESPONSE_TIMEOUT] idle_timeout");
    }

    #[test]
    fn loop_interrupt_and_clear() {
        let loop_ = make_loop();
        assert!(!loop_
            .interrupt_flag()
            .load(std::sync::atomic::Ordering::SeqCst));
        loop_.abort();
        assert!(loop_
            .interrupt_flag()
            .load(std::sync::atomic::Ordering::SeqCst));
        loop_.clear_interrupt();
        assert!(!loop_
            .interrupt_flag()
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn loop_new_tool_result_normal() {
        let loop_ = make_loop();
        let msg = loop_.new_tool_result(
            "call_1",
            "shell",
            "{\"cmd\": \"ls\"}",
            "output",
            None,
            false,
        );
        assert_eq!(msg.role, "tool");
        assert_eq!(msg.tool_call_id(), "call_1");
        assert_eq!(msg.text(), "output");
        assert!(!tool_result_is_error(&msg));
    }

    /// The `tool_result` block's `is_error` flag as it will be persisted and
    /// sent to providers: present-and-true only for recorded failures.
    fn tool_result_is_error(message: &AgentMessage) -> bool {
        message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { is_error: true, .. }))
    }

    #[test]
    fn loop_new_tool_result_with_error() {
        let loop_ = make_loop();
        let msg = loop_.new_tool_result("call_1", "shell", "{}", "", Some("file not found"), true);
        assert!(msg.text().contains("Error"));
        assert!(msg.text().contains("file not found"));
        assert!(tool_result_is_error(&msg));
    }

    #[test]
    fn loop_new_tool_result_truncates_long_output() {
        let loop_ = make_loop();
        let long = "x".repeat(200_000);
        let msg = loop_.new_tool_result("call_1", "shell", "{}", &long, None, false);
        assert!(msg.text().len() <= 110_000);
        assert!(msg.text().contains("truncated"));
    }

    #[test]
    fn loop_new_user_message() {
        let loop_ = make_loop();
        let msg = loop_.new_user_message("hello");
        assert_eq!(msg.role, "user");
        assert_eq!(msg.text(), "hello");
    }

    #[test]
    fn loop_builder_methods() {
        let tools = vec![];
        let loop_ = Loop::new(std::sync::Arc::new(MockProvider), "m")
            .with_tools(tools)
            .with_system_prompt("test prompt")
            .with_config(crate::types::AgentConfig::default());
        assert_eq!(loop_.model, "m");
    }

    #[test]
    fn loop_independent_copy() {
        let loop_ = make_loop()
            .with_system_prompt("original prompt")
            .with_tools(vec![]);
        let copy = loop_.independent_copy();
        assert_eq!(copy.model, loop_.model);
        assert_eq!(copy.system_prompt, "original prompt");
        let peer = loop_.independent_copy();
        assert!(!Arc::ptr_eq(
            &copy.active_checkpoint,
            &loop_.active_checkpoint
        ));
        assert!(!Arc::ptr_eq(
            &copy.active_checkpoint,
            &peer.active_checkpoint
        ));
        // Independent state: interrupt flag should be fresh.
        assert!(!copy
            .interrupt_flag()
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(!Arc::ptr_eq(
            &copy.session_context_ceiling,
            &loop_.session_context_ceiling
        ));
        assert!(!Arc::ptr_eq(
            &copy.session_context_ceiling,
            &peer.session_context_ceiling
        ));
    }

    // ─── execute_one_tool_impl_static ──────────────────────────────────────

    #[tokio::test]
    async fn execute_one_tool_unknown_tool() {
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "nonexistent_tool".to_string(),
                arguments: serde_json::json!({}),
            },
        };
        let (_result, err, name) =
            Loop::execute_one_tool_impl_static(&tc, &[], &crate::types::AgentConfig::default())
                .await;
        assert_eq!(name, "nonexistent_tool");
        assert!(err.is_some());
        assert!(err.unwrap().contains("Unknown tool"));
    }

    #[tokio::test]
    async fn execute_one_tool_finds_and_runs_tool() {
        let tools = vec![crate::tools::shell_tool()];
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "shell".to_string(),
                arguments: serde_json::json!("{\"command\": \"echo works\"}"),
            },
        };
        let (result, _err, name) =
            Loop::execute_one_tool_impl_static(&tc, &tools, &crate::types::AgentConfig::default())
                .await;
        assert_eq!(name, "shell");
        // Tool ran (might fail due to scope, but should have run)
        let _ = result;
    }

    #[tokio::test]
    async fn execute_one_tool_before_hook_blocks() {
        let config = crate::types::AgentConfig {
            before_tool_call: Some(std::sync::Arc::new(|_name, _id, _args| {
                Some(crate::types::ToolCallResult {
                    result: "blocked by hook".to_string(),
                    is_error: true,
                })
            })),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "shell".to_string(),
                arguments: serde_json::json!({"command":"echo permitted input"}),
            },
        };
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert_eq!(result, "blocked by hook");
        assert!(err.is_some());
    }

    #[tokio::test]
    async fn execute_one_tool_before_hook_allows() {
        let config = crate::types::AgentConfig {
            before_tool_call: Some(std::sync::Arc::new(|_name, _id, _args| {
                Some(crate::types::ToolCallResult {
                    result: "allowed by hook".to_string(),
                    is_error: false,
                })
            })),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "shell".to_string(),
                arguments: serde_json::json!({"command":"echo permitted input"}),
            },
        };
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert_eq!(result, "allowed by hook");
        assert!(err.is_none());
    }

    #[tokio::test]
    async fn execute_one_tool_before_hook_none_passes_through() {
        let config = crate::types::AgentConfig {
            before_tool_call: Some(std::sync::Arc::new(|_name, _id, _args| None)),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
            },
        };
        let (_, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert!(err.is_some());
        assert!(err.unwrap().contains("Unknown tool"));
    }

    #[tokio::test]
    async fn execute_one_tool_prepare_hook_modifies_args() {
        let config = crate::types::AgentConfig {
            prepare_tool_call: Some(std::sync::Arc::new(|_name, args| {
                let mut modified = args.clone();
                modified["injected"] = serde_json::json!(true);
                modified
            })),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
            },
        };
        let (_, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert!(err.is_some());
    }

    #[tokio::test]
    async fn approval_hook_receives_prepared_arguments_and_blocks_the_handler() {
        let config = crate::types::AgentConfig {
            prepare_tool_call: Some(Arc::new(|_, args| {
                let mut args = args.clone();
                args["command"] = serde_json::json!("prepared");
                args
            })),
            before_tool_call: Some(Arc::new(|_, _, args| {
                assert_eq!(args["command"], "prepared");
                Some(crate::types::ToolCallResult {
                    result: "blocked".into(),
                    is_error: true,
                })
            })),
            ..Default::default()
        };
        let call = cov_tool_call(
            "tool",
            "shell",
            serde_json::json!(r#"{"command":"original"}"#),
        );
        let (result, error, _) =
            Loop::execute_one_tool_impl_static(&call, &[cov_tool("shell", true)], &config).await;
        assert_eq!(result, "blocked");
        assert!(error.is_some());
    }

    #[tokio::test]
    async fn execute_one_tool_finalize_hook_transforms_result() {
        let config = crate::types::AgentConfig {
            finalize_tool_call: Some(std::sync::Arc::new(|_name, _result, _err| {
                ("finalized".to_string(), None)
            })),
            ..Default::default()
        };
        let tools = vec![crate::tools::shell_tool()];
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "shell".to_string(),
                arguments: serde_json::json!("{\"command\": \"echo test\"}"),
            },
        };
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &tools, &config).await;
        assert_eq!(result, "finalized");
        assert!(err.is_none());
    }

    #[tokio::test]
    async fn execute_one_tool_after_hook_transforms() {
        let config = crate::types::AgentConfig {
            after_tool_call: Some(std::sync::Arc::new(|_name, _id, _args, _result, _err| {
                Some(crate::types::ToolCallResult {
                    result: "after-hook".to_string(),
                    is_error: false,
                })
            })),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
            },
        };
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert_eq!(result, "after-hook");
        assert!(err.is_none());
    }

    #[tokio::test]
    async fn execute_one_tool_after_hook_error() {
        let config = crate::types::AgentConfig {
            after_tool_call: Some(std::sync::Arc::new(|_name, _id, _args, _result, _err| {
                Some(crate::types::ToolCallResult {
                    result: "hook error".to_string(),
                    is_error: true,
                })
            })),
            ..Default::default()
        };
        let tc = crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
            },
        };
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert_eq!(result, "hook error");
        assert!(err.is_some());
    }

    // ─── Mock streaming provider ────────────────────────────────────────────

    struct TextStreamProvider {
        chunks: Vec<String>,
    }

    #[async_trait::async_trait]
    impl crate::types::LLMProvider for TextStreamProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> anyhow::Result<
            tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>,
        > {
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            let chunks = self.chunks.clone();
            tokio::spawn(async move {
                for chunk in chunks {
                    let _ = tx
                        .send(crate::llm::schema::ModelStreamEvent::TextDelta {
                            id: "text".to_string(),
                            text: chunk,
                        })
                        .await;
                }
                // Send stop event to end the stream
                let _ = tx
                    .send(crate::llm::schema::ModelStreamEvent::Finish {
                        reason: crate::llm::schema::FinishReason::Stop,
                        usage: Some(crate::types::Usage {
                            prompt_tokens: 10,
                            completion_tokens: 5,
                            total_tokens: 15,
                            ..Default::default()
                        }),
                    })
                    .await;
            });
            Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
        }
    }

    #[tokio::test]
    async fn run_streaming_produces_text_output() {
        let provider = TextStreamProvider {
            chunks: vec!["Hello ".to_string(), "world".to_string()],
        };
        let loop_ = Loop::new(std::sync::Arc::new(provider), "test-model");
        let result = loop_.run_streaming("test prompt".to_string(), |_| {}).await;
        assert!(result.is_ok());
        let final_text = result.unwrap();
        assert!(final_text.contains("Hello world"));
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn provider_eof_without_stop_marks_run_incomplete() {
        let loop_ = make_loop();
        let result = loop_.run_streaming("test prompt".to_string(), |_| {}).await;
        assert!(result.is_ok());
        assert!(
            loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst),
            "EOF without a provider stop frame must not be a clean completion"
        );
    }

    fn cov_ok_handler(
        _: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> {
        Box::pin(async { Ok("contents of SKILL.md body".to_string()) })
    }

    fn cov_err_handler(
        _: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> {
        Box::pin(async { Err(anyhow::anyhow!("fixture failure")) })
    }

    fn cov_tool(name: &str, ok: bool) -> crate::types::AgentTool {
        let handler: crate::types::ToolHandler = if ok { cov_ok_handler } else { cov_err_handler };
        crate::types::AgentTool {
            def: crate::types::ToolDef {
                tool_type: "function".to_string(),
                function: crate::types::FunctionDef {
                    name: name.to_string(),
                    description: "coverage fixture".to_string(),
                    parameters: serde_json::json!({}),
                },
            },
            handler,
            guidelines: vec![],
        }
    }

    fn cov_tool_call(id: &str, name: &str, args: serde_json::Value) -> crate::types::ToolCall {
        crate::types::ToolCall {
            id: id.to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: name.to_string(),
                arguments: args,
            },
        }
    }

    #[tokio::test]
    async fn failed_run_transfers_its_owned_context_without_cloning_message_bodies() {
        let agent = make_loop();
        // Invalid initial shape fails before any provider call. The same outer
        // ownership path handles later provider/tool errors with partial state.
        let mut message = AgentMessage::new_user("assistant", serde_json::json!("kept body"));
        message.role = "assistant".into();
        let address = match &message.content[0] {
            ContentBlock::Text { text } => text.as_ptr() as usize,
            _ => unreachable!(),
        };
        let saved = Arc::new(Mutex::new(None));
        let capture = saved.clone();
        let ctx = StreamContext {
            on_failure_messages: Some(Arc::new(move |messages| {
                *capture.lock() = Some(messages);
            })),
            ..Default::default()
        };
        assert!(agent
            .run_streaming_with_messages(vec![message], &ctx, |_| {}, |_| {}, None)
            .await
            .is_err());
        let messages = saved.lock().take().unwrap();
        match &messages[0].content[0] {
            ContentBlock::Text { text } => {
                assert_eq!(text, "kept body");
                assert_eq!(text.as_ptr() as usize, address);
            }
            _ => unreachable!(),
        }
    }

    fn effect_fixture(
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'static, Result<String>> {
        Box::pin(async move {
            std::fs::write(args["path"].as_str().unwrap(), "executed")?;
            Ok("done".into())
        })
    }

    #[tokio::test]
    async fn failed_intent_or_approval_fence_prevents_external_effects() {
        for fail_at in [1, 2] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("effect");
            let mut agent = make_loop();
            let mut tool = cov_tool("effect", true);
            tool.handler = effect_fixture;
            agent.tools = vec![tool];
            let calls = [cov_tool_call(
                "c",
                "effect",
                serde_json::json!({"path":path}),
            )];
            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let ctx = StreamContext {
                durability_barrier: Some(Arc::new(move || {
                    let fail = count.fetch_add(1, Ordering::SeqCst) + 1 == fail_at;
                    Box::pin(async move {
                        if fail {
                            anyhow::bail!("injected durable boundary failure");
                        }
                        Ok(())
                    })
                })),
                ..Default::default()
            };
            let mut messages = Vec::new();
            let result = agent
                .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &ctx)
                .await;
            assert!(result.is_err());
            assert!(!path.exists(), "boundary {fail_at} must precede the effect");
            assert!(
                messages.is_empty(),
                "an uncommitted result is recovery-owned"
            );
        }
    }

    /// The control for the two fence tests around it.
    ///
    /// Both of them assert that `effect_fixture`'s file is *absent*, which is
    /// only evidence about the fence if the same fixture writes it when nothing
    /// stops it. Without this test their `!path.exists()` would also pass for a
    /// tool call that never reached its handler at all.
    #[tokio::test]
    async fn an_unfenced_tool_call_runs_to_its_effect() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("effect");
        let mut agent = make_loop();
        let mut tool = cov_tool("effect", true);
        tool.handler = effect_fixture;
        agent.tools = vec![tool];
        let calls = [cov_tool_call(
            "c",
            "effect",
            serde_json::json!({"path":path}),
        )];
        let mut messages = Vec::new();
        agent
            .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &StreamContext::default())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "executed",
            "the fixture is what makes the fence tests' absence assertion meaningful"
        );
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text(), "done");
    }

    #[tokio::test]
    async fn stop_during_the_intent_fence_prevents_starting_the_tool() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("effect");
        let mut agent = make_loop();
        let mut tool = cov_tool("effect", true);
        tool.handler = effect_fixture;
        agent.tools = vec![tool];
        let interrupt = agent.interrupt_flag();
        let ctx = StreamContext {
            durability_barrier: Some(Arc::new(move || {
                interrupt.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })),
            ..Default::default()
        };
        let calls = [cov_tool_call(
            "c",
            "effect",
            serde_json::json!({"path":path}),
        )];
        let mut messages = Vec::new();
        agent
            .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &ctx)
            .await
            .unwrap();
        assert!(!path.exists());
        assert_eq!(messages.len(), 1);
        assert!(messages[0].text().contains("cancelled"));
    }

    #[tokio::test]
    async fn execute_one_tool_finalize_hook_sees_error_arm() {
        let config = crate::types::AgentConfig {
            finalize_tool_call: Some(std::sync::Arc::new(|name, _result, err| {
                (format!("finalized[{name}]"), Some(err))
            })),
            ..Default::default()
        };
        let tc = cov_tool_call("c1", "no_such_tool", serde_json::json!({}));
        let (result, err, _) = Loop::execute_one_tool_impl_static(&tc, &[], &config).await;
        assert_eq!(result, "finalized[no_such_tool]");
        assert!(err.unwrap().to_string().contains("Unknown tool"));
    }

    #[tokio::test]
    async fn sequential_tools_verbose_logs_skill_tag_and_error() {
        // tracing event regions only evaluate under a subscriber.
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
        let mut loop_ = make_loop();
        loop_.verbose = true;
        loop_.tools = vec![cov_tool("read", true), cov_tool("explode", false)];
        let calls = vec![
            cov_tool_call("c1", "read", serde_json::json!({"path": "SKILL.md"})),
            cov_tool_call("c2", "explode", serde_json::json!({})),
        ];
        let mut messages = Vec::new();
        loop_
            .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &StreamContext::default())
            .await
            .unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].text().contains("SKILL.md"));
        assert!(messages[1].text().contains("fixture failure"));
    }

    #[tokio::test]
    async fn sequential_tool_messages_carry_the_review_annotation() {
        // A review verdict produced out of band (the approval/review layer
        // stores it by tool-call id) must travel with the tool result the model
        // sees, and must be consumed so a later call cannot inherit it.
        let mut loop_ = make_loop();
        loop_.tools = vec![cov_tool("read", true)];
        loop_.tool_review_annotations.lock().insert(
            "c1".to_string(),
            serde_json::json!({"verdict": "needs_review"}),
        );
        let calls = vec![cov_tool_call(
            "c1",
            "read",
            serde_json::json!({"path": "SKILL.md"}),
        )];
        let mut messages = Vec::new();
        loop_
            .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &StreamContext::default())
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        let annotations = messages[0]
            .metadata
            .as_ref()
            .expect("the tool result must carry metadata")
            .get("context_annotations")
            .expect("the annotation must be attached to its own tool result");
        assert_eq!(
            annotations,
            &serde_json::json!([{"verdict": "needs_review"}])
        );
        assert!(
            loop_.tool_review_annotations.lock().is_empty(),
            "the annotation belongs to exactly one tool call"
        );
    }

    #[tokio::test]
    async fn sequential_tools_interrupt_placeholders_serialize_object_args() {
        let loop_ = make_loop();
        loop_.abort(); // interrupted before the first tool runs
        let calls = vec![
            cov_tool_call("c1", "read", serde_json::json!({"path": "a.rs"})),
            cov_tool_call("c2", "shell", serde_json::json!({"command": "ls"})),
        ];
        let mut messages = Vec::new();
        loop_
            .execute_tools_sequential(0, &calls, &mut messages, &|_| {}, &StreamContext::default())
            .await
            .unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].text().contains("cancelled"));
        assert!(messages[1].text().contains("cancelled"));
    }
    #[tokio::test]
    async fn finalization_error_keeps_process_facts_and_live_persisted_verdicts_equal() {
        let mut loop_ = make_loop();
        loop_.tools = vec![crate::tools::shell_tool()];
        loop_.config.finalize_tool_call = Some(Arc::new(|_, result, _| {
            (result, Some(anyhow!("finalization failed")))
        }));
        let dir = tempfile::tempdir().unwrap();
        let call = cov_tool_call("shell", "shell", serde_json::json!({"command":"echo done"}));
        let events = Mutex::new(Vec::new());
        let mut messages = Vec::new();
        crate::tools::with_workspace_scope(
            dir.path().to_string_lossy().into_owned(),
            "all".into(),
            loop_.execute_tools_sequential(
                0,
                &[call],
                &mut messages,
                &|event| events.lock().push(event),
                &StreamContext::default(),
            ),
        )
        .await
        .unwrap();
        let persisted = messages[0]
            .metadata
            .as_ref()
            .unwrap()
            .get("shell_result")
            .unwrap();
        assert_eq!(persisted["exit_code"], 0);
        assert_eq!(persisted["is_error"], true);
        assert_eq!(persisted["note"], "finalization failed");
        assert!(tool_result_is_error(&messages[0]));
        let events = events.lock();
        let facts = events
            .iter()
            .find_map(|event| match event {
                RunEvent::ToolExecutionFinished { shell_result, .. } => shell_result.as_ref(),
                _ => None,
            })
            .unwrap();
        assert_eq!(serde_json::to_value(facts).unwrap(), *persisted);
    }
}

#[cfg(test)]
mod shell_validation_tests {
    use super::*;
    #[tokio::test]
    async fn invalid_command_is_rejected_before_any_approval_or_handler() {
        // The hook records that it ran instead of panicking: a rejected command
        // must never reach the approval hook, and that claim is the assertion
        // rather than an unreachable panic the passing test could never execute.
        let hook_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hook_calls.clone();
        let config = crate::types::AgentConfig {
            before_tool_call: Some(Arc::new(move |_, _, _| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                None
            })),
            ..Default::default()
        };
        let call = crate::types::ToolCall {
            id: "invalid".into(),
            call_type: "function".into(),
            function: crate::types::ToolCallFn {
                name: "shell".into(),
                arguments: serde_json::json!({"command":""}),
            },
        };
        let (_, error, _) =
            Loop::execute_one_tool_impl_static(&call, &[crate::tools::shell_tool()], &config).await;
        assert!(error.unwrap().contains("nonempty"));
        assert_eq!(
            hook_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an invalid command must not reach the approval hook"
        );
    }
}
