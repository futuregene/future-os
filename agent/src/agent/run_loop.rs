use crate::llm::schema::{FinishReason, ModelStreamEvent};
use crate::types::{AgentMessage, AgentToolCall, ContentBlock, ConvertToLLM, Message, ToolCall};
use anyhow::{anyhow, Result};
use std::time::Duration;
use tokio::time::sleep;
use tokio_stream::StreamExt;

use super::{Loop, RunEvent, C_GREEN, C_MAGENTA, C_RESET, DEFAULT_MAX_TURNS};

// Separate from HTTP request retries: five additional attempts per model step.
const MAX_STREAM_RETRIES: usize = 5;

/// How many times one model step is automatically re-sent after the provider
/// went silent mid-stream (no reasoning, text or tool-call progress for the
/// content-idle budget). One attempt, not the whole connection budget: each
/// idle wait is minutes long, and a provider that stalled twice in the same
/// step should surface the failure instead of holding the run hostage.
const MAX_IDLE_RETRIES: usize = 1;

/// How many times one run keeps writing after the model's output budget ran
/// out (`finish_reason=length`) before the truncation becomes the run's end.
///
/// A run hits this for two very different reasons, and both are worth
/// continuing rather than handing the user a "继续" button:
///
/// - the reply was cut mid-sentence or mid-tool-arguments (the ordinary case),
/// - the entire budget went to reasoning and not one visible character was
///   produced. Leaving that to a manual retry is what made an unattended goal
///   worker burn its whole retry budget re-thinking the same prompt (see
///   `docs/architecture/response-outcomes.zh-CN.md`).
///
/// Bounded because a model that cannot finish inside its budget will not
/// finish on the fifth identical attempt either, and every attempt is billed.
const MAX_OUTPUT_LIMIT_CONTINUATIONS: usize = 2;

/// How many times one run re-sends a step the provider cut with its repetition
/// guard (`finish_reason=repetition`), and only when that cut left neither text
/// nor a tool call. Nothing was produced, so the request can be repeated as it
/// is; anything visible would be the user's to judge, not ours to silently
/// regenerate. Bounded because a model that keeps looping must end as an
/// `incomplete` run the user sees, not as an endless in-run loop.
const MAX_REPETITION_RETRIES: usize = 2;

#[derive(Debug, Default)]
struct AccumulatedReasoningBlock {
    id: String,
    text: String,
    provider_metadata: crate::types::ProviderMetadata,
    /// Tracks whether this block was closed before the message journal is sealed.
    closed: bool,
}

#[derive(Debug, Default)]
struct AccumulatedTextBlock {
    id: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AssistantBlockOrder {
    Reasoning(String),
    Text(String),
    Tool(usize),
}

fn record_assistant_block(order: &mut Vec<AssistantBlockOrder>, block: AssistantBlockOrder) {
    if !order.contains(&block) {
        order.push(block);
    }
}

fn reasoning_block_mut<'a>(
    blocks: &'a mut Vec<AccumulatedReasoningBlock>,
    id: &str,
) -> &'a mut AccumulatedReasoningBlock {
    if let Some(index) = blocks.iter().position(|block| block.id == id) {
        return &mut blocks[index];
    }
    blocks.push(AccumulatedReasoningBlock {
        id: id.to_string(),
        ..Default::default()
    });
    blocks
        .last_mut()
        .expect("reasoning block was just inserted")
}

fn text_block_mut<'a>(
    blocks: &'a mut Vec<AccumulatedTextBlock>,
    id: &str,
) -> &'a mut AccumulatedTextBlock {
    if let Some(index) = blocks.iter().position(|block| block.id == id) {
        return &mut blocks[index];
    }
    blocks.push(AccumulatedTextBlock {
        id: id.to_string(),
        ..Default::default()
    });
    blocks.last_mut().expect("text block was just inserted")
}

fn assemble_assistant_parts(
    order: &[AssistantBlockOrder],
    reasoning_blocks: &[AccumulatedReasoningBlock],
    text_blocks: &[AccumulatedTextBlock],
    tool_calls: &[AgentToolCall],
) -> (Vec<ContentBlock>, Vec<Option<String>>) {
    let mut content = Vec::new();
    let mut keys = Vec::new();
    let mut emitted_reasoning = vec![false; reasoning_blocks.len()];
    let mut emitted_text = vec![false; text_blocks.len()];
    let mut emitted_tools = vec![false; tool_calls.len()];

    for block in order {
        match block {
            AssistantBlockOrder::Reasoning(id) => {
                if let Some((index, reasoning)) = reasoning_blocks
                    .iter()
                    .enumerate()
                    .find(|(_, reasoning)| reasoning.id == *id)
                {
                    emitted_reasoning[index] = true;
                    if !reasoning.text.is_empty() || !reasoning.provider_metadata.is_empty() {
                        keys.push(Some(format!("thinking:{}", reasoning.id)));
                        content.push(ContentBlock::reasoning(
                            &reasoning.text,
                            reasoning.provider_metadata.clone(),
                        ));
                    }
                }
            }
            AssistantBlockOrder::Text(id) => {
                if let Some((index, text)) = text_blocks
                    .iter()
                    .enumerate()
                    .find(|(_, text)| text.id == *id)
                {
                    emitted_text[index] = true;
                    if !text.text.is_empty() {
                        keys.push(Some(format!("text:{}", text.id)));
                        content.push(ContentBlock::text(&text.text));
                    }
                }
            }
            AssistantBlockOrder::Tool(index) => {
                if let Some(tool) = tool_calls.get(*index) {
                    emitted_tools[*index] = true;
                    keys.push(None);
                    content.push(ContentBlock::tool_call(
                        tool.id.clone(),
                        tool.name.clone(),
                        tool.args.clone(),
                        tool.provider_metadata.clone(),
                    ));
                }
            }
        }
    }

    // Compatibility events may omit starts or ids. Keep their content even
    // when there was not enough wire identity to place it precisely.
    for (index, reasoning) in reasoning_blocks.iter().enumerate() {
        if !emitted_reasoning[index]
            && (!reasoning.text.is_empty() || !reasoning.provider_metadata.is_empty())
        {
            keys.push(Some(format!("thinking:{}", reasoning.id)));
            content.push(ContentBlock::reasoning(
                &reasoning.text,
                reasoning.provider_metadata.clone(),
            ));
        }
    }
    for (index, text) in text_blocks.iter().enumerate() {
        if !emitted_text[index] && !text.text.is_empty() {
            keys.push(Some(format!("text:{}", text.id)));
            content.push(ContentBlock::text(&text.text));
        }
    }
    for (index, tool) in tool_calls.iter().enumerate() {
        if !emitted_tools[index] {
            keys.push(None);
            content.push(ContentBlock::tool_call(
                tool.id.clone(),
                tool.name.clone(),
                tool.args.clone(),
                tool.provider_metadata.clone(),
            ));
        }
    }
    (content, keys)
}
#[cfg(test)]
fn assemble_assistant_content(
    order: &[AssistantBlockOrder],
    reasoning: &[AccumulatedReasoningBlock],
    text: &[AccumulatedTextBlock],
    tools: &[AgentToolCall],
) -> Vec<ContentBlock> {
    assemble_assistant_parts(order, reasoning, text, tools).0
}

fn bind_stream_message(message: &mut AgentMessage, entry_id: &str, keys: Vec<Option<String>>) {
    let metadata = message.metadata.get_or_insert_with(serde_json::Map::new);
    metadata.insert(
        AgentMessage::JOURNAL_ENTRY_ID_KEY.into(),
        serde_json::json!(entry_id),
    );
    metadata.insert(
        AgentMessage::STREAM_BLOCKS_KEY.into(),
        serde_json::json!(keys
            .into_iter()
            .map(|key| key.map(|key| format!("{entry_id}:{key}")))
            .collect::<Vec<_>>()),
    );
}

fn clear_unfinished_provider_identity(tool: &mut AgentToolCall) {
    if let Some(metadata) = tool
        .provider_metadata
        .get_mut("openai")
        .and_then(serde_json::Value::as_object_mut)
    {
        metadata.remove("id");
        metadata.remove("item_id");
    }
}

fn push_finalized_tool_call(
    tool_calls: &mut Vec<AgentToolCall>,
    order: &mut Vec<AssistantBlockOrder>,
    tool_call: AgentToolCall,
) {
    let index = tool_calls.len();
    tool_calls.push(finalize_agent_tool_call(tool_call));
    record_assistant_block(order, AssistantBlockOrder::Tool(index));
}

impl Loop {
    pub async fn run_streaming_with_messages(
        &self,
        mut messages: Vec<AgentMessage>,
        ctx: &super::StreamContext,
        on_text: impl Fn(String) + Send + 'static,
        on_event: impl Fn(RunEvent) + Send + Sync + 'static,
        interrupt_rx: Option<tokio::sync::mpsc::Receiver<()>>,
    ) -> Result<(String, Vec<AgentMessage>)> {
        match crate::fusion::with_context(
            self.fusion_context.clone(),
            self.run_streaming_inner(&mut messages, ctx, on_text, on_event, interrupt_rx),
        )
        .await
        {
            Ok(text) => Ok((text, messages)),
            Err(error) => {
                if let Some(callback) = &ctx.on_failure_messages {
                    callback(messages);
                }
                Err(error)
            }
        }
    }

    async fn run_streaming_inner(
        &self,
        messages: &mut Vec<AgentMessage>,
        ctx: &super::StreamContext,
        on_text: impl Fn(String) + Send + 'static,
        on_event: impl Fn(RunEvent) + Send + Sync + 'static,
        mut interrupt_rx: Option<tokio::sync::mpsc::Receiver<()>>,
    ) -> Result<String> {
        // Every model-visible message is bound to a stable journal identity.
        // Loaded messages already carry it; fresh/ephemeral callers receive one
        // here so compaction provenance never depends on vector indices.
        for message in messages.iter_mut() {
            message.ensure_journal_entry_id();
        }
        let mut active_checkpoint = self.active_checkpoint.lock().clone();
        let mut context_manager = self.context_manager.clone();
        // Validate: a conversation must never reach the model ending on an
        // assistant turn. That shape means the previous run was cut off, and
        // since nothing continues an interrupted run by itself, the caller is
        // a bug upstream.
        if let Some(last) = messages.last() {
            if last.role == "assistant" {
                return Err(anyhow!(
                    "Internal error: conversation ended with an assistant message. \
                     This is a bug — please report it."
                ));
            }
        }

        let max_turns = if self.config.max_turns > 0 {
            self.config.max_turns as usize
        } else {
            DEFAULT_MAX_TURNS.max(0) as usize // 0 = unlimited
        };

        // Emit agent_start. Carry the run's wall-clock start so clients that
        // attach late (or replay a buffered event) can anchor their live elapsed
        // timer to the real run start instead of the event's arrival time.
        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or_default();
        on_event(RunEvent::AgentStart { started_at_ms });

        let mut tool_defs: Vec<_> = self.tools.iter().map(|t| t.def.clone()).collect();
        let mut retry_attempt = 0;
        let max_stream_retries = if self.config.max_retries > 0 {
            MAX_STREAM_RETRIES
        } else {
            0
        };
        let mut stream_retry_attempt = 0;
        let max_idle_retries = if self.config.max_retries > 0 {
            MAX_IDLE_RETRIES
        } else {
            0
        };
        let mut idle_retry_attempt = 0;
        // A repetition cut is a third budget, not a connection retry: the link
        // was fine, the provider stopped a looping model.
        let max_repetition_retries = if self.config.max_retries > 0 {
            MAX_REPETITION_RETRIES
        } else {
            0
        };
        let mut repetition_retry_attempt = 0;
        // A model step that ends `stop` with no answer and no tool call did not
        // answer. When the turn went into thinking and stopped right after it,
        // one retry with thinking switched off is the recovery that usually
        // returns the answer; the retry is request-only and never mutates the
        // session's thinking level.
        let mut empty_answer_retry_attempt = 0;
        let mut empty_answer_retry_pending = false;
        let mut empty_answer_thinking_off = false;
        let mut reconnecting = false;
        let mut retry_text = String::new();
        // Set when this run schedules a continuation after the model's output
        // budget ran out, and consumed by the next request. Separate from
        // `stream_retry_attempt` (a connection budget) so a flaky link and a
        // long answer cannot spend each other's allowance.
        let mut output_limit_continuation_pending = false;
        // Whether the cut that scheduled the continuation had already written
        // visible text. Decides which instruction the continuation carries.
        let mut output_limit_continuation_had_visible_output = false;
        let mut output_limit_continuation_reasoning_entry = None;
        let mut output_limit_continuations = 0;
        let mut fusion_report_prefix = None;
        let fusion_inner = matches!(
            self.fusion_context,
            Some(crate::fusion::ContextScope::Inner(_))
        );
        // Fusion delegates transport retry to Host. Its bounded output
        // continuation is still controlled by the Agent continuation setting.
        let max_output_limit_continuations =
            if self.output_continuation && (fusion_inner || self.config.max_retries > 0) {
                MAX_OUTPUT_LIMIT_CONTINUATIONS
            } else {
                0
            };
        let mut provider_limit_checkpoint_id: Option<String> = None;
        let closed_fusion = matches!(
            self.fusion_context,
            Some(crate::fusion::ContextScope::Parent { .. })
        ) && tool_defs.len() == 1
            && tool_defs[0].function.name == "fusion";
        let mut fusion_stage = closed_fusion.then_some(crate::fusion::ParentStage::Routing);
        let mut fusion_progress = fusion_stage.map(crate::fusion::ParentProgress::new);
        let mut fusion_delivery_progress = false;

        if self.verbose {
            tracing::info!(
                "[agent] starting run model={} msgs={} tools={}",
                ctx.model,
                messages.len(),
                tool_defs.len()
            );
        }

        let mut turn: usize = 0;
        loop {
            // Check max turn limit (0 = unlimited). The limit can only be
            // crossed right after a SUCCESSFUL turn: a failed LLM call either
            // returns its error immediately (retries exhausted) or `continue`s
            // without incrementing `turn`, so no failure state can be pending
            // here (that dead `last_error` arm was removed).
            if max_turns > 0 && turn >= max_turns {
                return Err(anyhow!(
                    "Reached the turn limit ({}). The agent tried too many tool-call \
                     rounds without completing. You can increase the limit in settings \
                     (max_turns) or try a simpler prompt.",
                    max_turns
                ));
            }
            // Cancellation always terminates this run. A later user submission
            // is a distinct scheduler-owned run and can never be injected here.
            if self.is_interrupted() {
                return Ok(String::new());
            }

            // Re-evaluate live mode/context immediately before every model
            // request. Opening or closing Persistent Mode during a run affects
            // the next step without replaying earlier steps or the whole run.
            let dynamic_prompt = ctx
                .dynamic_system_prompt
                .as_ref()
                .map(|resolve| resolve())
                .unwrap_or_default();
            let request_system_prompt = if dynamic_prompt.is_empty() {
                ctx.system_prompt.clone()
            } else {
                format!("{}{}", ctx.system_prompt, dynamic_prompt)
            };
            let hidden_tools = ctx
                .tool_filter
                .as_ref()
                .map(|hidden| hidden())
                .unwrap_or_default();
            tool_defs = self
                .tools
                .iter()
                .filter(|tool| !hidden_tools.contains(&tool.def.function.name))
                .map(|tool| tool.def.clone())
                .collect();
            // Emit turn_start

            // Model limits are provider authority, not run/session state. A
            // catalog edit can change context limits while a multi-turn agent
            // run is active, so refresh the compaction budget from the same
            // shared Registry before every actual LLM turn. The dynamic LLM
            // client independently resolves protocol, route, headers,
            // modalities and max-output tokens for the request itself.
            let model_ref = if self.model_ref.is_empty() {
                ctx.model.as_str()
            } else {
                self.model_ref.as_str()
            };
            let mut output_reserve = 0;
            if let (Some(registry), Some(manager)) =
                (&self.model_registry, context_manager.as_mut())
            {
                if let Some((_identity, model, _api_key)) =
                    registry.read().resolve_request_target(model_ref)
                {
                    output_reserve = crate::models::effective_max_tokens(&model);
                    manager.context_window = model.context_window.max(1);
                    let (reserve_tokens, keep_recent_tokens) =
                        crate::compaction::context_token_budgets(manager.context_window);
                    manager.reserve_tokens = reserve_tokens;
                    manager.keep_recent_tokens = keep_recent_tokens;
                    manager.model = model.id;
                }
            }

            // A provider rejection is session-local evidence. Apply its ceiling
            // after refreshing the catalog, which may still over-report the
            // model's real window. This never writes back to the registry.
            if let Some(manager) = context_manager.as_mut() {
                self.apply_session_context_ceiling(manager);
            }

            // Ephemeral/direct Loop users may have no persistence callback.
            // New assistant/tool messages still need stable in-memory IDs for
            // checkpoint ranges across subsequent turns.
            for message in messages.iter_mut() {
                if message.journal_entry_id().is_none() {
                    message.ensure_journal_entry_id();
                }
            }
            // Build a model-only projection from the immutable journal view.
            // A committed checkpoint changes this request's prompt but never
            // replaces `messages`, which remains the complete transcript.
            let context_window = context_manager
                .as_ref()
                .map(|manager| manager.context_window.max(1) as u64)
                .unwrap_or(1_000_000);
            let reported_input = self
                .last_prompt_tokens
                .load(std::sync::atomic::Ordering::Relaxed)
                .try_into()
                .ok()
                .filter(|tokens: &u64| *tokens > 0);
            let mut projected = crate::compaction::project_prompt_context(
                messages,
                active_checkpoint.as_ref(),
                reported_input,
                context_window,
            );
            // Carry the provider/local pair from the last completed request into
            // this projection so the threshold compares a calibrated size rather
            // than the heuristic's inflated one.
            projected.usage.prompt_anchor = *self.prompt_anchor.lock();
            // The turn's system prompt is the session's own, unchanged. It used to grow a
            // post-checkpoint recall guidance, which the budget had to reserve in advance so
            // committing a checkpoint could not push the next request past admission; with
            // the guidance gone there is nothing to reserve and nothing to keep in step.
            let budget_system = request_system_prompt.as_str();
            crate::compaction::set_request_budget(
                &mut projected,
                budget_system,
                &tool_defs,
                output_reserve,
            );
            if let Some(preflight) = ctx.before_model_request.as_ref() {
                let input_tokens = projected
                    .usage
                    .estimated_input_tokens
                    .max(projected.usage.input_tokens.unwrap_or(0));
                let reserve_micros = self
                    .model_registry
                    .as_ref()
                    .and_then(|registry| registry.read().resolve(model_ref))
                    .map(|model| {
                        model
                            .cost
                            .estimate(input_tokens as i64, output_reserve as i64, 0, 0)
                            .max(0.0)
                            * 1_000_000.0
                    })
                    .unwrap_or(0.0)
                    .ceil() as u64;
                preflight(reserve_micros)?;
            }
            let automatic_phase = if turn == 0 {
                crate::compaction::CompactionPhase::PreTurn
            } else {
                crate::compaction::CompactionPhase::MidTurn
            };
            // Model selection is a control-plane change only: it must never
            // compact history when the user clicks the selector. A real session
            // enables this preflight guard on its run snapshot, so the first LLM
            // request checks the selected model's actual context window here.
            // `ModelContextDownshift` is threshold-gated but bypasses the user's
            // automatic mid-run compaction preference; no checkpoint is written
            // unless the request truly needs one to fit.
            let automatic_trigger = if turn == 0 && self.preflight_context_check {
                crate::compaction::CompactionTrigger::ModelContextDownshift
            } else {
                crate::compaction::CompactionTrigger::Automatic
            };
            let automatic_operation_id = crate::utils::generate_entry_id();
            let emit_automatic_started = || {
                on_event(RunEvent::CompactionStarted {
                    operation_id: automatic_operation_id.clone(),
                    trigger: automatic_trigger,
                    phase: automatic_phase,
                });
            };
            // The summary request carries the session's own system prompt, so its prefix
            // matches the turn that was just sent and the provider serves it from cache.
            let compaction_system_prompt = request_system_prompt.as_str();
            // The summary request is billed to the session, but it is not the user's
            // turn: `last_prompt_tokens` and the prompt anchor must keep describing
            // the conversation the agent actually sent.
            let compaction_summary_usage: std::sync::Arc<
                parking_lot::Mutex<Option<crate::types::Usage>>,
            > = std::sync::Arc::new(parking_lot::Mutex::new(None));
            let record_summary_usage = {
                let usage = compaction_summary_usage.clone();
                let input = self.cumulative_input_tokens.clone();
                let output = self.cumulative_output_tokens.clone();
                let cache_read = self.cumulative_cache_read_tokens.clone();
                let cache_write = self.cumulative_cache_write_tokens.clone();
                move |reported: &crate::types::Usage| {
                    // Called once per attempt with that attempt's final usage (a
                    // billed request each), never per progressive chunk — the
                    // same one-request-one-record rule the main loop follows.
                    add_request_usage(&input, &output, &cache_read, &cache_write, reported);
                    // Keep only the final chunk: providers send progressive cost.
                    *usage.lock() = Some(reported.clone());
                }
            };
            let mut compaction_ticket = None;
            let prepared = if let Some(manager) = &context_manager {
                if provider_limit_checkpoint_id.is_some() {
                    // The retry below must use exactly the checkpoint produced
                    // for this failed model step. A second automatic checkpoint
                    // here could hide a non-context provider failure in a loop.
                    Ok(crate::compaction::ContextPreparation::Unchanged {
                        prompt: projected.clone(),
                    })
                } else {
                    crate::compaction::prepare_with_journal_and_summary(
                        manager,
                        projected.clone(),
                        messages,
                        automatic_trigger,
                        automatic_phase,
                        None,
                        self.interrupt_flag.as_ref(),
                        Some(&emit_automatic_started),
                        ctx.compaction_journal.as_ref(),
                        &automatic_operation_id,
                        Some(self.provider.as_ref()),
                        Some(compaction_system_prompt),
                        &tool_defs,
                        Some(&record_summary_usage),
                        None,
                    )
                    .await
                    .map(|(prompt, ticket)| {
                        compaction_ticket = ticket;
                        prompt
                    })
                }
            } else {
                Ok(crate::compaction::ContextPreparation::Unchanged {
                    prompt: projected.clone(),
                })
            };
            let prompt = match prepared {
                Ok(crate::compaction::ContextPreparation::Unchanged { prompt }) => {
                    if let Some(ticket) = &compaction_ticket {
                        ticket.finish(None, serde_json::json!({"alreadyCompacted":active_checkpoint.is_some(),"tokensBefore":prompt.usage.estimated_input_tokens,"tokensAfter":prompt.usage.estimated_input_tokens,"summary":"","messagesRemoved":0}))?;
                    }
                    prompt
                }
                Ok(crate::compaction::ContextPreparation::Compacted { prompt, checkpoint }) => {
                    let commit_result = if let Some(ticket) = &compaction_ticket {
                        ticket.finish(Some(&checkpoint),serde_json::json!({"checkpointId":checkpoint.checkpoint_id,"tokensBefore":checkpoint.tokens_before,"tokensAfter":checkpoint.tokens_after,"algorithmVersion":checkpoint.algorithm_version,"summaryOutcome":checkpoint.summary_outcome}))
                    } else if let Some(commit) = &ctx.on_checkpoint {
                        commit(&checkpoint)
                    } else {
                        Ok(())
                    };
                    if let Err(error) = commit_result {
                        if let Some(ticket) = &compaction_ticket {
                            ticket.fail(&error.to_string());
                        }
                        {
                            on_event(RunEvent::CompactionFailed {
                                operation_id: automatic_operation_id.clone(),
                                trigger: automatic_trigger,
                                phase: automatic_phase,
                                error: error.to_string(),
                            });
                            return Err(error);
                        }
                    }
                    self.last_prompt_tokens
                        .store(0, std::sync::atomic::Ordering::Relaxed);
                    *self.prompt_anchor.lock() = None;
                    active_checkpoint = Some((*checkpoint).clone());
                    *self.active_checkpoint.lock() = Some((*checkpoint).clone());
                    if compaction_ticket
                        .as_ref()
                        .is_none_or(|t| t.cached_result().is_none())
                    {
                        on_event(RunEvent::CompactionCommitted {
                            operation_id: automatic_operation_id.clone(),
                            checkpoint: *checkpoint,
                        });
                    }
                    prompt
                }
                Err(error) => {
                    on_event(RunEvent::CompactionFailed {
                        operation_id: automatic_operation_id.clone(),
                        trigger: automatic_trigger,
                        phase: automatic_phase,
                        error: error.to_string(),
                    });
                    if matches!(
                        error,
                        crate::compaction::ContextError::InvalidSummary
                            | crate::compaction::ContextError::SummaryFailed(_)
                    ) {
                        // Automatic semantic summarization is opportunistic.
                        // Keep the current projection and let the model request
                        // run; a real provider context-limit response below has
                        // its own emergency recovery path.
                        projected
                    } else {
                        return Err(anyhow!(error));
                    }
                }
            };
            if let Some(manager) = &context_manager {
                let local_total = prompt
                    .usage
                    .estimated_input_tokens
                    .max(prompt.usage.input_tokens.unwrap_or(0));
                if !manager.admits(&prompt.usage, local_total) {
                    let message = if active_checkpoint.is_some() {
                        crate::compaction::post_compaction_admission_message(
                            local_total,
                            manager.input_limit(&prompt),
                        )
                    } else {
                        "context input exceeds model capacity after reserving system/tools and output; reduce input or compact history".to_string()
                    };
                    return Err(anyhow!(message));
                }
            }
            // The request about to be sent, for the provider's usage to pair with
            // when its `prompt_tokens` arrives. Set here (after compaction and
            // before the request is built) so every path that reaches the
            // provider — including a provider-limit retry — records its own
            // estimate rather than the one from a previous attempt.
            self.current_request_estimate.store(
                i64::try_from(prompt.usage.estimated_input_tokens).unwrap_or(i64::MAX),
                std::sync::atomic::Ordering::Relaxed,
            );
            let mut work_messages: Vec<AgentMessage> = prompt
                .messages
                .into_iter()
                .map(|projected| projected.message)
                .collect();

            // Computer Use observation: right after an assistant batch that
            // called a Computer Use tool, attach the latest screenshot(s) as an
            // ephemeral multimodal user message. This is request-only (never
            // persisted to messages/JSONL) and replaces any older observation,
            // so screen images stay out of storage and context growth is
            // bounded to one observation per request rather than one per step.
            let last_assistant_called_computer = work_messages
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
                .is_some_and(|message| {
                    message.content.iter().any(|block| {
                        matches!(block, ContentBlock::ToolCall { name, .. } if crate::computer_use::is_tool_name(name))
                    })
                });
            if last_assistant_called_computer {
                if let Some(observation) = ctx.cua_observation.latest() {
                    if !observation.image_data_urls.is_empty() {
                        let mut content = vec![ContentBlock::text(observation.caption)];
                        content.extend(
                            observation
                                .image_data_urls
                                .into_iter()
                                .map(ContentBlock::image),
                        );
                        let mut message = AgentMessage {
                            role: "user".into(),
                            content,
                            metadata: Some(serde_json::Map::from_iter([(
                                "cuaObservation".into(),
                                serde_json::json!(observation.seq),
                            )])),
                            ..Default::default()
                        };
                        message.ensure_journal_entry_id();
                        work_messages.push(message);
                    }
                }
            }

            // `view_image` results: attach the freshly viewed images as an
            // ephemeral multimodal user message right after the tool results.
            // Request-only (never persisted); the tool result carries the path
            // so the model can call view_image again for a later re-look.
            let last_assistant_view_calls: Vec<String> = work_messages
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
                .map(|message| {
                    message
                        .tool_calls()
                        .into_iter()
                        .filter(|call| crate::tools::view_image::is_tool_name(&call.name))
                        .map(|call| call.id)
                        .collect()
                })
                .unwrap_or_default();
            if !last_assistant_view_calls.is_empty() {
                let images = ctx.view_image.matching(&last_assistant_view_calls);
                if !images.is_empty() {
                    let mut content = Vec::new();
                    for image in images {
                        content.push(ContentBlock::text(format!("Image: {}", image.caption)));
                        content.push(ContentBlock::image(image.data_url));
                    }
                    let mut message = AgentMessage {
                        role: "user".into(),
                        content,
                        metadata: Some(serde_json::Map::from_iter([(
                            "viewImage".into(),
                            serde_json::json!(true),
                        )])),
                        ..Default::default()
                    };
                    message.ensure_journal_entry_id();
                    work_messages.push(message);
                }
            }

            // Keep the first action salient after a long self-contained task.
            // Only the run-scoped Fusion tool enables this; ordinary runs and
            // inner participants are unchanged. Never persist it as user text.
            if turn == 0 && tool_defs.iter().any(|tool| tool.function.name == "fusion") {
                if let Some(message) = work_messages
                    .last_mut()
                    .filter(|message| message.role == "user")
                {
                    let reminder = if tool_defs.len() == 1 {
                        future_fusion::CLOSED_TASK_FIRST_ACTION_REMINDER
                    } else {
                        future_fusion::FIRST_ACTION_REMINDER
                    };
                    // Keep adjacent text in one part, matching the supplied
                    // task's wire representation across compatible providers.
                    if let Some(ContentBlock::Text { text }) = message.content.last_mut() {
                        text.push_str("\n\n");
                        text.push_str(reminder);
                    } else {
                        message.content.push(ContentBlock::text(reminder));
                    }
                }
            }

            // Make continuation explicit rather than relying on assistant
            // prefill support. This is request-only recovery context, not a
            // fabricated user submission in the durable conversation or UI.
            if stream_retry_attempt > 0
                && work_messages
                    .last()
                    .is_some_and(|message| message.role == "assistant")
            {
                let mut recovery = AgentMessage {
                    role: "user".into(),
                    content: vec![ContentBlock::text(
                        "[Automatic recovery after a connection interruption. Continue the original task from the preserved partial response. Do not repeat text already delivered or rerun completed tool calls.]",
                    )],
                    ..Default::default()
                };
                recovery.ensure_journal_entry_id();
                work_messages.push(recovery);
            }

            // Same shape for a reply that ran into the model's output budget
            // and is being continued inside this run. The preserved partial
            // response is already in the history above, so this only tells the
            // model to pick it up mid-thought instead of starting over — the
            // failure mode that made an unattended worker re-solve the same
            // task from scratch on every retry.
            if empty_answer_retry_pending {
                // The previous attempt thought and then stopped without a word
                // of answer. The thought itself is not replayed (a
                // reasoning-only assistant turn is rejected upstream), so the
                // retry has to be told what happened and asked for the answer.
                let mut retry = AgentMessage {
                    role: "user".into(),
                    content: vec![ContentBlock::text(
                        "[Your previous attempt ended without an answer: you finished thinking and stopped. Answer the last user message now, directly and completely. Do not restate the analysis, the plan or the problem.]",
                    )],
                    ..Default::default()
                };
                retry.ensure_journal_entry_id();
                work_messages.push(retry);
            }
            if output_limit_continuation_pending {
                // A cut mid-reply leaves a prefix the model can extend. If
                // there was only reasoning, ask for the answer itself. Fusion
                // can supply the previous segment as working notes.
                let instruction = if output_limit_continuation_had_visible_output {
                    "[Your previous response was cut off by the model's output limit. Continue exactly where it stopped: keep writing the same answer or the same tool call from the point it broke off. Do not restart the answer, do not repeat text already delivered, and do not redo tool calls that already ran.]"
                } else {
                    "[Your previous attempt ran out of the model's output limit before producing any answer, because it spent the whole budget reasoning. Stop deliberating and produce the answer now, directly and completely. Do not restate the problem or repeat earlier analysis.]"
                };
                let mut continuation = AgentMessage {
                    role: "user".into(),
                    content: vec![ContentBlock::text(instruction)],
                    ..Default::default()
                };
                if let Some(entry_id) = &output_limit_continuation_reasoning_entry {
                    continuation.metadata = Some(serde_json::Map::from_iter([(
                        crate::fusion::REASONING_CONTINUATION_ENTRY.into(),
                        serde_json::json!(entry_id),
                    )]));
                }
                continuation.ensure_journal_entry_id();
                work_messages.push(continuation);
            }

            // Emit message_start

            // Convert to LLM format
            if self.verbose {
                let llm_messages: Vec<Message> = ConvertToLLM(&work_messages);
                tracing::debug!("[agent] turn={} calling LLM model={} msgs={} tools={} sys_prompt_len={} msg_chars={}",
                    turn,
                    ctx.model,
                    llm_messages.len(),
                    tool_defs.len(),
                    request_system_prompt.len(),
                    llm_messages.iter().map(|m| {
                        m.content.as_ref().map(|c| c.to_string().len()).unwrap_or(0)
                    }).sum::<usize>()
                );
            }

            let request_system_prompt = request_system_prompt.as_str();

            // Stream chat — interruptible so a stop during connect / TLS /
            // time-to-first-byte takes effect immediately instead of blocking
            // on the request to return (especially noticeable on Windows where
            // flaky connections make this phase slow).
            let stage_deadline = fusion_progress
                .as_ref()
                .map(crate::fusion::ParentProgress::deadline);
            if let Some(stage) = fusion_stage {
                tracing::info!(
                    ?stage,
                    output_limit = stage.controls().max_output_tokens,
                    thinking = "configured",
                    timeout_secs = stage.timeout_secs(),
                    "Fusion closed-task request policy v3"
                );
            }
            // Consume the empty-answer retry flags for exactly this request:
            // the next step keeps the configured thinking level again.
            let thinking_off_retry = empty_answer_thinking_off;
            empty_answer_thinking_off = false;
            empty_answer_retry_pending = false;
            let stage_request = async {
                let request = crate::llm::schema::ModelRequest {
                    model: ctx.model.clone(),
                    messages: work_messages,
                    tools: if closed_fusion
                        && fusion_stage != Some(crate::fusion::ParentStage::Routing)
                    {
                        vec![]
                    } else {
                        tool_defs.clone()
                    },
                    system_prompt: request_system_prompt.to_string(),
                };
                let stream = async {
                    if thinking_off_retry {
                        // An empty answer that came after a thought is retried
                        // once with thinking off: the same request would very
                        // likely spend the retry thinking again. The scoped
                        // target keeps the session's configured level intact.
                        self.provider
                            .stream_model_with_controls(
                                request,
                                crate::llm::schema::RequestControls {
                                    thinking_level: Some("off".into()),
                                    ..Default::default()
                                },
                            )
                            .await
                    } else if let Some(stage) = fusion_stage {
                        self.provider
                            .stream_model_with_controls(request, stage.controls())
                            .await
                    } else {
                        self.provider.stream_model(request).await
                    }
                };
                if let Some(deadline) = stage_deadline {
                    tokio::time::timeout_at(deadline, stream).await
                        .map_err(|_| anyhow!("[FUSION_STAGE_TIMEOUT] {:?}: stage budget expired before response headers", fusion_stage))?
                } else {
                    stream.await
                }
            };
            // Scope only the actual inference: summaries and standalone requests
            // must never take over a conversation's pending Codex tool calls.
            let stage_request =
                crate::llm::codex::SESSION.scope(self.session_id.clone(), stage_request);
            let stream_result = match self
                .await_or_interrupt(stage_request, interrupt_rx.as_mut())
                .await
            {
                Some(r) => r,
                None => {
                    return Ok(String::new());
                }
            };

            let mut rx = match stream_result {
                Ok(rx) => rx,
                Err(last_error) => {
                    if last_error.to_string().contains("[FUSION_STAGE_TIMEOUT]") {
                        return Err(last_error);
                    }
                    if self.config.max_retries > 0
                        && retry_attempt < self.config.max_retries as usize
                    {
                        // If this looks like a context-length or body-size
                        // error, compact before retrying. Auto-compaction
                        // only runs BEFORE a turn (based on last turn's token
                        // count), so it can't help on the first call.
                        let err_msg = format!("{last_error}");
                        if is_retryable_size_error(&err_msg) {
                            self.remember_provider_context_rejection(&err_msg);
                            if let Some(checkpoint_id) = provider_limit_checkpoint_id.as_deref() {
                                return Err(anyhow!(
                                    "context was compacted but the provider still rejected it after checkpoint {checkpoint_id}; refusing repeated compaction for the same model step"
                                ));
                            }
                            // Resolve the model's actual context window so we don't
                            // over-compact large-context models (1M+).
                            // Use the cached registry from the loop to avoid
                            // re-deserialising the model catalog; loops not
                            // derived from the app template (model_registry =
                            // None, e.g. tests) fall back to a fresh Registry
                            // so behaviour matches the pre-cache code.
                            // A rejected first prompt is still pre-turn: no
                            // model response or tool result exists yet, so do
                            // not replace that user input with a lossy
                            // checkpoint. Once a completed model/tool round
                            // exists, recovery may summarize the active turn.
                            let provider_limit_phase = if turn == 0 {
                                crate::compaction::CompactionPhase::PreTurn
                            } else {
                                crate::compaction::CompactionPhase::MidTurn
                            };
                            let provider_limit_operation_id = crate::utils::generate_entry_id();
                            let Some(manager) = &context_manager else {
                                let error = anyhow!(
                                    "context compaction is unavailable for provider-limit recovery"
                                );
                                on_event(RunEvent::CompactionStarted {
                                    operation_id: provider_limit_operation_id.clone(),
                                    trigger:
                                        crate::compaction::CompactionTrigger::ProviderContextLimit,
                                    phase: provider_limit_phase,
                                });
                                on_event(RunEvent::CompactionFailed {
                                    operation_id: provider_limit_operation_id,
                                    trigger:
                                        crate::compaction::CompactionTrigger::ProviderContextLimit,
                                    phase: provider_limit_phase,
                                    error: error.to_string(),
                                });
                                return Err(error);
                            };
                            let mut projected = crate::compaction::project_prompt_context(
                                messages,
                                active_checkpoint.as_ref(),
                                None,
                                manager.context_window.max(1) as u64,
                            );
                            crate::compaction::set_request_budget(
                                &mut projected,
                                budget_system,
                                &tool_defs,
                                output_reserve,
                            );
                            let emit_provider_limit_started = || {
                                on_event(RunEvent::CompactionStarted {
                                    operation_id: provider_limit_operation_id.clone(),
                                    trigger:
                                        crate::compaction::CompactionTrigger::ProviderContextLimit,
                                    phase: provider_limit_phase,
                                });
                            };
                            let mut recovery_ticket = None;
                            match crate::compaction::prepare_with_journal_and_summary(
                                manager,
                                projected,
                                messages,
                                crate::compaction::CompactionTrigger::ProviderContextLimit,
                                provider_limit_phase,
                                None,
                                self.interrupt_flag.as_ref(),
                                Some(&emit_provider_limit_started),
                                ctx.compaction_journal.as_ref(),
                                &provider_limit_operation_id,
                                Some(self.provider.as_ref()),
                                Some(compaction_system_prompt),
                                &tool_defs,
                                Some(&record_summary_usage),
                                None,
                            )
                            .await
                            .map(|(prompt, ticket)| {
                                recovery_ticket = ticket;
                                prompt
                            }) {
                                Ok(crate::compaction::ContextPreparation::Compacted {
                                    checkpoint,
                                    ..
                                }) => {
                                    let committed = if let Some(ticket) = &recovery_ticket {
                                        ticket.finish(Some(&checkpoint), serde_json::json!({"checkpointId":checkpoint.checkpoint_id,"tokensBefore":checkpoint.tokens_before,"tokensAfter":checkpoint.tokens_after,"algorithmVersion":checkpoint.algorithm_version,"summaryOutcome":checkpoint.summary_outcome}))
                                    } else if let Some(commit) = &ctx.on_checkpoint {
                                        commit(&checkpoint)
                                    } else {
                                        Ok(())
                                    };
                                    if let Err(error) = committed {
                                        if let Some(ticket) = &recovery_ticket {
                                            ticket.fail(&error.to_string());
                                        }
                                        {
                                            on_event(RunEvent::CompactionFailed {
                                                operation_id: provider_limit_operation_id.clone(),
                                                trigger: crate::compaction::CompactionTrigger::ProviderContextLimit,
                                                phase: provider_limit_phase,
                                                error: error.to_string(),
                                            });
                                            return Err(error);
                                        }
                                    }
                                    self.last_prompt_tokens
                                        .store(0, std::sync::atomic::Ordering::Relaxed);
                                    *self.prompt_anchor.lock() = None;
                                    active_checkpoint = Some((*checkpoint).clone());
                                    provider_limit_checkpoint_id =
                                        Some(checkpoint.checkpoint_id.clone());
                                    *self.active_checkpoint.lock() = Some((*checkpoint).clone());
                                    if recovery_ticket
                                        .as_ref()
                                        .is_none_or(|t| t.cached_result().is_none())
                                    {
                                        on_event(RunEvent::CompactionCommitted {
                                            operation_id: provider_limit_operation_id.clone(),
                                            checkpoint: *checkpoint,
                                        });
                                    }
                                }
                                Ok(crate::compaction::ContextPreparation::Unchanged { .. }) => {
                                    if let Some(ticket) = &recovery_ticket {
                                        ticket.fail("no progress after provider limit");
                                    }
                                    let error = anyhow!(
                                        "context compaction made no progress after provider limit"
                                    );
                                    on_event(RunEvent::CompactionFailed {
                                        operation_id: provider_limit_operation_id.clone(),
                                        trigger: crate::compaction::CompactionTrigger::ProviderContextLimit,
                                        phase: provider_limit_phase,
                                        error: error.to_string(),
                                    });
                                    return Err(error);
                                }
                                Err(error) => {
                                    on_event(RunEvent::CompactionFailed {
                                        operation_id: provider_limit_operation_id.clone(),
                                        trigger: crate::compaction::CompactionTrigger::ProviderContextLimit,
                                        phase: provider_limit_phase,
                                        error: error.to_string(),
                                    });
                                    return Err(anyhow!(error));
                                }
                            }
                        }
                        // Don't burn a retry (and its backoff) if the user
                        // already asked to stop.
                        if self.is_interrupted() {
                            return Ok(String::new());
                        }
                        retry_attempt += 1;
                        let delay_ms = 2000 * (1 << (retry_attempt - 1));
                        // Interruptible backoff: wake up immediately when the
                        // user hits stop instead of sleeping out the full delay
                        // (2s + 4s + 8s = up to 14s of unresponsiveness).
                        if self
                            .sleep_or_interrupt(
                                Duration::from_millis(delay_ms as u64),
                                interrupt_rx.as_mut(),
                            )
                            .await
                        {
                            return Ok(String::new());
                        }
                        continue;
                    }
                    tracing::error!("LLM call failed: {:#}", last_error);
                    return Err(last_error);
                }
            };

            // Reset retry on successful stream
            provider_limit_checkpoint_id = None;
            if retry_attempt > 0 {
                retry_attempt = 0;
            }

            let stream_entry_id = crate::utils::generate_entry_id();
            if ctx.segmented_storage {
                on_event(RunEvent::MessageStart {
                    entry_id: stream_entry_id.clone(),
                });
            }
            // Process stream events
            let mut assistant_text = retry_text.clone();
            let mut reasoning_blocks: Vec<AccumulatedReasoningBlock> = Vec::new();
            let mut text_blocks: Vec<AccumulatedTextBlock> = Vec::new();
            let mut assistant_block_order: Vec<AssistantBlockOrder> = Vec::new();
            let mut agent_tool_calls: Vec<AgentToolCall> = vec![];
            let mut total_usage: Option<crate::types::Usage> = None;
            let mut current_tool_calls: Vec<Option<AgentToolCall>> = vec![];
            let mut output_started = false;
            let mut was_outputting = false;
            let mut stream_error = None;
            let mut interrupted_during_stream = false;
            let mut model_stream_failed = false;
            // Set when the LLM layer reports a failure or the stream reaches
            // EOF without a terminal event. Silence alone is not truncation.
            // The accumulated text is a prefix, not a finished answer.
            let mut stream_truncated = false;
            let mut saw_terminal_event = false;
            // How the truncation was first detected, for the run-terminal
            // context. Set at the same moment `stream_truncated` flips.
            let mut truncation_detected_by: Option<&'static str> = None;

            loop {
                // Delivery/recovery only time out without substantive content;
                // status/usage events do not keep a silent provider alive. Reuse the interrupt helper so flag-only cancellation also wakes
                // this wait, even without an interrupt channel.
                let next = async {
                    if let Some(deadline) = fusion_progress
                        .as_ref()
                        .map(crate::fusion::ParentProgress::deadline)
                    {
                        tokio::time::timeout_at(deadline, rx.next())
                            .await
                            .map_err(|_| ())
                    } else {
                        Ok(rx.next().await)
                    }
                };
                let model_event = match self.await_or_interrupt(next, interrupt_rx.as_mut()).await {
                    Some(Ok(Some(event))) => event,
                    Some(Err(())) if saw_terminal_event => {
                        // Optional usage after a terminal finish must not turn
                        // an already completed answer into a failed/replayed run.
                        break;
                    }
                    Some(Err(())) => {
                        let message = format!(
                            "[FUSION_STAGE_TIMEOUT] {:?}: {}",
                            fusion_stage,
                            fusion_stage
                                .map(|stage| stage.timeout_description())
                                .unwrap_or("stage deadline expired")
                        );
                        on_event(RunEvent::Model(ModelStreamEvent::Error {
                            message: message.clone(),
                        }));
                        stream_error = Some(anyhow!(message));
                        model_stream_failed = true;
                        stream_truncated = true;
                        truncation_detected_by = Some("fusion_stage_timeout");
                        break;
                    }
                    None => {
                        interrupted_during_stream = true;
                        stream_error = Some(anyhow!("interrupted"));
                        break;
                    }
                    Some(Ok(None)) => {
                        if !saw_terminal_event {
                            stream_truncated = true;
                            truncation_detected_by.get_or_insert("eof_no_terminal");
                        }
                        break;
                    }
                };
                if let Some(progress) = fusion_progress.as_mut() {
                    progress.observe(&model_event);
                }
                if fusion_stage.is_some_and(|stage| stage != crate::fusion::ParentStage::Routing)
                    && matches!(&model_event,
                        ModelStreamEvent::TextDelta { text, .. } if !text.is_empty())
                {
                    // Real delivery may legitimately be long. Once visible
                    // output begins, normal content-idle/cancellation guards
                    // own liveness instead of a fixed wall-clock cut.
                    fusion_delivery_progress = true;
                }
                // Provider indices must never directly control unbounded vector
                // allocation (including usize::MAX + 1 overflow).
                if matches!(&model_event,
                    ModelStreamEvent::ToolInputStart { index, .. }
                    | ModelStreamEvent::ToolInputDelta { index, .. }
                    | ModelStreamEvent::ToolInputEnd { index, .. } if *index >= 256)
                {
                    let message =
                        "provider tool index exceeds the 256-call response limit".to_string();
                    on_event(RunEvent::Model(ModelStreamEvent::Error {
                        message: message.clone(),
                    }));
                    stream_error = Some(anyhow::anyhow!(message));
                    model_stream_failed = true;
                    stream_truncated = true;
                    truncation_detected_by = Some("invalid_tool_index");
                    break;
                }
                // HTTP headers alone do not mean recovery. Wait for real model
                // progress; EOF cleanup/usage events must not clear the hint.
                if reconnecting
                    && matches!(
                        &model_event,
                        ModelStreamEvent::TextStart { .. }
                            | ModelStreamEvent::TextDelta { .. }
                            | ModelStreamEvent::ReasoningStart { .. }
                            | ModelStreamEvent::ReasoningDelta { .. }
                            | ModelStreamEvent::ToolInputStart { .. }
                            | ModelStreamEvent::ToolInputDelta { .. }
                            | ModelStreamEvent::Finish { .. }
                    )
                {
                    reconnecting = false;
                    on_event(RunEvent::StreamResumed);
                }
                let mut model_event = model_event;
                if ctx.segmented_storage {
                    match &mut model_event {
                        ModelStreamEvent::ToolInputStart { id, .. } if id.is_empty() => {
                            *id = crate::utils::generate_entry_id();
                        }
                        ModelStreamEvent::ToolInputDelta { index, id, .. }
                        | ModelStreamEvent::ToolInputEnd { index, id, .. }
                            if id.is_empty() =>
                        {
                            *id = current_tool_calls
                                .get(*index)
                                .and_then(Option::as_ref)
                                .map(|tool| tool.id.clone())
                                .filter(|id| !id.is_empty())
                                .unwrap_or_else(crate::utils::generate_entry_id);
                        }
                        _ => {}
                    }
                    if let ModelStreamEvent::ToolInputEnd { arguments, .. } = &mut model_event {
                        repair_partial_tool_args(arguments);
                    }
                }
                // Clients treat `error` as terminal. Do not stop their stream
                // for a disconnect that will be recovered below.
                let retryable_disconnect = matches!(
                    &model_event,
                    ModelStreamEvent::Error { message }
                        if message.starts_with(crate::llm::UPSTREAM_DISCONNECTED)
                );
                if !retryable_disconnect || stream_retry_attempt >= max_stream_retries {
                    on_event(RunEvent::Model(model_event.clone()));
                }

                // Close the text-output block before switching to a different
                // event type — text_end may never arrive from the LLM.
                let is_text = matches!(model_event, ModelStreamEvent::TextDelta { .. });
                if self.verbose && was_outputting && !is_text {
                    crate::eprintln_log!();
                    was_outputting = false;
                }
                if is_text && self.verbose {
                    was_outputting = true;
                }

                match model_event {
                    ModelStreamEvent::ReasoningStart { id } => {
                        reasoning_block_mut(&mut reasoning_blocks, &id).closed = false;
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Reasoning(id),
                        );
                        if self.verbose {
                            crate::eprint_log!("\n{}[thinking]{} ", C_MAGENTA, C_RESET);
                        }
                    }
                    ModelStreamEvent::ReasoningDelta { id, text } => {
                        let block = reasoning_block_mut(&mut reasoning_blocks, &id);
                        block.closed = false;
                        block.text.push_str(&text);
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Reasoning(id),
                        );
                        if self.verbose {
                            crate::eprint_log!("{}", text);
                        }
                    }
                    ModelStreamEvent::ReasoningEnd {
                        id,
                        provider_metadata,
                    } => {
                        let block = reasoning_block_mut(&mut reasoning_blocks, &id);
                        block.provider_metadata = provider_metadata;
                        block.closed = true;
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Reasoning(id),
                        );
                        if self.verbose {
                            crate::eprintln_log!(); // blank line after thinking
                        }
                    }
                    ModelStreamEvent::TextDelta { id, text } => {
                        assistant_text.push_str(&text);
                        text_block_mut(&mut text_blocks, &id).text.push_str(&text);
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Text(id),
                        );
                        if self.verbose && !output_started {
                            output_started = true;
                            crate::eprint_log!("\n{}[output]{} ", C_GREEN, C_RESET);
                        }
                        if self.verbose {
                            crate::eprint_log!("{}", text);
                        }
                        on_text(text);
                    }
                    ModelStreamEvent::TextStart { id } => {
                        text_block_mut(&mut text_blocks, &id);
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Text(id),
                        );
                    }
                    ModelStreamEvent::TextEnd { id } => {
                        text_block_mut(&mut text_blocks, &id);
                        record_assistant_block(
                            &mut assistant_block_order,
                            AssistantBlockOrder::Text(id),
                        );
                        if self.verbose {
                            crate::eprintln_log!(); // blank line after output
                        }
                    }
                    ModelStreamEvent::ToolInputStart {
                        index,
                        id,
                        name,
                        arguments,
                        provider_metadata,
                    } => {
                        // Some providers (e.g. GLM/Z.AI without tool_stream)
                        // send id+name in every argument chunk instead of just
                        // the first — a repeat is merged into the pending call
                        // rather than starting a new one.
                        if merge_repeated_tool_input_start(
                            &mut current_tool_calls,
                            index,
                            &id,
                            &name,
                            arguments.as_ref(),
                            &provider_metadata,
                        ) {
                            continue;
                        }
                        if index >= current_tool_calls.len() {
                            current_tool_calls.resize(index + 1, None);
                        }

                        // Finalize any existing tool call at this index (different id)
                        if let Some(tc) = current_tool_calls[index].take() {
                            push_finalized_tool_call(
                                &mut agent_tool_calls,
                                &mut assistant_block_order,
                                tc,
                            );
                        }

                        current_tool_calls[index] = Some(AgentToolCall {
                            id,
                            name,
                            args: arguments.unwrap_or(serde_json::Value::Null),
                            provider_metadata,
                        });
                    }
                    ModelStreamEvent::ToolInputDelta {
                        index,
                        id,
                        delta,
                        snapshot,
                    } => {
                        if index >= current_tool_calls.len() {
                            current_tool_calls.resize(index + 1, None);
                        }
                        if let Some(tc_ref) = &mut current_tool_calls[index] {
                            if tc_ref.id.is_empty() && !id.is_empty() {
                                tc_ref.id = id;
                            }
                            if let serde_json::Value::String(ref mut s) = tc_ref.args {
                                // Some proxies (e.g. Anthropic → OpenAI) send the
                                // full current state of the tool input JSON in every
                                // delta, not incremental fragments. Detect this by
                                // checking if the delta starts with '{' — incremental
                                // OpenAI fragments always start with ',' or another
                                // continuation character. When the accumulated args
                                // are empty, just "{}", or a prefix of the delta,
                                // replace instead of concatenating to avoid corrupt
                                // JSON like {}{"path":...}.
                                if snapshot {
                                    *s = delta;
                                } else {
                                    s.push_str(&delta);
                                }
                            } else {
                                tc_ref.args = serde_json::Value::String(delta);
                            }
                        } else {
                            // Delta arrived before start — create placeholder
                            current_tool_calls[index] = Some(AgentToolCall {
                                id,
                                name: String::new(),
                                args: serde_json::Value::String(delta),
                                provider_metadata: Default::default(),
                            });
                        }
                    }
                    ModelStreamEvent::ToolInputEnd {
                        index,
                        id,
                        name,
                        arguments,
                        provider_metadata,
                    } => {
                        if index >= current_tool_calls.len() {
                            current_tool_calls.resize(index + 1, None);
                        }
                        let slot = current_tool_calls[index].get_or_insert_with(|| AgentToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            args: arguments.clone(),
                            provider_metadata: provider_metadata.clone(),
                        });
                        if !id.is_empty() {
                            slot.id = id;
                        }
                        if !name.is_empty() {
                            slot.name = name;
                        }
                        if !arguments.is_null() {
                            slot.args = arguments;
                        }
                        if !provider_metadata.is_empty() {
                            slot.provider_metadata = provider_metadata;
                        }
                        if let Some(tc) = current_tool_calls[index].take() {
                            push_finalized_tool_call(
                                &mut agent_tool_calls,
                                &mut assistant_block_order,
                                tc,
                            );
                        }
                    }
                    ModelStreamEvent::Usage(usage) => {
                        self.process_usage_event(&usage, &mut total_usage);
                    }
                    ModelStreamEvent::Finish { reason, usage } => {
                        tracing::debug!(model = %self.model, turn, finish_reason = reason.as_str(),
                            text_bytes = assistant_text.len(), reasoning_blocks = reasoning_blocks.len(),
                            tool_calls = agent_tool_calls.len(), "LLM generation ended");
                        saw_terminal_event = true;
                        if matches!(
                            &reason,
                            FinishReason::Incomplete
                                | FinishReason::Length
                                | FinishReason::ContentFilter
                                | FinishReason::Error
                                | FinishReason::Cancelled
                                | FinishReason::Paused
                                | FinishReason::Repetition
                                | FinishReason::Unknown(_)
                        ) {
                            stream_truncated = true;
                            truncation_detected_by.get_or_insert(match &reason {
                                FinishReason::Length => "finish_length",
                                FinishReason::ContentFilter => "finish_content_filter",
                                FinishReason::Error => "finish_error",
                                FinishReason::Cancelled => "provider_cancelled",
                                FinishReason::Paused => "model_paused",
                                FinishReason::Repetition => "provider_repetition",
                                FinishReason::Unknown(_) => "finish_unknown",
                                _ => "finish_incomplete",
                            });
                        }
                        if let Some(ref usage) = usage {
                            self.process_usage_event(usage, &mut total_usage);
                        }
                        for tc_opt in current_tool_calls.iter_mut() {
                            if let Some(mut tc) = tc_opt.take() {
                                clear_unfinished_provider_identity(&mut tc);
                                push_finalized_tool_call(
                                    &mut agent_tool_calls,
                                    &mut assistant_block_order,
                                    tc,
                                );
                            }
                        }
                    }
                    ModelStreamEvent::Error { message } => {
                        tracing::error!(
                            turn,
                            model = %self.model,
                            output_len = assistant_text.len(),
                            tool_calls_so_far = agent_tool_calls.len(),
                            error = %message,
                            "LLM model stream failed"
                        );
                        model_stream_failed = true;
                        // A model-stream error always leaves the accumulated
                        // response as a prefix. Preserve both that fact and a
                        // stable category so clients can show actionable copy
                        // without matching reqwest/provider wording.
                        stream_truncated = true;
                        truncation_detected_by.get_or_insert(
                            if message.starts_with("[RESPONSE_TIMEOUT] idle_timeout") {
                                "idle_timeout"
                            } else if message.starts_with("[RESPONSE_TIMEOUT]") {
                                "request_timeout"
                            } else if message.starts_with(crate::llm::UPSTREAM_DISCONNECTED) {
                                "upstream_disconnected"
                            } else {
                                "model_response_error"
                            },
                        );
                        stream_error = Some(anyhow!(message));
                        break;
                    }
                }
            }

            // Release the HTTP pump before potentially slow persistence during
            // cancellation. Its tx.closed() branch drops the upstream response.
            drop(rx);

            for tc_opt in current_tool_calls.iter_mut() {
                if let Some(mut tc) = tc_opt.take() {
                    clear_unfinished_provider_identity(&mut tc);
                    push_finalized_tool_call(&mut agent_tool_calls, &mut assistant_block_order, tc);
                }
            }

            // Charge the compaction summary once, the same way a model call is
            // charged: from the final usage chunk, never per progressive chunk.
            if let Some(summary_usage) = compaction_summary_usage.lock().clone() {
                // Journal it as the request it is, through the same channel a
                // model call uses. The session's per-category split is rebuilt
                // from the journal for any record that lacks one, and
                // `pricing_event_payloads` only prices `usage`/`model_changed`
                // rows: a summary charged here but never journaled would leave
                // that rebuilt split short by a whole request (h1-C2).
                on_event(RunEvent::Model(ModelStreamEvent::Usage(
                    summary_usage.clone(),
                )));
                let cost = summary_usage
                    .credit_cost
                    .unwrap_or_else(|| self.estimate_usage_cost(&summary_usage));
                if cost > 0.0 {
                    *self.cumulative_cost.lock() += cost;
                }
                self.charge_cost_split(&summary_usage);
                // Always reported: a zero-priced summary must not look like no request.
                tracing::info!(
                    cost,
                    input = summary_usage.prompt_tokens,
                    output = summary_usage.completion_tokens,
                    cache_read = summary_usage.cache_read_tokens.unwrap_or(0),
                    cache_write = summary_usage.cache_write_tokens.unwrap_or(0),
                    "charged a compaction summary"
                );
            }

            // Apply this LLM call's usage to the session exactly once: tokens
            // and cost, from `total_usage` — the call's merged final block, not
            // any progressive chunk. Adding every chunk would inflate the
            // totals N× (this is what reported a 99.8%-cached prompt as a 46%
            // one, by counting a coarse synthesized frame plus the real block).
            // A provider that reports an authoritative `credit_cost` (the
            // Future platform) is charged that; otherwise the cost falls back to
            // a token×price estimate so mixed-model sessions still account for
            // every request.
            if let Some(ref u) = total_usage {
                self.charge_request_usage(u);
            }

            // Build a partial assistant message from whatever was accumulated
            // before the interrupt — reasoning, text, and tool calls should
            // survive an abort so the user doesn't lose generated content.
            // Tool calls that were never executed MUST be followed by
            // placeholder tool-result messages, otherwise the LLM API rejects
            // the conversation on resume (HTTP 400: "assistant message with
            // tool_calls must be followed by tool messages").
            // EOF/cancellation can omit a provider's end event. Close only
            // unfinished blocks, before MessageEnd seals their durable bodies.
            // Closing them again after that boundary would reopen offset zero
            // against the already sealed prefix and poison the retry journal.
            for block in reasoning_blocks.iter_mut().filter(|block| !block.closed) {
                on_event(RunEvent::Model(ModelStreamEvent::ReasoningEnd {
                    id: block.id.clone(),
                    provider_metadata: block.provider_metadata.clone(),
                }));
                block.closed = true;
            }
            if ctx.segmented_storage {
                on_event(RunEvent::MessageEnd {
                    entry_id: stream_entry_id.clone(),
                    complete: !interrupted_during_stream
                        && !model_stream_failed
                        && !stream_truncated,
                });
            }
            ctx.await_durability().await?;
            let build_partial_assistant = |messages: &mut Vec<AgentMessage>,
                                           assistant_block_order: &[AssistantBlockOrder],
                                           reasoning_blocks: &[AccumulatedReasoningBlock],
                                           text_blocks: &[AccumulatedTextBlock],
                                           tool_calls: &[AgentToolCall],
                                           reason: &str| {
                let first_new_message = messages.len();
                let (content, keys) = assemble_assistant_parts(
                    assistant_block_order,
                    reasoning_blocks,
                    text_blocks,
                    tool_calls,
                );
                let mut msg = AgentMessage {
                    role: "assistant".into(),
                    content,
                    ..Default::default()
                };
                if ctx.segmented_storage {
                    bind_stream_message(&mut msg, &stream_entry_id, keys);
                }
                // Don't push an empty assistant — the LLM API rejects
                // messages with neither content nor tool_calls.
                if !msg.content.is_empty() {
                    messages.push(msg);
                }
                // Append placeholder tool-result for every unexecuted
                // tool call so the conversation remains API-valid.
                for tc in tool_calls {
                    let cancelled = format!(
                        "[Tool execution cancelled — {} was not executed due to {reason}]",
                        tc.name
                    );
                    messages.push(AgentMessage {
                        role: "tool".to_string(),
                        content: vec![ContentBlock::tool_result(tc.id.clone(), &cancelled, true)],
                        name: tc.name.clone(),
                        ..Default::default()
                    });
                }
                // Partial output is part of the authoritative conversation,
                // just like a normally completed assistant/tool message.
                // Persist every entry added by this interrupt path so the
                // append-only terminal commit cannot leave memory and JSONL
                // permanently divergent after abort/restart.
                if let Some(ref save) = ctx.save_callback {
                    for message in &mut messages[first_new_message..] {
                        save(message);
                    }
                }
            };

            // Check for stream errors, and for a pending interrupt that
            // arrived during the API call or last stream event (tokio::select!
            // can pick stream end over the interrupt channel). Both land on
            // the same partial-assistant exit; the single-line closure keeps
            // the test-unreproducible race edge off its own line.
            let interrupted_after_stream = interrupted_during_stream
                || self.is_interrupted()
                || interrupt_rx
                    .as_mut()
                    .is_some_and(|irx| irx.try_recv().is_ok());
            let disconnected = matches!(
                truncation_detected_by,
                Some("upstream_disconnected" | "eof_no_terminal")
            );
            // An idle timeout is the same kind of resumable interruption as a
            // dropped connection: the stream stopped without a terminal event
            // and the partial response is already preserved. Re-send the step
            // once (bounded separately from the connection budget) so a slow
            // provider that stalls does not require a manual "retry".
            let idle_timed_out = truncation_detected_by == Some("idle_timeout");
            let retryable_stream_interruption =
                disconnected || (idle_timed_out && idle_retry_attempt < max_idle_retries);
            if retryable_stream_interruption
                && !interrupted_after_stream
                && stream_retry_attempt < max_stream_retries
            {
                // Resume from durable history, never from the beginning of the
                // run. This step's tools have not executed: pair even partial
                // calls with skipped results before sending history upstream.
                let retry_reason = if idle_timed_out {
                    "stream idle timeout (retrying)"
                } else {
                    "connection interruption (retrying)"
                };
                build_partial_assistant(
                    messages,
                    &assistant_block_order,
                    &reasoning_blocks,
                    &text_blocks,
                    &agent_tool_calls,
                    retry_reason,
                );
                for tc in &agent_tool_calls {
                    let output = format!(
                        "[Tool execution cancelled — {} was not executed due to {retry_reason}]",
                        tc.name
                    );
                    on_event(RunEvent::ToolExecutionFinished {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        output: output.clone(),
                        error: Some(output),
                        exit_code: None,
                        is_soft_fail: None,
                        target_path: None,
                        shell_result: None,
                    });
                }
                retry_text = assistant_text;
                if idle_timed_out {
                    idle_retry_attempt += 1;
                }
                stream_retry_attempt += 1;
                let delay_ms = 2000_u64 << (stream_retry_attempt - 1);
                reconnecting = true;
                on_event(RunEvent::StreamRetry {
                    attempt: stream_retry_attempt,
                    max_retries: max_stream_retries,
                    delay_ms,
                });
                tracing::warn!(
                    turn,
                    attempt = stream_retry_attempt,
                    max_retries = max_stream_retries,
                    delay_ms,
                    error = ?stream_error,
                    "LLM stream disconnected; reconnecting"
                );
                if self
                    .sleep_or_interrupt(Duration::from_millis(delay_ms), interrupt_rx.as_mut())
                    .await
                {
                    return Ok(String::new());
                }
                // Opening another HTTP stream is not success: only a complete
                // model step resets this budget. Retries do not consume turns.
                continue;
            }
            // The provider's repetition guard cut the stream. When it cut during
            // thinking — no text, no tool call — nothing was produced and nothing
            // is left to keep, so the same request is simply sent again. That is
            // what a user does by hand after such a cut ("继续"), and doing it
            // here keeps a long unattended run from dying on one bad sample.
            // A cut that produced text or a tool call is NOT retried: re-sending
            // would silently regenerate visible, possibly side-effecting output.
            if truncation_detected_by == Some("provider_repetition")
                && stream_error.is_none()
                && !interrupted_after_stream
                && assistant_text.is_empty()
                && agent_tool_calls.is_empty()
                && repetition_retry_attempt < max_repetition_retries
            {
                repetition_retry_attempt += 1;
                // Leave a trace: a silent self-heal would hide that the provider
                // is cutting this conversation, and the attempt number is what
                // tells one bad sample from a model stuck in a loop.
                tracing::warn!(
                    turn,
                    attempt = repetition_retry_attempt,
                    max_retries = max_repetition_retries,
                    detected_by = "provider_repetition",
                    output_len = assistant_text.len(),
                    tool_calls_so_far = agent_tool_calls.len(),
                    "model stream ended in repetition with no output; retrying the same turn"
                );
                // No partial assistant is built: there is no content to keep, and
                // an empty one would be rejected by the next request anyway.
                continue;
            }
            // A model step that ends `stop` with no text and no tool call has
            // not answered, yet it used to be committed as a completed run with
            // an empty reply. Two shapes reach us: the model thought and stopped
            // right after the thought (the reasoning stream was the whole
            // output), or it produced nothing at all. The first is retried once
            // with thinking off — that request usually comes back with the
            // answer — and a step still empty afterwards is reported as
            // incomplete instead of silently completing.
            let reasoning_bytes: usize = reasoning_blocks.iter().map(|b| b.text.len()).sum();
            let empty_answer = truncation_detected_by.is_none()
                && stream_error.is_none()
                && !interrupted_after_stream
                && assistant_text.trim().is_empty()
                && agent_tool_calls.is_empty();
            if empty_answer
                && reasoning_bytes > 0
                && empty_answer_retry_attempt == 0
                && fusion_stage.is_none()
                && self.config.max_retries > 0
            {
                empty_answer_retry_attempt += 1;
                empty_answer_retry_pending = true;
                empty_answer_thinking_off = true;
                tracing::warn!(
                    turn,
                    reasoning_bytes,
                    "model stopped after thinking with no answer; retrying the turn with thinking off"
                );
                // The thought is not replayed: a reasoning-only assistant turn
                // is rejected upstream. Only the retry instruction is added.
                continue;
            }
            if empty_answer && fusion_stage != Some(crate::fusion::ParentStage::Routing) {
                // Nothing was answered: the run must not be committed as a
                // completed empty reply. The thought that was streamed (if any)
                // still reaches the history below; only the run terminal says
                // "no answer".
                self.stream_incomplete
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                *self.stream_truncation.lock() = Some(crate::agent::StreamTruncation {
                    turns_so_far: turn as i32,
                    output_len: 0,
                    tool_calls_so_far: 0,
                    detected_by: "empty_answer".to_string(),
                });
                tracing::warn!(
                    turn,
                    reasoning_bytes,
                    "model produced no answer; ending the run as incomplete"
                );
            }
            if stream_error.is_some() || interrupted_after_stream {
                let reason = if interrupted_after_stream {
                    "interrupt"
                } else if disconnected {
                    "connection interruption (retries exhausted)"
                } else {
                    "provider stream error"
                };
                build_partial_assistant(
                    messages,
                    &assistant_block_order,
                    &reasoning_blocks,
                    &text_blocks,
                    &agent_tool_calls,
                    reason,
                );
                for tc in &agent_tool_calls {
                    let output = format!(
                        "[Tool execution cancelled — {} was not executed due to {reason}]",
                        tc.name
                    );
                    on_event(RunEvent::ToolExecutionFinished {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        output: output.clone(),
                        error: Some(output),
                        exit_code: None,
                        is_soft_fail: None,
                        target_path: None,
                        shell_result: None,
                    });
                }
                if model_stream_failed {
                    self.stream_incomplete
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    *self.stream_truncation.lock() = Some(crate::agent::StreamTruncation {
                        turns_so_far: turn as i32,
                        output_len: assistant_text.len(),
                        tool_calls_so_far: agent_tool_calls.len(),
                        detected_by: truncation_detected_by
                            .unwrap_or("model_response_error")
                            .to_string(),
                    });
                }
                return Ok(String::new());
            }

            // Close any open output block (text_end may not have been emitted).
            if self.verbose && output_started {
                crate::eprintln_log!();
            }

            // Emit message_end

            // Build assistant message
            let (content, keys) = assemble_assistant_parts(
                &assistant_block_order,
                &reasoning_blocks,
                &text_blocks,
                &agent_tool_calls,
            );
            let mut assistant_msg = AgentMessage {
                role: "assistant".into(),
                content,
                ..Default::default()
            };
            if let Some(stage) = fusion_stage {
                assistant_msg.metadata.get_or_insert_with(serde_json::Map::new).insert(
                    "fusion_request_policy".into(), serde_json::json!({
                        "version": 3, "stage": format!("{stage:?}").to_lowercase(),
                        "generation_settings": "user_configured", "thinking_level_override": stage.controls().thinking_level, "max_output_tokens_cap": stage.controls().max_output_tokens,
                        "timeout_seconds": stage.timeout_secs(),
                        "timeout_scope": if stage == crate::fusion::ParentStage::Routing { "absolute" } else { "reasoning_or_text_inactivity" },
                    }),
                );
            }
            if ctx.segmented_storage {
                bind_stream_message(&mut assistant_msg, &stream_entry_id, keys);
            }

            // Each streamed segment keeps its own journal entry. Link the
            // segments of a continued Fusion report for the Host's final read.
            let fusion_continuation_entry = if fusion_inner && !assistant_msg.content.is_empty() {
                if let Some(prefix) = &fusion_report_prefix {
                    assistant_msg
                        .metadata
                        .get_or_insert_with(serde_json::Map::new)
                        .insert(
                            AgentMessage::FUSION_REPORT_PREFIX_KEY.into(),
                            serde_json::json!(prefix),
                        );
                }
                if stream_truncated && truncation_detected_by == Some("finish_length") {
                    Some(assistant_msg.ensure_journal_entry_id())
                } else {
                    None
                }
            } else {
                None
            };

            // Skip truly empty assistant messages — the LLM API rejects them
            // ("content or tool_calls must be set"). Reasoning and tool calls
            // are content blocks, so a message carrying either is non-empty.
            if !assistant_msg.content.is_empty() {
                messages.push(assistant_msg);
                // Persist the assistant response immediately so it survives a
                // crash mid-run, even if no tools were called in this turn.
                if let Some(ref save) = ctx.save_callback {
                    save(messages.last_mut().unwrap());
                }
            }

            let tool_calls: Vec<ToolCall> = agent_tool_calls
                .iter()
                .cloned()
                .map(agent_tool_call_to_tool_call)
                .collect();

            // Stream was truncated mid-reply: the assistant text is a prefix,
            // not a finished answer. End the turn as `incomplete` (keeping the
            // partial text so it isn't lost) rather than presenting a cut-off
            // reply as `complete`. Tool calls, if
            // any, are left unexecuted — their arguments may be partial — but
            // every tool_call_id must still get a placeholder result or the
            // next LLM request is rejected with HTTP 400.
            if stream_truncated {
                // Only a spent output budget is worth continuing inside the
                // run; every other cut (content filter, provider cancel,
                // timeout, stream error) means the provider itself stopped
                // answering, and re-sending the same request would just buy
                // the same refusal. A user interrupt outranks both.
                let output_budget_spent = truncation_detected_by == Some("finish_length");
                if output_budget_spent
                    && (fusion_stage.is_none() || fusion_delivery_progress)
                    && !interrupted_after_stream
                    && output_limit_continuations < max_output_limit_continuations
                {
                    let produced_visible_output = !assistant_text.trim().is_empty();
                    let visible_bytes: usize =
                        text_blocks.iter().map(|block| block.text.len()).sum();
                    let reasoning_bytes: usize =
                        reasoning_blocks.iter().map(|block| block.text.len()).sum();

                    // The partial answer is a prefix of the reply the model was
                    // writing, so it stays in the history as the message this
                    // step produced — which it already is: the block above
                    // pushed and persisted it under this step's
                    // `stream_entry_id`. Re-binding that same entry id to a
                    // rebuilt message would write a second payload under one
                    // identity and the transcript store rejects it.
                    //
                    // A cut mid-tool-call still has to be closed out: those
                    // calls were never executed and their arguments may be
                    // partial, but every tool_call_id needs a result or the
                    // continuation request is rejected.
                    append_skipped_tool_placeholders(
                        messages,
                        &agent_tool_calls,
                        "output limit reached (continuing)",
                        false,
                        ctx.save_callback.as_ref(),
                    );
                    for tc in &agent_tool_calls {
                        let output = format!(
                            "[Tool execution skipped — {} was not executed because output limit reached (continuing)]",
                            tc.name
                        );
                        on_event(RunEvent::ToolExecutionFinished {
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            output: output.clone(),
                            error: Some(output),
                            exit_code: None,
                            is_soft_fail: None,
                            target_path: None,
                            shell_result: None,
                        });
                    }
                    output_limit_continuation_reasoning_entry = fusion_continuation_entry
                        .clone()
                        .filter(|_| !produced_visible_output && reasoning_bytes > 0);
                    if fusion_continuation_entry.is_some() {
                        fusion_report_prefix = fusion_continuation_entry;
                    }
                    retry_text = assistant_text;
                    output_limit_continuations += 1;
                    output_limit_continuation_pending = true;
                    output_limit_continuation_had_visible_output = produced_visible_output;
                    reconnecting = false;
                    on_event(RunEvent::OutputStreamContinuing {
                        attempt: output_limit_continuations,
                        max_continuations: max_output_limit_continuations,
                    });
                    tracing::warn!(
                        turn,
                        attempt = output_limit_continuations,
                        max_continuations = max_output_limit_continuations,
                        visible_output = produced_visible_output,
                        visible_bytes,
                        reasoning_bytes,
                        "model output budget spent; continuing the same reply"
                    );
                    continue;
                }

                self.stream_incomplete
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                // Capture how far the run had progressed and how the cut was
                // detected, so the run commit path can surface it on
                // `run_terminal` / `agent_end`. "Cut off mid-work" (turns or
                // tool calls > 0) is worth resuming; "silent immediately" is
                // more likely a prompt/connection problem.
                *self.stream_truncation.lock() = Some(crate::agent::StreamTruncation {
                    turns_so_far: turn as i32,
                    output_len: assistant_text.len(),
                    tool_calls_so_far: agent_tool_calls.len(),
                    detected_by: truncation_detected_by
                        .unwrap_or("eof_no_terminal")
                        .to_string(),
                });
                if self.verbose {
                    tracing::warn!(
                        "[agent] stream truncated turns={} output_len={}",
                        turn + 1,
                        assistant_text.len()
                    );
                }
                append_skipped_tool_placeholders(
                    messages,
                    &agent_tool_calls,
                    "the stream was truncated",
                    true,
                    ctx.save_callback.as_ref(),
                );
                return Ok(assistant_text);
            }

            stream_retry_attempt = 0;
            idle_retry_attempt = 0;
            retry_text.clear();
            // A complete model step ends the output-budget episode: the next
            // cut of either kind starts from a fresh allowance.
            output_limit_continuations = 0;
            repetition_retry_attempt = 0;
            empty_answer_retry_attempt = 0;
            fusion_report_prefix = None;
            output_limit_continuation_pending = false;
            output_limit_continuation_had_visible_output = false;
            output_limit_continuation_reasoning_entry = None;

            if fusion_stage == Some(crate::fusion::ParentStage::Routing)
                && (tool_calls.len() != 1 || tool_calls[0].function.name != "fusion")
            {
                return Err(anyhow!("[FUSION_ROUTING_FAILED] provider did not produce exactly one required fusion call; refusing an unconsulted answer"));
            }

            if closed_fusion
                && fusion_stage != Some(crate::fusion::ParentStage::Routing)
                && !tool_calls.is_empty()
            {
                append_skipped_tool_placeholders(
                    messages,
                    &agent_tool_calls,
                    "a closed answer discussion cannot be automatically restarted",
                    false,
                    ctx.save_callback.as_ref(),
                );
                return Err(anyhow!(
                    "[FUSION_REPEAT_BLOCKED] closed answer recovery cannot restart a discussion"
                ));
            }

            // Check stop condition. The is_some_and closure keeps the None
            // edge branchless (a nested if's closing brace here collected a
            // phantom zero-count coverage region).
            let stop_hit = self.config.stop_condition.as_ref().is_some_and(|stop_fn| {
                let llm_msgs: Vec<Message> = ConvertToLLM(messages);
                stop_fn(llm_msgs, &assistant_text)
            });
            if stop_hit {
                // The stop condition fired while the model had emitted tool
                // calls; they are never executed, so append placeholder
                // results to keep the conversation API-valid for the next run.
                append_skipped_tool_placeholders(
                    messages,
                    &agent_tool_calls,
                    "the stop condition fired",
                    false,
                    ctx.save_callback.as_ref(),
                );
                return Ok(assistant_text);
            }

            // No tool calls means this run is complete. Follow-up submissions
            // are separate queued runs and are started only by the scheduler.
            if tool_calls.is_empty() {
                if self.verbose {
                    tracing::info!(
                        "[agent] complete turns={} output_len={}",
                        turn + 1,
                        assistant_text.len()
                    );
                }
                if let Some(ref u) = total_usage {
                    let cost = u.credit_cost.unwrap_or(0.0);
                    let cum_cost = *self.cumulative_cost.lock();
                    tracing::info!(
                        "[agent] usage tokens_in={} tokens_out={} cache_read={} cache_write={} cost={:.6} cumulative_cost={:.6}",
                        u.prompt_tokens,
                        u.completion_tokens,
                        u.cache_read_tokens.unwrap_or(0),
                        u.cache_write_tokens.unwrap_or(0),
                        cost,
                        cum_cost,
                    );
                }
                return Ok(assistant_text);
            }

            // Execute tools
            if self.verbose {
                tracing::debug!(
                    "[agent] turn={} executing {} tools: {}",
                    turn,
                    tool_calls.len(),
                    tool_calls
                        .iter()
                        .map(|t| t.function.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            self.execute_tools(turn, &tool_calls, messages, &on_event, ctx)
                .await?;
            if closed_fusion {
                if self.is_interrupted() {
                    return Ok(String::new());
                }
                if let Some((discussion_id, answer)) = crate::fusion::completed_answer(messages) {
                    ctx.await_durability().await?;
                    let entry_id = crate::utils::generate_entry_id();
                    let block_id = "fusion-answer".to_string();
                    if ctx.segmented_storage {
                        on_event(RunEvent::MessageStart {
                            entry_id: entry_id.clone(),
                        });
                    }
                    on_event(RunEvent::Model(ModelStreamEvent::TextStart {
                        id: block_id.clone(),
                    }));
                    on_event(RunEvent::Model(ModelStreamEvent::TextDelta {
                        id: block_id.clone(),
                        text: answer.clone(),
                    }));
                    on_text(answer.clone());
                    on_event(RunEvent::Model(ModelStreamEvent::TextEnd {
                        id: block_id.clone(),
                    }));
                    if ctx.segmented_storage {
                        on_event(RunEvent::MessageEnd {
                            entry_id: entry_id.clone(),
                            complete: true,
                        });
                    }
                    ctx.await_durability().await?;
                    let mut delivered = AgentMessage {
                        role: "assistant".into(),
                        content: vec![ContentBlock::text(&answer)],
                        ..Default::default()
                    };
                    delivered.metadata.get_or_insert_with(serde_json::Map::new).insert("fusion_delivery".into(), serde_json::json!({"version":1, "origin":"moderator_answer", "fusion_run_id":discussion_id, "additional_model_request":false}));
                    if ctx.segmented_storage {
                        bind_stream_message(
                            &mut delivered,
                            &entry_id,
                            vec![Some(format!("text:{block_id}"))],
                        );
                    }
                    messages.push(delivered);
                    if let Some(ref save) = ctx.save_callback {
                        save(messages.last_mut().unwrap());
                    }
                    ctx.await_durability().await?;
                    return Ok(answer);
                }
                fusion_stage = Some(crate::fusion::ParentStage::after_tools(messages));
                fusion_progress = fusion_stage.map(crate::fusion::ParentProgress::new);
                fusion_delivery_progress = false;
            }

            // Log per-turn usage: tokens and cost.
            if let Some(ref u) = total_usage {
                let cost = u.credit_cost.unwrap_or(0.0);
                let cum_cost = *self.cumulative_cost.lock();
                tracing::debug!(
                    "[agent] turn={} tokens_in={} tokens_out={} cache_read={} cache_write={} cost={:.6} cumulative_cost={:.6}",
                    turn,
                    u.prompt_tokens,
                    u.completion_tokens,
                    u.cache_read_tokens.unwrap_or(0),
                    u.cache_write_tokens.unwrap_or(0),
                    cost,
                    cum_cost,
                );
            }

            turn += 1;
        }
    }

    /// Sleep for `dur`, returning early with `true` if an interrupt arrives —
    /// either signalled on `interrupt_rx` or via the shared interrupt flag.
    /// Returns `false` if the full duration elapsed without interruption.
    ///
    /// The flag is polled every 50ms (matching the shell tool) so an `abort()`
    /// that only sets the flag — without a channel send — is still caught
    /// promptly.
    async fn sleep_or_interrupt(
        &self,
        dur: Duration,
        mut interrupt_rx: Option<&mut tokio::sync::mpsc::Receiver<()>>,
    ) -> bool {
        let deadline = tokio::time::Instant::now() + dur;
        let poll = Duration::from_millis(50);
        loop {
            if self.is_interrupted() {
                return true;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let step = poll.min(deadline - now);
            match interrupt_rx {
                Some(ref mut rx) => {
                    tokio::select! {
                        _ = sleep(step) => {}
                        _ = rx.recv() => return true,
                    }
                }
                None => sleep(step).await,
            }
        }
    }

    /// Await `fut`, bailing out early with `None` if an interrupt arrives on
    /// `interrupt_rx` or via the shared interrupt flag; returns `Some(output)`
    /// if the future completed first. The flag is polled every 50ms as a
    /// fallback for aborts that only set the flag without a channel send.
    async fn await_or_interrupt<F, T>(
        &self,
        fut: F,
        mut interrupt_rx: Option<&mut tokio::sync::mpsc::Receiver<()>>,
    ) -> Option<T>
    where
        F: std::future::Future<Output = T>,
    {
        tokio::pin!(fut);
        let poll = Duration::from_millis(50);
        loop {
            if self.is_interrupted() {
                return None;
            }
            match interrupt_rx {
                Some(ref mut rx) => {
                    tokio::select! {
                        out = &mut fut => return Some(out),
                        _ = rx.recv() => return None,
                        _ = sleep(poll) => {}
                    }
                }
                None => {
                    tokio::select! {
                        out = &mut fut => return Some(out),
                        _ = sleep(poll) => {}
                    }
                }
            }
        }
    }

    /// Fold one usage block from the model stream into this call's total.
    ///
    /// Nothing is added to the session counters here. A single request can
    /// report its usage more than once — the Future gateway sends a coarse
    /// synthesized frame and then the provider's real one (which also reaches
    /// us twice: nested in the finish chunk, and again at top level in the
    /// trailing empty-choices chunk) — so counting per block is what made one
    /// request look like two. The call's counters are updated once, from the
    /// merged total, when the stream ends (`charge_request_usage`).
    fn process_usage_event(
        &self,
        u: &crate::types::Usage,
        total_usage: &mut Option<crate::types::Usage>,
    ) {
        use std::sync::atomic::Ordering;
        // The context size is a point-in-time gauge, not a cumulative counter:
        // the latest block that reports a prompt (here, the real one, since a
        // coarse frame's prompt is an estimate) describes what this call sent.
        self.last_prompt_tokens
            .store(u.prompt_tokens + u.completion_tokens, Ordering::Relaxed);
        // Pair the provider's own prompt count with the estimate captured for
        // this request, so the next compaction decision is anchored on what the
        // provider actually charged plus the growth since. Progressive chunks
        // are harmless here: the estimate is fixed for the request, and the
        // last block (the provider's real one) is the one that survives.
        let estimate = self
            .current_request_estimate
            .load(std::sync::atomic::Ordering::Relaxed);
        if u.prompt_tokens > 0 && estimate > 0 {
            *self.prompt_anchor.lock() = Some(crate::compaction::PromptAnchor {
                provider_tokens: u.prompt_tokens as u64,
                local_estimate: estimate as u64,
            });
        }
        match total_usage {
            Some(total) => total.merge_later_chunk(u),
            None => *total_usage = Some(u.clone()),
        }
    }

    /// Charge one model request: its tokens once, its cost once, both taken
    /// from the call's final merged usage rather than from each progressive
    /// chunk. This is the only place a call's tokens reach the session
    /// counters, mirroring what `charge_cost_split` already did for cost.
    fn charge_request_usage(&self, u: &crate::types::Usage) {
        add_request_usage(
            &self.cumulative_input_tokens,
            &self.cumulative_output_tokens,
            &self.cumulative_cache_read_tokens,
            &self.cumulative_cache_write_tokens,
            u,
        );
        let cost = u.credit_cost.unwrap_or_else(|| self.estimate_usage_cost(u));
        if cost > 0.0 {
            *self.cumulative_cost.lock() += cost;
        }
        self.charge_cost_split(u);
    }

    /// Estimate the cost of a single request's final usage when the upstream
    /// API did not report an authoritative `credit_cost` (most non-Future
    /// providers). Resolves the model's per-1M-token prices from the shared
    /// registry and returns zero when the model is unknown or unpriced.
    fn estimate_usage_cost(&self, usage: &crate::types::Usage) -> f64 {
        let model_ref = if self.model_ref.is_empty() {
            self.model.as_str()
        } else {
            self.model_ref.as_str()
        };
        estimate_usage_cost_with(self.model_registry.as_ref(), model_ref, usage)
    }

    /// Add this request's per-category amounts to the session's running split.
    ///
    /// Priced with the rates of the model that served *this* request, which is
    /// what keeps a session that switches models honest: the tokens of each
    /// request are billed at the price in force when it ran. The provider's own
    /// `credit_cost` (when present) is a single number with no breakdown, so the
    /// split is always our price-list estimate and the total stays authoritative.
    /// An unpriced model contributes nothing, leaving that request out of the split.
    fn charge_cost_split(&self, usage: &crate::types::Usage) {
        let model_ref = if self.model_ref.is_empty() {
            self.model.as_str()
        } else {
            self.model_ref.as_str()
        };
        let parts = usage_cost_split_with(self.model_registry.as_ref(), model_ref, usage);
        if parts.iter().any(|amount| *amount > 0.0) {
            self.cumulative_cost_split.lock().add(parts);
        }
    }
}

/// Add one model request's usage to a session's cumulative counters.
///
/// `usage` must be the request's *final* usage — the block left after folding
/// its progressive chunks with [`crate::types::Usage::merge_later_chunk`] — not
/// one chunk on its own: the counters are the session's record of how much one
/// request cost, and a request that reports its usage twice (or a coarse
/// estimate before the real one) must still add up to itself.
///
/// Every caller therefore charges exactly one call: the run loop once per
/// stream, the compaction summary observer once per attempt.
pub(crate) fn add_request_usage(
    input: &std::sync::atomic::AtomicI64,
    output: &std::sync::atomic::AtomicI64,
    cache_read: &std::sync::atomic::AtomicI64,
    cache_write: &std::sync::atomic::AtomicI64,
    usage: &crate::types::Usage,
) {
    use std::sync::atomic::Ordering;
    input.fetch_add(usage.prompt_tokens, Ordering::Relaxed);
    output.fetch_add(usage.completion_tokens, Ordering::Relaxed);
    if let Some(read) = usage.cache_read_tokens {
        cache_read.fetch_add(read, Ordering::Relaxed);
    }
    if let Some(write) = usage.cache_write_tokens {
        cache_write.fetch_add(write, Ordering::Relaxed);
    }
    // `prompt_tokens` already contains the cached subset, so no single request
    // can be served more cached bytes than it had prompt. A block that says
    // otherwise mixed a coarse count with a detailed one, or was counted twice:
    // report it rather than inflating the cache figures into a rate above 100%.
    if usage.cached_tokens_exceed_prompt() {
        tracing::warn!(
            prompt_tokens = usage.prompt_tokens,
            cache_read = usage.cache_read_tokens.unwrap_or(0),
            cache_write = usage.cache_write_tokens.unwrap_or(0),
            "usage reports more cached bytes than prompt tokens for one request"
        );
        debug_assert!(
            !usage.cached_tokens_exceed_prompt(),
            "cache_read + cache_write exceeds prompt_tokens for one request: {usage:?}"
        );
    }
}

/// Estimate a request's cost from the model's per-1M-token prices, for providers
/// that do not report an authoritative `credit_cost`. Shared so auxiliary requests
/// (a compaction summary, for example) are priced exactly like a model call.
pub(crate) fn estimate_usage_cost_with(
    registry: Option<&std::sync::Arc<parking_lot::RwLock<crate::models::Registry>>>,
    model_ref: &str,
    usage: &crate::types::Usage,
) -> f64 {
    let Some(model) = registry.and_then(|registry| registry.read().resolve(model_ref)) else {
        return 0.0;
    };
    model.cost.estimate(
        usage.prompt_tokens,
        usage.completion_tokens,
        usage.cache_read_tokens.unwrap_or(0),
        usage.cache_write_tokens.unwrap_or(0),
    )
}

/// The per-category amounts (in yuan) of one request, priced with `model_ref`'s
/// rates; all-zero when the model is unknown or unpriced. The counterpart of
/// [`estimate_usage_cost_with`], used to accumulate a session's split request by
/// request rather than re-pricing its totals at whatever model it runs today.
pub(crate) fn usage_cost_split_with(
    registry: Option<&std::sync::Arc<parking_lot::RwLock<crate::models::Registry>>>,
    model_ref: &str,
    usage: &crate::types::Usage,
) -> [f64; 4] {
    let Some(model) = registry.and_then(|registry| registry.read().resolve(model_ref)) else {
        return [0.0; 4];
    };
    model.cost.parts(
        usage.prompt_tokens,
        usage.completion_tokens,
        usage.cache_read_tokens.unwrap_or(0),
        usage.cache_write_tokens.unwrap_or(0),
    )
}

/// Merge a repeated tool-input start (same tool id at the same stream index)
/// into the pending call's args, returning true when the event was consumed
/// as a repeat. Always prefers the longer args string — it's more complete:
/// some gateways (e.g. Aliyun MaaS) send chunks out of prefix order, or a
/// trailing fragment shorter than the accumulated args, and overwriting
/// longer data with shorter data is the primary cause of argument loss.
fn merge_repeated_tool_input_start(
    current_tool_calls: &mut [Option<AgentToolCall>],
    index: usize,
    id: &str,
    name: &str,
    arguments: Option<&serde_json::Value>,
    provider_metadata: &crate::types::ProviderMetadata,
) -> bool {
    let Some(Some(existing)) = current_tool_calls.get_mut(index) else {
        return false;
    };
    if existing.id != id {
        return false;
    }
    if !name.is_empty() {
        existing.name = name.to_string();
    }
    if !provider_metadata.is_empty() {
        existing.provider_metadata = provider_metadata.clone();
    }
    if let Some(arguments) = arguments {
        if let serde_json::Value::String(new_args) = arguments {
            let mut updated = false;
            if let serde_json::Value::String(ref mut s) = existing.args {
                if new_args.len() > s.len() {
                    if new_args.starts_with(s.as_str()) {
                        s.push_str(&new_args[s.len()..]);
                    } else {
                        *s = new_args.clone();
                    }
                }
                updated = true;
            }
            if !updated {
                existing.args = serde_json::Value::String(new_args.clone());
            }
        } else if !arguments.is_null() {
            existing.args = arguments.clone();
        }
    }
    true
}

fn finalize_agent_tool_call(mut tool_call: AgentToolCall) -> AgentToolCall {
    repair_partial_tool_args(&mut tool_call.args);
    tool_call
}

fn agent_tool_call_to_tool_call(tool_call: AgentToolCall) -> ToolCall {
    ToolCall {
        id: tool_call.id,
        call_type: "function".to_string(),
        function: crate::types::ToolCallFn {
            name: tool_call.name,
            arguments: tool_call.args,
        },
    }
}

fn repair_partial_tool_args(args: &mut serde_json::Value) {
    future_rpc::tool_arguments::repair_string_v1(args);
}

#[cfg(test)]
fn repair_partial_json_object(raw: &str) -> Option<String> {
    future_rpc::tool_arguments::repair_partial_json_object(raw)
}

#[cfg(test)]
fn has_unclosed_string(value: &str) -> bool {
    future_rpc::tool_arguments::has_unclosed_string(value)
}

/// Append placeholder tool-result messages for tool calls that were never
/// executed (truncated stream or stop condition). Without a matching tool
/// message per tool_call_id, the LLM API rejects the conversation on the
/// next request with HTTP 400: "An assistant message with 'tool_calls'
/// must be followed by tool messages responding to each 'tool_call_id'".
fn append_skipped_tool_placeholders(
    messages: &mut Vec<AgentMessage>,
    tool_calls: &[AgentToolCall],
    reason: &str,
    is_error: bool,
    save: Option<&crate::agent::PersistCallback>,
) {
    for tc in tool_calls {
        let note = format!(
            "[Tool execution skipped — {} was not executed because {reason}]",
            tc.name
        );
        let mut placeholder = AgentMessage {
            role: "tool".to_string(),
            content: vec![ContentBlock::tool_result(tc.id.clone(), &note, is_error)],
            name: tc.name.clone(),
            ..Default::default()
        };
        if let Some(save) = save {
            save(&mut placeholder);
        }
        messages.push(placeholder);
    }
}

/// Recover the provider's declared input ceiling from its error text. If the
/// provider does not expose one, the rejected request size is the conservative
/// session-local ceiling: the next trigger must sit below that known rejection.
fn context_ceiling_from_error(error: &str, rejected_input: u64) -> Option<u64> {
    const MARKER: &str = "maximum input length (";
    let lower = error.to_ascii_lowercase();
    if let Some(rest) = lower.split_once(MARKER).map(|(_, rest)| rest) {
        let digits = rest
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .collect::<String>();
        if let Ok(limit) = digits.parse::<u64>() {
            if limit > 0 {
                return Some(limit);
            }
        }
    }
    (rejected_input > 0).then_some(rejected_input)
}

impl Loop {
    fn remember_provider_context_rejection(&self, error: &str) {
        let rejected_input = self
            .current_request_estimate
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(0) as u64;
        if let Some(ceiling) = context_ceiling_from_error(error, rejected_input) {
            let ceiling = i64::try_from(ceiling).unwrap_or(i64::MAX);
            let previous = self
                .session_context_ceiling
                .load(std::sync::atomic::Ordering::Relaxed);
            if previous <= 0 || ceiling < previous {
                self.session_context_ceiling
                    .store(ceiling, std::sync::atomic::Ordering::Relaxed);
            }
            let declared_window = self
                .context_manager
                .as_ref()
                .map(|manager| manager.context_window.max(1) as u64)
                .unwrap_or(0);
            if declared_window > 0 && declared_window != rejected_input {
                tracing::warn!(
                    session_id = self.session_id,
                    declared_window,
                    rejected_input,
                    ceiling,
                    "model catalog window differs from the provider-rejected input; using the session-local ceiling"
                );
            }
            tracing::warn!(
                session_id = self.session_id,
                rejected_input,
                ceiling,
                "provider context ceiling recorded for this session"
            );
        }
    }

    fn apply_session_context_ceiling(&self, manager: &mut crate::compaction::ContextManager) {
        let ceiling = self
            .session_context_ceiling
            .load(std::sync::atomic::Ordering::Relaxed);
        if ceiling <= 0 {
            return;
        }
        let ceiling = i32::try_from(ceiling).unwrap_or(i32::MAX).max(1);
        if manager.context_window > ceiling {
            manager.context_window = ceiling;
            let (reserve_tokens, keep_recent_tokens) =
                crate::compaction::context_token_budgets(manager.context_window);
            manager.reserve_tokens = reserve_tokens;
            manager.keep_recent_tokens = keep_recent_tokens;
        }
    }
}

/// Returns true when the LLM error was caused by request body exceeding
/// the provider's limit (context window or proxy body-size cap).  The LLM
/// client annotates these errors with a `[CTX_LIMIT]` prefix so we can
/// detect them reliably without fragile keyword matching.
fn is_retryable_size_error(err_msg: &str) -> bool {
    err_msg.starts_with("[CTX_LIMIT]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::StreamContext;
    use crate::types::{AgentTool, LLMProvider, ToolDef};
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use tokio_stream::wrappers::ReceiverStream;

    // ── scripted provider infrastructure ────────────────────────────────────

    enum Script {
        /// Send all events, then close the channel (stream end).
        Events(Vec<ModelStreamEvent>),
        /// Fail the stream_model call itself.
        Fail(String),
        /// Send the events, then go silent until the consumer cancels.
        PartialThenStall(Vec<ModelStreamEvent>),
        /// Delay each event by the specified duration, then close normally.
        TimedEvents(Vec<(Duration, ModelStreamEvent)>),
    }

    struct ScriptedProvider {
        scripts: parking_lot::Mutex<std::collections::VecDeque<Script>>,
        system_prompts: parking_lot::Mutex<Vec<String>>,
        requests: parking_lot::Mutex<Vec<Vec<AgentMessage>>>,
        request_times: parking_lot::Mutex<Vec<tokio::time::Instant>>,
        fail_summary: std::sync::atomic::AtomicBool,
        /// Opt-in: the summary request reports a final usage chunk, so the
        /// caller's `on_usage` observer really is invoked.
        summary_usage: std::sync::atomic::AtomicBool,
        /// Opt-in: that usage chunk carries no `credit_cost`, so the caller has to
        /// fall back to pricing it from the catalog.
        summary_unpriced: std::sync::atomic::AtomicBool,
        /// Opt-in replacement for the canned handoff summary text. Used to drive a
        /// summary that matches no documented section at all.
        summary_text: parking_lot::Mutex<Option<String>>,
        summary_calls: std::sync::atomic::AtomicUsize,
        /// Current thinking level, when the script opts into being mutable.
        /// `None` models an immutable provider, whose level cannot be read.
        thinking_level: parking_lot::Mutex<Option<String>>,
        /// Every `update_thinking` this provider was asked for.
        thinking_updates: parking_lot::Mutex<Vec<String>>,
    }
    impl ScriptedProvider {
        fn new(scripts: Vec<Script>) -> Arc<Self> {
            Arc::new(Self {
                scripts: parking_lot::Mutex::new(scripts.into()),
                system_prompts: parking_lot::Mutex::new(vec![]),
                requests: parking_lot::Mutex::new(vec![]),
                request_times: parking_lot::Mutex::new(vec![]),
                fail_summary: std::sync::atomic::AtomicBool::new(false),
                summary_usage: std::sync::atomic::AtomicBool::new(false),
                summary_unpriced: std::sync::atomic::AtomicBool::new(false),
                summary_calls: std::sync::atomic::AtomicUsize::new(0),
                summary_text: parking_lot::Mutex::new(None),
                thinking_level: parking_lot::Mutex::new(None),
                thinking_updates: parking_lot::Mutex::new(vec![]),
            })
        }
    }

    #[async_trait::async_trait]
    impl LLMProvider for ScriptedProvider {
        async fn stream_model(
            &self,
            request: crate::llm::schema::ModelRequest,
        ) -> Result<ReceiverStream<ModelStreamEvent>> {
            // A C3 summary request carries the agent's own system prompt so its prefix
            // matches what the session already sent and the provider can serve it from
            // cache. It is therefore recognised by the instruction appended last, not by
            // the summariser system prompt.
            let summary_instruction = request
                .messages
                .last()
                .map(|message| message.text())
                .unwrap_or_default();
            if request
                .system_prompt
                .contains("context summarization agent")
                || summary_instruction.contains("handoff summary for another agent")
            {
                self.summary_calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if self.fail_summary.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(anyhow::anyhow!(
                        "summary provider unavailable (test script)"
                    ));
                }
                let text = self.summary_text.lock().clone().unwrap_or_else(|| {
                    "## Objective\n- Continue the test.\n\n## Important Details\n- Preserve history.\n\n## Work State\n### Completed\n- Earlier work.\n\n### Active\n- Current run.\n\n### Blocked\n- (none)\n\n## Next Move\n1. Continue.\n\n## Relevant Files\n- (none)".to_string()
                });
                let mut events = vec![ev_text(&text), ev_stop()];
                if self
                    .summary_usage
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    // A summary is a billed model call like any other: it reports
                    // a final usage chunk that the caller must charge once.
                    events.pop();
                    events.push(ModelStreamEvent::Finish {
                        reason: FinishReason::Stop,
                        usage: Some(crate::types::Usage {
                            prompt_tokens: 1_000_000,
                            completion_tokens: 500_000,
                            total_tokens: 1_500_000,
                            cache_read_tokens: Some(4),
                            cache_write_tokens: Some(6),
                            reasoning_tokens: None,
                            credit_cost: if self
                                .summary_unpriced
                                .load(std::sync::atomic::Ordering::Relaxed)
                            {
                                None
                            } else {
                                Some(0.5)
                            },
                            provider_metadata: None,
                        }),
                    });
                }
                let (tx, rx) = mpsc::channel(events.len());
                for event in events {
                    let _ = tx.try_send(event);
                }
                return Ok(ReceiverStream::new(rx));
            }
            self.system_prompts.lock().push(request.system_prompt);
            self.requests.lock().push(request.messages);
            self.request_times.lock().push(tokio::time::Instant::now());
            let script = self
                .scripts
                .lock()
                .pop_front()
                .expect("test ran out of scripted responses");
            match script {
                Script::Events(events) => {
                    let (tx, rx) = mpsc::channel(events.len().max(1));
                    for event in events {
                        let _ = tx.try_send(event);
                    }
                    drop(tx);
                    Ok(ReceiverStream::new(rx))
                }
                Script::PartialThenStall(events) => {
                    let (tx, rx) = mpsc::channel(events.len().max(1));
                    for event in events {
                        let _ = tx.try_send(event);
                    }
                    tokio::spawn(async move { tx.closed().await });
                    Ok(ReceiverStream::new(rx))
                }
                Script::TimedEvents(events) => {
                    let (tx, rx) = mpsc::channel(events.len().max(1));
                    tokio::spawn(async move {
                        for (delay, event) in events {
                            tokio::select! {
                                _ = tx.closed() => return,
                                _ = tokio::time::sleep(delay) => {}
                            }
                            if tx.send(event).await.is_err() {
                                return;
                            }
                        }
                    });
                    Ok(ReceiverStream::new(rx))
                }
                Script::Fail(error) => Err(anyhow!(error)),
            }
        }

        fn update_thinking(&self, level: &str, _budget: i32) {
            self.thinking_updates.lock().push(level.to_string());
            let mut current = self.thinking_level.lock();
            if current.is_some() {
                *current = Some(level.to_string());
            }
        }
    }

    struct TypedProvider {
        events: parking_lot::Mutex<Option<Vec<ModelStreamEvent>>>,
    }

    #[async_trait::async_trait]
    impl LLMProvider for TypedProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> Result<ReceiverStream<ModelStreamEvent>> {
            let events = self.events.lock().take().unwrap_or_default();
            let (tx, rx) = mpsc::channel(events.len().max(1));
            for event in events {
                let _ = tx.try_send(event);
            }
            drop(tx);
            Ok(ReceiverStream::new(rx))
        }
    }

    fn ev_text(text: &str) -> ModelStreamEvent {
        ModelStreamEvent::TextDelta {
            id: "text".to_string(),
            text: text.to_string(),
        }
    }

    fn ev_stop() -> ModelStreamEvent {
        ModelStreamEvent::Finish {
            reason: FinishReason::Stop,
            usage: None,
        }
    }

    fn ev_repetition() -> ModelStreamEvent {
        ModelStreamEvent::Finish {
            reason: FinishReason::Repetition,
            usage: None,
        }
    }

    fn ev_reasoning(text: &str) -> ModelStreamEvent {
        ModelStreamEvent::ReasoningDelta {
            id: "reasoning".to_string(),
            text: text.to_string(),
        }
    }

    fn ev_usage(prompt: i64, completion: i64, credit_cost: Option<f64>) -> ModelStreamEvent {
        ModelStreamEvent::Usage(crate::types::Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            cache_read_tokens: Some(3),
            cache_write_tokens: Some(2),
            reasoning_tokens: None,
            credit_cost,
            provider_metadata: None,
        })
    }

    fn ev_toolcall_start(index: usize, id: &str, name: &str, args: &str) -> ModelStreamEvent {
        ModelStreamEvent::ToolInputStart {
            index,
            id: id.to_string(),
            name: name.to_string(),
            arguments: Some(serde_json::Value::String(args.to_string())),
            provider_metadata: Default::default(),
        }
    }

    fn ev_toolcall_delta(index: usize, text: &str) -> ModelStreamEvent {
        ModelStreamEvent::ToolInputDelta {
            index,
            id: String::new(),
            delta: text.to_string(),
            snapshot: false,
        }
    }

    fn ev_toolcall_end() -> ModelStreamEvent {
        ModelStreamEvent::ToolInputEnd {
            index: 0,
            id: String::new(),
            name: String::new(),
            arguments: serde_json::Value::Null,
            provider_metadata: Default::default(),
        }
    }

    fn echo_tool() -> AgentTool {
        fn handler(
            args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
            Box::pin(async move { Ok(format!("echo: {args}")) })
        }
        AgentTool {
            def: ToolDef {
                tool_type: "function".to_string(),
                function: crate::types::FunctionDef {
                    name: "echo".to_string(),
                    description: "echo the args".to_string(),
                    parameters: serde_json::json!({}),
                },
            },
            handler,
            guidelines: vec![],
        }
    }

    fn user_messages(text: &str) -> Vec<AgentMessage> {
        vec![AgentMessage::new_user("user", serde_json::json!(text))]
    }

    fn compactable_messages(output_bytes: usize) -> Vec<AgentMessage> {
        let mut messages = vec![
            AgentMessage::new_user("user", serde_json::json!("old request")),
            AgentMessage {
                role: "assistant".into(),
                content: vec![
                    ContentBlock::text("older reply"),
                    ContentBlock::tool_call(
                        "old-read",
                        "read",
                        serde_json::json!({"path":"large.rs"}),
                        Default::default(),
                    ),
                ],
                ..Default::default()
            },
            AgentMessage {
                role: "tool".into(),
                content: vec![ContentBlock::tool_result(
                    "old-read",
                    "x".repeat(output_bytes),
                    false,
                )],
                ..Default::default()
            },
            AgentMessage::new_user("user", serde_json::json!("latest")),
        ];
        for message in &mut messages {
            message.ensure_journal_entry_id();
        }
        messages
    }

    fn noop_on_text(_: String) {}

    /// A model priced per 1M tokens, on the shared `test` provider.
    fn priced_model(id: &str, input: f64, output: f64) -> crate::models::Model {
        crate::models::Model {
            id: id.to_string(),
            name: id.to_string(),
            provider: "test".to_string(),
            api: "chat".to_string(),
            base_url: "https://example.test".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            cost: crate::models::Cost {
                input,
                output,
                cache_read: 0.0,
                cache_write: 0.0,
            },
            ..Default::default()
        }
    }

    fn priced_registry(
        models: Vec<crate::models::Model>,
    ) -> std::sync::Arc<parking_lot::RwLock<crate::models::Registry>> {
        std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                models,
                r#"{"test":{"type":"api_key","key":"key"}}"#,
            ),
        ))
    }

    /// One request that reports usage (with no `credit_cost`, so our price list
    /// is what is billed) and then answers.
    fn usage_script(prompt_tokens: i64, completion_tokens: i64) -> Script {
        Script::Events(vec![
            ModelStreamEvent::Usage(crate::types::Usage {
                prompt_tokens,
                completion_tokens,
                total_tokens: prompt_tokens + completion_tokens,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                credit_cost: None,
                provider_metadata: None,
            }),
            ev_text("answer"),
            ev_stop(),
        ])
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_consumes_typed_tool_state_and_emits_typed_events() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let mut start_metadata = crate::types::ProviderMetadata::new();
        start_metadata.insert("openai".into(), serde_json::json!({"item_id": "fc_1"}));
        let mut end_metadata = crate::types::ProviderMetadata::new();
        end_metadata.insert("openai".into(), serde_json::json!({"item_id": "fc_1_done"}));
        let provider = Arc::new(TypedProvider {
            events: parking_lot::Mutex::new(Some(vec![
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "call_1".into(),
                    name: "lookup".into(),
                    arguments: Some(serde_json::json!("{}")),
                    provider_metadata: start_metadata,
                },
                ModelStreamEvent::ToolInputStart {
                    index: 1,
                    id: "call_2".into(),
                    name: "other".into(),
                    arguments: None,
                    provider_metadata: Default::default(),
                },
                ModelStreamEvent::ToolInputDelta {
                    index: 0,
                    id: "call_1".into(),
                    delta: "{\"q\":\"rust\"}".into(),
                    snapshot: true,
                },
                ModelStreamEvent::ToolInputDelta {
                    index: 1,
                    id: "call_2".into(),
                    delta: "{\"n\":2}".into(),
                    snapshot: false,
                },
                ModelStreamEvent::ToolInputEnd {
                    index: 0,
                    id: "call_1".into(),
                    name: "lookup".into(),
                    arguments: serde_json::json!({"q": "rust"}),
                    provider_metadata: end_metadata,
                },
                ModelStreamEvent::ToolInputEnd {
                    index: 1,
                    id: "call_2".into(),
                    name: "other".into(),
                    arguments: serde_json::json!({"n": 2}),
                    provider_metadata: Default::default(),
                },
                ModelStreamEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: None,
                },
            ])),
        });
        let config = crate::types::AgentConfig {
            stop_condition: Some(Arc::new(|_, _| true)),
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock").with_config(config);
        let projected = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let projected = projected.clone();
                    move |event| projected.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(messages[1].tool_calls().len(), 2);
        assert_eq!(
            messages[1].tool_calls()[0].args,
            serde_json::json!({"q": "rust"})
        );
        assert_eq!(
            messages[1].tool_calls()[0].provider_metadata["openai"]["item_id"],
            "fc_1_done"
        );
        let projected = projected.lock();
        assert!(projected.iter().any(|event| {
            matches!(
                event,
                RunEvent::Model(ModelStreamEvent::ToolInputDelta { snapshot: true, .. })
            )
        }));
    }

    fn noop_on_event(_: RunEvent) {}

    fn record_compaction_event(
        events: &Arc<parking_lot::Mutex<Vec<&'static str>>>,
        event: RunEvent,
    ) {
        match event {
            RunEvent::CompactionStarted { .. } => events.lock().push("compaction_started"),
            RunEvent::CompactionCommitted { .. } => events.lock().push("compaction_committed"),
            RunEvent::CompactionFailed { .. } => events.lock().push("compaction_failed"),
            _ => {}
        }
    }

    /// Install a thread-local tracing subscriber that discards output. The
    /// verbose log macros only evaluate their arguments when a subscriber
    /// enables the callsite — without one, argument lines never execute.
    ///
    /// It also rebuilds the callsite interest cache: `tracing` caches each
    /// callsite's interest **globally** and only rebuilds it when a *global*
    /// default is installed. A thread-local `set_default` therefore inherits the
    /// `Interest::never` cached by whichever test first reached the callsite with
    /// no subscriber — which is what happened here: the `run_verbose_*` tests
    /// took the verbose branches while evaluating none of their fields, and
    /// neither raising the level nor setting `RUST_LOG` changed that.
    fn install_tracing_sink(level: tracing::Level) -> tracing::subscriber::DefaultGuard {
        let guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        tracing::callsite::rebuild_interest_cache();
        guard
    }

    fn tracing_sink() -> tracing::subscriber::DefaultGuard {
        install_tracing_sink(tracing::Level::INFO)
    }

    /// As `tracing_sink`, but at `DEBUG` so the `debug!` sites (generation ended,
    /// truncation) are enabled too.
    fn tracing_sink_at(level: tracing::Level) -> tracing::subscriber::DefaultGuard {
        install_tracing_sink(level)
    }

    /// The scaffolding above is only meaningful if the subscriber really is the
    /// current max level, because a `tracing` callsite evaluates its fields only
    /// when it is. This pins that, so a future change that silently disables the
    /// sink cannot leave the `run_verbose_*` tests looking as if they exercised
    /// the logging code while evaluating none of it.
    #[test]
    fn the_log_sink_really_raises_the_enabled_level() {
        let _tracing = tracing_sink_at(tracing::Level::DEBUG);
        assert!(
            tracing::level_filters::LevelFilter::current() >= tracing::Level::DEBUG,
            "the sink must enable every log level the run loop reports"
        );
    }

    // ── run_streaming_with_messages ─────────────────────────────────────────

    #[tokio::test(flavor = "current_thread")]
    async fn run_rejects_provider_controlled_allocation_indices() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        for event in [
            ModelStreamEvent::ToolInputDelta {
                index: usize::MAX,
                id: "bad-index".into(),
                delta: "{}".into(),
                snapshot: false,
            },
            ModelStreamEvent::ToolInputDelta {
                index: 256,
                id: "bad-index".into(),
                delta: "{}".into(),
                snapshot: true,
            },
        ] {
            let provider = ScriptedProvider::new(vec![Script::Events(vec![event])]);
            let loop_ = Loop::new(provider, "mock");
            let errors = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let captured = errors.clone();
            let (_, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    |_| {},
                    move |event| {
                        if let RunEvent::Model(ModelStreamEvent::Error { message }) = event {
                            captured.lock().push(message);
                        }
                    },
                    None,
                )
                .await
                .unwrap();
            // This API reports stream failures through events and retains the
            // partial transcript; it does not return Err for provider errors.
            assert!(errors
                .lock()
                .iter()
                .any(|message| message.contains("tool index")));
            assert_eq!(messages.len(), 1, "invalid tools must not enter history");
            assert!(loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(
                loop_.stream_truncation.lock().as_ref().unwrap().detected_by,
                "invalid_tool_index"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_streams_simple_text_reply() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("Hello"),
            ev_text(" world"),
            ev_stop(),
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let collected = Arc::new(parking_lot::Mutex::new(String::new()));
        let collected2 = collected.clone();
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                move |chunk| {
                    collected2.lock().push_str(&chunk);
                },
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "Hello world");
        assert_eq!(*collected.lock(), "Hello world");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].text(), "Hello world");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_records_thinking_and_usage() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ModelStreamEvent::ReasoningStart {
                id: "reasoning".into(),
            },
            ModelStreamEvent::ReasoningDelta {
                id: "reasoning".into(),
                text: "deep ".to_string(),
            },
            ModelStreamEvent::ReasoningDelta {
                id: "reasoning".into(),
                text: "thought".to_string(),
            },
            ModelStreamEvent::ReasoningEnd {
                id: "reasoning".into(),
                provider_metadata: Default::default(),
            },
            ev_usage(10, 5, Some(0.25)),
            ev_text("answer"),
            ev_stop(),
        ])]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "answer");
        assert_eq!(messages[1].reasoning_text(), "deep thought");
        assert_eq!(
            loop_
                .cumulative_input_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            10
        );
        assert_eq!(
            loop_
                .cumulative_output_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            5
        );
        assert_eq!(
            loop_
                .cumulative_cache_read_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            3
        );
        assert_eq!(
            loop_
                .cumulative_cache_write_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
        // credit_cost is applied once from the final usage, not per chunk.
        assert!((*loop_.cumulative_cost.lock() - 0.25).abs() < f64::EPSILON);
        assert_eq!(
            loop_
                .last_prompt_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            15
        );
        drop(provider);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_preserves_multiple_reasoning_blocks_and_their_metadata() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let mut first_metadata = crate::types::ProviderMetadata::new();
        first_metadata.insert(
            "anthropic".into(),
            serde_json::json!({"redacted_data": "opaque-1"}),
        );
        let mut second_metadata = crate::types::ProviderMetadata::new();
        second_metadata.insert(
            "anthropic".into(),
            serde_json::json!({"redacted_data": "opaque-2"}),
        );
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ModelStreamEvent::ReasoningStart { id: "r-1".into() },
            ModelStreamEvent::ReasoningEnd {
                id: "r-1".into(),
                provider_metadata: first_metadata,
            },
            ModelStreamEvent::TextStart { id: "t-1".into() },
            ModelStreamEvent::TextDelta {
                id: "t-1".into(),
                text: "middle".into(),
            },
            ModelStreamEvent::TextEnd { id: "t-1".into() },
            ModelStreamEvent::ReasoningStart { id: "r-2".into() },
            ModelStreamEvent::ReasoningEnd {
                id: "r-2".into(),
                provider_metadata: second_metadata,
            },
            ev_stop(),
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        let reasoning: Vec<_> = messages[1]
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Reasoning {
                    provider_metadata, ..
                } => Some(provider_metadata),
                _ => None,
            })
            .collect();
        assert_eq!(reasoning.len(), 2);
        assert_eq!(reasoning[0]["anthropic"]["redacted_data"], "opaque-1");
        assert_eq!(reasoning[1]["anthropic"]["redacted_data"], "opaque-2");
        assert!(matches!(
            messages[1].content[0],
            ContentBlock::Reasoning { .. }
        ));
        assert!(matches!(messages[1].content[1], ContentBlock::Text { .. }));
        assert!(matches!(
            messages[1].content[2],
            ContentBlock::Reasoning { .. }
        ));
    }

    #[test]
    fn assistant_content_keeps_interleaved_reasoning_and_tool_order() {
        let reasoning = vec![
            AccumulatedReasoningBlock {
                id: "r-1".into(),
                text: "first".into(),
                ..Default::default()
            },
            AccumulatedReasoningBlock {
                id: "r-2".into(),
                text: "second".into(),
                ..Default::default()
            },
        ];
        let tools = vec![
            AgentToolCall {
                id: "tool-1".into(),
                name: "first_tool".into(),
                args: serde_json::json!({}),
                provider_metadata: Default::default(),
            },
            AgentToolCall {
                id: "tool-2".into(),
                name: "second_tool".into(),
                args: serde_json::json!({}),
                provider_metadata: Default::default(),
            },
        ];
        let order = vec![
            AssistantBlockOrder::Reasoning("r-1".into()),
            AssistantBlockOrder::Tool(0),
            AssistantBlockOrder::Reasoning("r-2".into()),
            AssistantBlockOrder::Tool(1),
        ];

        let content = assemble_assistant_content(&order, &reasoning, &[], &tools);
        assert!(matches!(content[0], ContentBlock::Reasoning { .. }));
        assert!(matches!(
            &content[1],
            ContentBlock::ToolCall { id, .. } if id == "tool-1"
        ));
        assert!(matches!(content[2], ContentBlock::Reasoning { .. }));
        assert!(matches!(
            &content[3],
            ContentBlock::ToolCall { id, .. } if id == "tool-2"
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_estimates_cost_when_credit_cost_absent() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // A non-Future model: the usage carries no credit_cost, but the catalog
        // has a price, so the run loop accumulates a token×price estimate
        // instead of silently dropping the request's cost (mixed-model bug).
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ModelStreamEvent::Usage(crate::types::Usage {
                prompt_tokens: 1_000_000,
                completion_tokens: 1_000_000,
                total_tokens: 2_000_000,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                credit_cost: None,
                provider_metadata: None,
            }),
            ev_text("answer"),
            ev_stop(),
        ])]);
        let mut loop_ = Loop::new(provider.clone(), "deepseek-chat");
        loop_.model_ref = "deepseek/deepseek-chat".to_string();
        loop_.model_registry = Some(std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![crate::models::Model {
                    id: "deepseek-chat".to_string(),
                    name: "DeepSeek Chat".to_string(),
                    provider: "deepseek".to_string(),
                    api: "chat".to_string(),
                    base_url: "https://api.deepseek.com".to_string(),
                    input: vec!["text".to_string()],
                    output: vec!["text".to_string()],
                    cost: crate::models::Cost {
                        input: 1.0,
                        output: 2.0,
                        cache_read: 0.0,
                        cache_write: 0.0,
                    },
                    ..Default::default()
                }],
                r#"{"deepseek":{"type":"api_key","key":"key"}}"#,
            ),
        )));
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        // 1M input × 1.0 + 1M output × 2.0 = 3.0.
        assert!((*loop_.cumulative_cost.lock() - 3.0).abs() < 1e-9);
        // Same request, split by category so clients can show where it went.
        let split = *loop_.cumulative_cost_split.lock();
        assert!((split.input - 1.0).abs() < 1e-9, "{split:?}");
        assert!((split.output - 2.0).abs() < 1e-9, "{split:?}");
        assert_eq!(split.cache_read, 0.0);
        assert_eq!(split.cache_write, 0.0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_split_bills_each_request_at_its_own_models_rates() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // A conversation that switches models mid-session: the first request runs
        // on a cheap model, the second on one priced 100× higher. Each request's
        // tokens belong to the rates in force when it ran, so the split is the
        // sum of the two — not the session's totals re-priced at whatever model
        // happens to be current, which would bill the cheap request's million
        // tokens at the expensive model's rate.
        let registry = priced_registry(vec![
            priced_model("cheap", 1.0, 0.0),
            priced_model("pricey", 100.0, 0.0),
        ]);

        let mut first = Loop::new(
            ScriptedProvider::new(vec![usage_script(1_000_000, 0)]),
            "cheap",
        );
        first.model_ref = "test/cheap".to_string();
        first.model_registry = Some(registry.clone());
        first
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        // A second run on another model rebuilds the loop but keeps pointing at
        // the session's shared counters, exactly as swap_token_counters_into_loop
        // does when a session's model changes.
        let mut second = Loop::new(
            ScriptedProvider::new(vec![usage_script(1_000_000, 0)]),
            "pricey",
        );
        second.model_ref = "test/pricey".to_string();
        second.model_registry = Some(registry);
        second.cumulative_cost_split = first.cumulative_cost_split.clone();
        second.cumulative_cost = first.cumulative_cost.clone();
        second
            .run_streaming_with_messages(
                user_messages("again"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        let split = *first.cumulative_cost_split.lock();
        // 1M at 1.0 + 1M at 100.0.
        assert!((split.input - 101.0).abs() < 1e-9, "{split:?}");
        assert!((*first.cumulative_cost.lock() - 101.0).abs() < 1e-9);
        // What the old derived-from-totals split would have produced.
        assert!(
            (split.input - 200.0).abs() > 1.0,
            "every request must stay at its own model's rates: {split:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_executes_tool_then_answers() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "call-1", "echo", "{\"text\":\"hi\""),
                ev_toolcall_delta(0, ", \"more\":1}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let mut loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        loop_.verbose = true; // exercise the verbose logging arms
                              // Sink subscriber so the verbose tracing regions are evaluated.
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let tool_events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            model: "mock".to_string(),
            system_prompt: "sys".to_string(),
            save_callback: Some({
                let saved = saved.clone();
                Arc::new(move |m: &mut AgentMessage| saved.lock().push(m.role.clone()))
            }),
            ..Default::default()
        };
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("go"),
                &ctx,
                noop_on_text,
                {
                    let tool_events = tool_events.clone();
                    move |event| match event {
                        RunEvent::ToolExecutionStarted { .. } => {
                            tool_events.lock().push("tool_start")
                        }
                        RunEvent::ToolExecutionFinished { .. } => {
                            tool_events.lock().push("tool_end")
                        }
                        _ => {}
                    }
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        // user, assistant(tool_calls), tool result, assistant(text)
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1].tool_calls().len(), 1);
        assert_eq!(messages[1].tool_calls()[0].name, "echo");
        assert_eq!(messages[2].role, "tool");
        assert!(messages[2].text().contains("echo:"));
        let tool_events = tool_events.lock().clone();
        assert!(tool_events.contains(&"tool_start"));
        assert!(tool_events.contains(&"tool_end"));
        // save_callback fired for assistant + tool messages.
        assert!(saved.lock().len() >= 2);
    }

    #[tokio::test]
    async fn view_image_attaches_only_for_the_next_request_and_not_transcript() {
        crate::test_support::ensure_fd_headroom();
        let dir = crate::test_support::unique_temp_path("run-loop-view-image");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        image::RgbImage::from_pixel(12, 8, image::Rgb([20, 40, 60]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let args = serde_json::json!({"path": path.to_string_lossy()}).to_string();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "view-1", "view_image", &args),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![
                ev_toolcall_start(0, "echo-1", "echo", "{\"text\":\"again\"}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let requests = provider.clone();
        let loop_ = Loop::new(provider, "mock").with_tools(vec![
            crate::tools::view_image::view_image_tool(),
            echo_tool(),
        ]);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("look at the screenshot"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();

        let requests = requests.requests.lock();
        assert_eq!(requests.len(), 3);
        let second = requests[1].last().expect("attached image message");
        assert_eq!(second.role, "user");
        assert!(second.text().contains(path.to_string_lossy().as_ref()));
        let image = second
            .content
            .iter()
            .find_map(|block| match block {
                ContentBlock::Image { image_url } => image_url.url.clone(),
                _ => None,
            })
            .expect("image block attached to the next request");
        assert!(image.starts_with("data:image/png;base64,"), "{image:.40}");
        // The following tool turn replaces the attachment: it is not re-sent.
        let third = requests[2].last().expect("third request");
        assert!(third
            .content
            .iter()
            .all(|block| !matches!(block, ContentBlock::Image { .. })));
        drop(requests);
        // The durable transcript only has user, assistant call, tool result,
        // assistant call, tool result, assistant answer — no synthetic image.
        assert_eq!(messages.len(), 6);
        assert!(messages.iter().all(|message| message
            .metadata
            .as_ref()
            .and_then(|m| m.get("viewImage"))
            .is_none()));
        assert!(messages.iter().all(|message| message
            .content
            .iter()
            .all(|block| !matches!(block, ContentBlock::Image { .. }))));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A tool whose handler always fails, for the recorded-failure branch of
    /// the tool loop.
    fn failing_tool() -> AgentTool {
        fn handler(
            _args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
            Box::pin(async move { Err(anyhow::anyhow!("no such file: missing.rs")) })
        }
        AgentTool {
            def: ToolDef {
                tool_type: "function".to_string(),
                function: crate::types::FunctionDef {
                    name: "read".to_string(),
                    description: "read a file".to_string(),
                    parameters: serde_json::json!({}),
                },
            },
            handler,
            guidelines: vec![],
        }
    }

    /// A `shell` tool whose result depends on the command: grep reports a
    /// soft-fail `exit 1`, anything else a hard `exit 101`.
    fn shell_outcome_tool() -> AgentTool {
        fn handler(
            args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
            Box::pin(async move {
                let command = args["command"].as_str().unwrap_or_default();
                if command.starts_with("grep") {
                    Ok("no matches\n[exit: 1]".to_string())
                } else {
                    Ok("error[E0308]: mismatched types\n[exit: 101]".to_string())
                }
            })
        }
        AgentTool {
            def: ToolDef {
                tool_type: "function".to_string(),
                function: crate::types::FunctionDef {
                    name: "shell".to_string(),
                    description: "run a command".to_string(),
                    parameters: serde_json::json!({}),
                },
            },
            handler,
            guidelines: vec![],
        }
    }

    /// `is_error` flags of every `tool_result` block, in message order.
    fn tool_result_flags(messages: &[AgentMessage]) -> Vec<bool> {
        messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|block| match block {
                ContentBlock::ToolResult { is_error, .. } => Some(*is_error),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_records_failing_tool_result_is_error() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "call-1", "read", "{\"path\":\"missing.rs\"}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let requests = provider.clone();
        let loop_ = Loop::new(provider, "mock").with_tools(vec![failing_tool()]);
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            on_tool_result: Some({
                let saved = saved.clone();
                Arc::new(move |message: &mut AgentMessage| saved.lock().push(message.clone()))
            }),
            ..Default::default()
        };
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("go"),
                &ctx,
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        // The transcript records the failure...
        assert_eq!(tool_result_flags(&messages), vec![true]);
        assert!(messages[2].text().contains("Error: no such file"));
        // ...the next model request carries it as an error...
        let second_request = requests.requests.lock()[1].clone();
        assert_eq!(tool_result_flags(&second_request), vec![true]);
        // ...and the persisted block keeps it (the store's canonical shape).
        let saved = saved.lock();
        let tool_message = saved
            .iter()
            .find(|message| message.role == "tool")
            .expect("tool result persisted");
        let entry = crate::session::agent_message_to_entry(tool_message);
        let content = entry.content.unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[0]["is_error"], serde_json::json!(true));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_records_soft_fail_and_nonzero_shell_exit_is_error() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(
                    0,
                    "call-1",
                    "shell",
                    "{\"command\":\"grep -r pattern src\"}",
                ),
                ev_toolcall_start(1, "call-2", "shell", "{\"command\":\"cargo build\"}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![shell_outcome_tool()]);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("go"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        // Bare grep's exit 1 is its normal no-match signal; the cargo failure
        // is a real one. Same shell tool, different verdicts.
        assert_eq!(tool_result_flags(&messages), vec![false, true]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_rejects_assistant_last_message() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![]);
        let loop_ = Loop::new(provider, "mock");
        let mut messages = user_messages("hi");
        messages.push(AgentMessage {
            role: "assistant".to_string(),
            content: vec![ContentBlock::text("stale")],
            ..Default::default()
        });
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("conversation ended with an assistant message"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_respects_max_turns() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![
                ev_toolcall_start(0, "c2", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
        ]);
        let config = crate::types::AgentConfig {
            max_turns: 1,
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        let result = loop_
            .run_streaming_with_messages(
                user_messages("loop forever"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("turn limit"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_with_zero_max_turns_is_unlimited() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // `max_turns = 0` (also the absent-setting default) means unlimited.
        // Run well past the 50 the startup path used to hard-code, so a
        // reintroduced floor fails here instead of only in production.
        const ROUNDS: usize = 55;
        let mut scripts: Vec<_> = (0..ROUNDS)
            .map(|i| {
                Script::Events(vec![
                    ev_toolcall_start(0, &format!("c{i}"), "echo", "{}"),
                    ev_toolcall_end(),
                    ev_stop(),
                ])
            })
            .collect();
        scripts.push(Script::Events(vec![ev_text("done"), ev_stop()]));
        let provider = ScriptedProvider::new(scripts);
        let loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(crate::types::AgentConfig {
                max_turns: 0,
                ..Default::default()
            });
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("loop"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        // user + (assistant tool_calls + tool result) per round + final assistant
        assert_eq!(messages.len(), 2 + ROUNDS * 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_returns_early_when_interrupt_flag_set() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![]);
        let loop_ = Loop::new(provider, "mock");
        loop_
            .interrupt_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "");
        assert_eq!(messages.len(), 1, "no assistant reply was produced");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_handles_stream_error_event() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("partial"),
            ModelStreamEvent::Error {
                message: "upstream exploded".to_string(),
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            save_callback: Some({
                let saved = saved.clone();
                Arc::new(move |m: &mut AgentMessage| saved.lock().push(m.role.clone()))
            }),
            ..Default::default()
        };
        let (text, messages) = loop_
            .run_streaming_with_messages(user_messages("hi"), &ctx, noop_on_text, |_| {}, None)
            .await
            .unwrap();
        assert_eq!(text, "");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text(), "partial");
        assert!(!saved.lock().is_empty(), "partial reply persisted");
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            loop_
                .stream_truncation
                .lock()
                .clone()
                .map(|truncation| truncation.detected_by),
            Some("model_response_error".to_string())
        );
    }

    fn ev_disconnect() -> ModelStreamEvent {
        ModelStreamEvent::Error {
            message: format!("{} connection reset", crate::llm::UPSTREAM_DISCONNECTED),
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_succeeds_on_fifth_retry_without_consuming_turns() {
        let mut scripts: Vec<_> = (0..5)
            .map(|_| Script::Events(vec![ev_text("part "), ev_disconnect()]))
            .collect();
        scripts.push(Script::Events(vec![ev_text("done"), ev_stop()]));
        let provider = ScriptedProvider::new(scripts);
        let loop_ = Loop::new(provider.clone(), "mock").with_config(crate::types::AgentConfig {
            max_turns: 1,
            ..Default::default()
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext {
                    save_callback: Some({
                        let saved = saved.clone();
                        Arc::new(move |message| saved.lock().push(message.clone()))
                    }),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "part part part part part done");
        assert_eq!(messages.len(), 7);
        assert_eq!(saved.lock().len(), 6);
        let requests = provider.requests.lock();
        assert_eq!(requests.len(), 6, "initial request plus five retries");
        for (attempt, request) in requests.iter().enumerate() {
            assert_eq!(request.len(), attempt + 1 + usize::from(attempt > 0));
            assert!(request
                .iter()
                .skip(1)
                .take(attempt)
                .all(|message| message.text() == "part "));
            assert_eq!(request.last().unwrap().role, "user");
        }
        let times = provider.request_times.lock();
        let delays: Vec<_> = times
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).as_secs())
            .collect();
        assert_eq!(delays, vec![2, 4, 8, 16, 32]);
        let lifecycle: Vec<_> = events
            .lock()
            .iter()
            .filter_map(|event| match event {
                RunEvent::StreamRetry {
                    attempt,
                    max_retries,
                    delay_ms,
                } => Some(format!("retry:{attempt}/{max_retries}:{delay_ms}")),
                RunEvent::StreamResumed => Some("resumed".into()),
                _ => None,
            })
            .collect();
        let expected: Vec<_> = (1..=5)
            .flat_map(|attempt| {
                [
                    format!("retry:{attempt}/5:{}", 2000_u64 << (attempt - 1)),
                    "resumed".into(),
                ]
            })
            .collect();
        assert_eq!(lifecycle, expected);
        {
            let events = events.lock();
            for (index, event) in events.iter().enumerate() {
                if matches!(event, RunEvent::StreamResumed) {
                    assert!(matches!(
                        events[index + 1],
                        RunEvent::Model(ModelStreamEvent::TextDelta { .. })
                    ));
                }
            }
        }
        assert!(!events
            .lock()
            .iter()
            .any(|event| matches!(event, RunEvent::Model(ModelStreamEvent::Error { .. }))));
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(loop_.stream_truncation.lock().is_none());
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_does_not_resume_on_usage_or_eof_cleanup() {
        let scripts = (0..6)
            .map(|_| {
                Script::Events(vec![
                    ModelStreamEvent::Usage(Default::default()),
                    ModelStreamEvent::ReasoningEnd {
                        id: "r".into(),
                        provider_metadata: Default::default(),
                    },
                    ev_disconnect(),
                ])
            })
            .collect();
        let loop_ = Loop::new(ScriptedProvider::new(scripts), "mock");
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();
        let events = events.lock();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, RunEvent::StreamRetry { .. }))
                .count(),
            5
        );
        assert!(!events.iter().any(|e| matches!(e, RunEvent::StreamResumed)));
        assert!(matches!(
            events.last(),
            Some(RunEvent::Model(ModelStreamEvent::Error { .. }))
        ));
    }

    /// One close per reasoning display, however the stream ended.
    ///
    /// A stream that runs out before its terminal frame is closed by the
    /// provider layer (`finish_stream`), and the retry then used to close the
    /// same display again. The duplicate reaches the journal as a *new* block
    /// at offset zero under an identity (`{message}:thinking:{block_id}`) that
    /// already holds the first attempt's bytes, so the durable journal refuses
    /// the batch — and, because that refusal is not a per-event one, it takes
    /// the session's journal health with it and every remote replay of the
    /// conversation with it.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_closes_a_reasoning_display_once() {
        let started = || ModelStreamEvent::ReasoningStart {
            id: "reasoning".to_string(),
        };
        let delta = |text: &str| ModelStreamEvent::ReasoningDelta {
            id: "reasoning".to_string(),
            text: text.to_string(),
        };
        let closed = || ModelStreamEvent::ReasoningEnd {
            id: "reasoning".to_string(),
            provider_metadata: Default::default(),
        };
        let provider = ScriptedProvider::new(vec![
            // The provider layer already closed this display before the
            // disconnect surfaced, so the retry owns no close.
            Script::Events(vec![started(), delta("first"), closed(), ev_disconnect()]),
            // This one is still open: the retry is its only closer.
            Script::Events(vec![started(), delta("second"), ev_disconnect()]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock");
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();
        let events = events.lock();
        let closes = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    RunEvent::Model(ModelStreamEvent::ReasoningEnd { id, .. })
                        if id == "reasoning"
                )
            })
            .count();
        assert_eq!(closes, 2, "one close per display: {events:?}");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_exhaustion_is_bounded_for_disconnects_and_bare_eof() {
        for explicit_error in [true, false] {
            let scripts = (0..6)
                .map(|_| {
                    let mut events = vec![ev_text("part")];
                    if explicit_error {
                        events.push(ev_disconnect());
                    }
                    Script::Events(events)
                })
                .collect();
            let provider = ScriptedProvider::new(scripts);
            let loop_ = Loop::new(provider.clone(), "mock");
            let errors = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let (_, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    {
                        let errors = errors.clone();
                        move |event| {
                            if let RunEvent::Model(ModelStreamEvent::Error { message }) = event {
                                errors.lock().push(message);
                            }
                        }
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(provider.requests.lock().len(), 6);
            assert_eq!(messages.len(), 7, "all partial replies survive exhaustion");
            assert_eq!(errors.lock().len(), usize::from(explicit_error));
            assert!(loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(
                loop_.stream_truncation.lock().as_ref().unwrap().detected_by,
                if explicit_error {
                    "upstream_disconnected"
                } else {
                    "eof_no_terminal"
                }
            );
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_preserves_executed_tools_and_skips_interrupted_calls() {
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "executed", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            // Even syntactically complete arguments must not be executed until
            // the provider finishes this response successfully.
            Script::Events(vec![
                ev_toolcall_start(0, "skipped", "echo", "{}"),
                ev_toolcall_end(),
                ev_disconnect(),
            ]),
            Script::Events(vec![
                ev_toolcall_start(0, "retried", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock").with_tools(vec![echo_tool()]);
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        let requests = provider.requests.lock();
        assert_eq!(requests.len(), 4);
        let history = &requests[2];
        assert_eq!(history.iter().filter(|m| m.role == "tool").count(), 2);
        assert!(history[2].text().contains("echo:"));
        assert!(history[4]
            .text()
            .contains("not executed due to connection interruption"));
        // The cancelled call's placeholder is marked as an error, so history
        // projections do not render it as a completed write/read.
        assert_eq!(tool_result_flags(history), vec![false, true]);
        let events = events.lock();
        let executed: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                RunEvent::ToolExecutionStarted { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(executed, vec!["executed", "retried"]);
        assert!(events.iter().any(|event| matches!(event,
            RunEvent::ToolExecutionFinished { id, error: Some(_), .. } if id == "skipped")));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_budget_resets_only_after_a_successful_model_step() {
        let mut scripts: Vec<_> = (0..5)
            .map(|_| Script::Events(vec![ev_disconnect()]))
            .collect();
        scripts.push(Script::Events(vec![
            ev_toolcall_start(0, "call", "echo", "{}"),
            ev_toolcall_end(),
            ev_stop(),
        ]));
        scripts.extend((0..5).map(|_| Script::Events(vec![ev_disconnect()])));
        scripts.push(Script::Events(vec![ev_text("done"), ev_stop()]));
        let provider = ScriptedProvider::new(scripts);
        let loop_ = Loop::new(provider.clone(), "mock").with_tools(vec![echo_tool()]);
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        assert_eq!(provider.requests.lock().len(), 12);
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_backoff_can_be_cancelled_by_channel_or_flag() {
        for use_channel in [true, false] {
            let provider = ScriptedProvider::new(vec![Script::Events(vec![
                ev_text("partial"),
                ev_disconnect(),
            ])]);
            let loop_ = Loop::new(provider.clone(), "mock");
            let flag = loop_.interrupt_flag.clone();
            let (tx, rx) = mpsc::channel(1);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                if use_channel {
                    tx.send(()).await.unwrap();
                } else {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
            let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let start = tokio::time::Instant::now();
            let (_, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    {
                        let events = events.clone();
                        move |event| events.lock().push(event)
                    },
                    if use_channel { Some(rx) } else { None },
                )
                .await
                .unwrap();
            assert!(start.elapsed() < Duration::from_secs(2));
            assert_eq!(provider.requests.lock().len(), 1);
            assert_eq!(messages[1].text(), "partial");
            assert!(matches!(
                events.lock().last(),
                Some(RunEvent::StreamRetry { attempt: 1, .. })
            ));
            assert!(!events
                .lock()
                .iter()
                .any(|event| matches!(event, RunEvent::StreamResumed)));
            assert!(!loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst));
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_keeps_reported_cost_from_interrupted_attempts() {
        let usage = |cost| {
            ModelStreamEvent::Usage(crate::types::Usage {
                credit_cost: Some(cost),
                ..Default::default()
            })
        };
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![usage(1.0), usage(2.0), ev_disconnect()]),
            Script::Events(vec![ev_text("done"), usage(0.5), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock");
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(*loop_.cumulative_cost.lock(), 2.5);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_retry_honors_disabled_auto_retry() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_disconnect()])]);
        let loop_ = Loop::new(provider.clone(), "mock").with_config(crate::types::AgentConfig {
            max_retries: 0,
            ..Default::default()
        });
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(provider.requests.lock().len(), 1);
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    /// The idle timeout is its own category, not the generic request timeout:
    /// a run that stalled with no bytes for the idle budget is what the client
    /// continues once the automatic idle retry (or its budget) is spent, while
    /// a whole-request timeout means the upstream never answered at all. The
    /// two arrive through the same `[RESPONSE_TIMEOUT]` prefix, so the narrower
    /// one has to be matched first — the sibling test above is its control
    /// (`request_timeout` for the bare prefix).
    #[tokio::test(flavor = "current_thread")]
    async fn an_idle_timeout_is_categorised_separately_from_a_request_timeout() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("prefix"),
            ModelStreamEvent::Error {
                message: "[RESPONSE_TIMEOUT] idle_timeout 120s elapsed without a byte".to_string(),
            },
        ])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.config.max_retries = 0;
        loop_.verbose = true;
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .expect("an idle timeout ends the run with a partial answer");
        assert!(text.is_empty());
        assert!(messages.last().unwrap().text().contains("prefix"));
        let truncation = loop_
            .stream_truncation
            .lock()
            .clone()
            .expect("the truncated run records why");
        assert_eq!(
            truncation.detected_by, "idle_timeout",
            "an idle stall must not be reported as a request timeout"
        );
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn idle_timeout_retries_once_with_partial_output() {
        let idle_error = "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for 300 seconds; \
            kind=content_idle, chunks=176, bytes=77206, frames=174, elapsed_ms=316088";
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("prefix"),
                ModelStreamEvent::Error {
                    message: idle_error.to_string(),
                },
            ]),
            Script::Events(vec![ev_text(" done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(provider.requests.lock().len(), 2, "one automatic retry");
        assert_eq!(text, "prefix done");
        // The partial reply from the stalled attempt is preserved in history;
        // the retry appends its own output instead of dropping it.
        assert!(messages
            .iter()
            .any(|message| message.role == "assistant" && message.text().contains("prefix")));
        assert!(messages.last().unwrap().text().contains("done"));
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(loop_.stream_truncation.lock().is_none());
        assert!(events
            .lock()
            .iter()
            .any(|event| matches!(event, RunEvent::StreamRetry { attempt: 1, .. })));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn idle_timeout_is_retried_at_most_once_per_step() {
        let idle = || {
            Script::Events(vec![
                ev_text("piece"),
                ModelStreamEvent::Error {
                    message:
                        "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for 300 seconds"
                            .to_string(),
                },
            ])
        };
        let provider = ScriptedProvider::new(vec![idle(), idle()]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            provider.requests.lock().len(),
            2,
            "one automatic idle retry, then stop"
        );
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            loop_
                .stream_truncation
                .lock()
                .clone()
                .map(|truncation| truncation.detected_by),
            Some("idle_timeout".to_string())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_marks_truncated_stop_as_incomplete() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("cut off"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Incomplete,
                usage: None,
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "cut off");
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        // Truncation context captured: detected via an explicit incomplete
        // finish, zero turns/tools progressed past the first stream.
        let trunc = loop_.stream_truncation.lock().clone().expect("truncation");
        assert_eq!(trunc.detected_by, "finish_incomplete");
        assert_eq!(trunc.tool_calls_so_far, 0);
        assert_eq!(trunc.output_len, "cut off".len());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminal_reasons_preserve_partial_content_and_diagnostic_category() {
        for (reason, expected) in [
            (FinishReason::Stop, None),
            (FinishReason::Refusal, None),
            (FinishReason::Length, Some("[OUTPUT_LIMIT]")),
            (FinishReason::ContentFilter, Some("[MODEL_CONTENT_FILTER]")),
            (FinishReason::Cancelled, Some("[PROVIDER_CANCELLED]")),
            (FinishReason::Paused, Some("[MODEL_PAUSED]")),
            (FinishReason::Incomplete, Some("[RESPONSE_UNCONFIRMED]")),
            (FinishReason::Repetition, Some("[RESPONSE_UNCONFIRMED]")),
            (
                FinishReason::Unknown("new_reason".into()),
                Some("[RESPONSE_UNCONFIRMED]"),
            ),
        ] {
            let provider = ScriptedProvider::new(vec![Script::Events(vec![
                ev_text("synthetic partial"),
                ModelStreamEvent::Finish {
                    reason,
                    usage: None,
                },
            ])]);
            let mut loop_ = Loop::new(provider, "mock");
            // Automatic continuation is a separate behaviour with its own
            // tests; this table is about how a terminal reason is classified,
            // so a spent output budget must end the run on its first attempt
            // rather than being continued.
            loop_.config.max_retries = 0;
            let (_, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    noop_on_event,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(messages.last().unwrap().text(), "synthetic partial");
            assert_eq!(
                loop_
                    .stream_incomplete
                    .load(std::sync::atomic::Ordering::SeqCst),
                expected.is_some()
            );
            if let Some(code) = expected {
                assert!(loop_
                    .stream_truncation
                    .lock()
                    .as_ref()
                    .unwrap()
                    .error_message()
                    .starts_with(code));
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_replies_end_incomplete_and_a_reasoning_only_one_is_retried() {
        // A `stop` carrying no answer is not a completed reply. A step that
        // spent the turn thinking is retried once with thinking off, because
        // the same request tends to think and stop again. A step with no
        // thought at all has nothing to retry and is reported as incomplete
        // straight away.
        let loop_ = Loop::new(
            ScriptedProvider::new(vec![Script::Events(vec![ev_stop()])]),
            "mock",
        );
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(text.is_empty());
        assert_eq!(messages.len(), 1, "no empty assistant turn is kept");
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        let truncation = loop_.stream_truncation.lock().clone().unwrap();
        assert_eq!(truncation.detected_by, "empty_answer");
        assert!(truncation
            .error_message()
            .starts_with("[RESPONSE_UNCONFIRMED]"));

        // Reasoning only, answered on the retry: the second request carries the
        // "you stopped without an answer" instruction, and the thought itself
        // is not replayed (a reasoning-only assistant turn is rejected
        // upstream).
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ReasoningDelta {
                    id: "r".into(),
                    text: "synthetic draft".into(),
                },
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("the answer"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "the answer");
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(loop_.stream_truncation.lock().is_none());
        assert_eq!(messages.last().unwrap().text(), "the answer");
        // Scoped so the guard is not held across the next scenario's await.
        {
            let requests = provider.requests.lock();
            assert_eq!(requests.len(), 2, "exactly one retry");
            let retry = &requests[1];
            assert!(retry
                .last()
                .expect("retry instruction")
                .text()
                .contains("ended without an answer"));
            assert!(
                !retry
                    .iter()
                    .any(|message| message.text().contains("synthetic draft")),
                "a reasoning-only assistant message must not be replayed"
            );
        }

        // Reasoning only, twice: the retry budget is one step, and the run is
        // still reported as incomplete. The thought that was streamed stays in
        // the recorded history so the transcript is not blank.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ReasoningDelta {
                    id: "r".into(),
                    text: "first thought".into(),
                },
                ev_stop(),
            ]),
            Script::Events(vec![
                ModelStreamEvent::ReasoningDelta {
                    id: "r".into(),
                    text: "second thought".into(),
                },
                ev_stop(),
            ]),
        ]);
        let loop_ = Loop::new(provider, "mock");
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(text.is_empty());
        assert_eq!(messages.last().unwrap().reasoning_text(), "second thought");
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            loop_.stream_truncation.lock().as_ref().unwrap().detected_by,
            "empty_answer"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn truncation_context_records_tool_progress() {
        // A stream that produced a tool call before being cut off records the
        // progress, distinguishing "cut off mid-work" from "silent at once".
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("working"),
            ev_toolcall_start(0, "call_1", "echo", "{}"),
            ev_toolcall_end(),
            ModelStreamEvent::Finish {
                reason: FinishReason::Incomplete,
                usage: None,
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        let trunc = loop_.stream_truncation.lock().clone().expect("truncation");
        assert_eq!(trunc.detected_by, "finish_incomplete");
        assert_eq!(trunc.tool_calls_so_far, 1);
        assert_eq!(trunc.output_len, "working".len());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn repetition_cut_without_output_is_retried_twice_then_ends_the_run() {
        // A gateway repetition guard cut the model while it was still thinking:
        // no text and no tool call, so the same request is worth sending again.
        // Three cuts in a row spend the allowance and the run ends as before.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![ev_reasoning("looping draft"), ev_repetition()]),
            Script::Events(vec![ev_repetition()]),
            Script::Events(vec![ev_repetition()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert!(text.is_empty());
        // One request plus the bounded two retries — not one more.
        assert_eq!(provider.requests.lock().len(), 3);
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        let trunc = loop_.stream_truncation.lock().clone().expect("truncation");
        // The reason keeps its own category instead of degrading to an
        // unconfirmed/unknown one.
        assert_eq!(trunc.detected_by, "provider_repetition");
        assert_eq!(trunc.output_len, 0);
        assert_eq!(trunc.tool_calls_so_far, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn repetition_cut_recovers_on_the_retry_without_consuming_a_turn() {
        // Two cuts, then a normal answer: the run finishes inside the same turn
        // even though `max_turns` allows only one.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![ev_repetition()]),
            Script::Events(vec![ev_repetition()]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock").with_config(crate::types::AgentConfig {
            max_turns: 1,
            ..Default::default()
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        assert_eq!(provider.requests.lock().len(), 3);
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(loop_.stream_truncation.lock().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn repetition_cut_after_visible_output_is_never_retried() {
        // Visible text is the user's to judge: re-sending the request would
        // silently regenerate it. The run ends at the cut, as before.
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("synthetic partial"),
            ev_repetition(),
        ])]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "synthetic partial");
        assert_eq!(provider.requests.lock().len(), 1);
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        let trunc = loop_.stream_truncation.lock().clone().expect("truncation");
        assert_eq!(trunc.detected_by, "provider_repetition");
        assert_eq!(trunc.output_len, "synthetic partial".len());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn repetition_cut_with_a_tool_call_is_never_retried() {
        // A tool call may already have side effects once its arguments are
        // complete, so its presence also rules the retry out.
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_toolcall_start(0, "call_1", "echo", "{}"),
            ev_toolcall_end(),
            ev_repetition(),
        ])]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(provider.requests.lock().len(), 1);
        let trunc = loop_.stream_truncation.lock().clone().expect("truncation");
        assert_eq!(trunc.detected_by, "provider_repetition");
        assert_eq!(trunc.tool_calls_so_far, 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_marks_length_stop_as_incomplete() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // Two attempts: the first spends the output budget, the continuation
        // spends it too, and only then does the run end as `incomplete`.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("cut off at max tokens"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![
                ev_text(" and then cut off again"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![
                ev_text(" a third time"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
        ]);
        let loop_ = Loop::new(provider, "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        // Every continuation's text is preserved: the cut never loses what was
        // already written.
        assert_eq!(
            text,
            "cut off at max tokens and then cut off again a third time"
        );
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            loop_
                .stream_truncation
                .lock()
                .clone()
                .map(|truncation| truncation.detected_by),
            Some("finish_length".to_string())
        );
    }

    /// One `output_stream_continuing` signal: (attempt, max).
    type ContinuingSignals = std::sync::Arc<parking_lot::Mutex<Vec<(usize, usize)>>>;

    /// The `output_stream_continuing` signals a run emitted, in order.
    fn output_continuing_events(seen: &ContinuingSignals) -> Vec<(usize, usize)> {
        seen.lock().clone()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spent_output_budget_continues_the_same_run() {
        // The reply is cut mid-sentence. The run must not hand the user a
        // "继续" button: it asks the model to keep going, inside this run.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("PARTIAL-PREFIX: batch 3 of 7"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![ev_text("PARTIAL-SUFFIX: batch 7 of 7"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                move |event| {
                    if let RunEvent::OutputStreamContinuing {
                        attempt,
                        max_continuations,
                    } = event
                    {
                        sink.lock().push((attempt, max_continuations));
                    }
                },
                None,
            )
            .await
            .unwrap();

        // Both halves of the answer survive, in order.
        assert_eq!(
            text,
            "PARTIAL-PREFIX: batch 3 of 7PARTIAL-SUFFIX: batch 7 of 7"
        );
        assert!(
            messages
                .iter()
                .any(|message| message.text().contains("PARTIAL-SUFFIX")),
            "the continuation's text is part of the conversation, not just the return value"
        );

        // Exactly one continuation, announced once, and no level was touched:
        // this attempt had visible output, so repeating it is plausible.
        assert_eq!(output_continuing_events(&seen), vec![(1, 2)]);
        assert!(
            provider.thinking_updates.lock().is_empty(),
            "a cut with visible output must not change how the model thinks"
        );

        // Two model calls: the cut attempt, then the continuation.
        assert_eq!(provider.requests.lock().len(), 2);
        // The continuation request carries the partial answer it must extend,
        // plus the instruction that stops it from starting over.
        let second = &provider.requests.lock()[1];
        assert!(
            second
                .iter()
                .any(|message| message.text().contains("PARTIAL-PREFIX")),
            "the continuation must see the text already delivered"
        );
        let instruction = second.last().expect("instruction appended").text();
        assert!(
            instruction.contains("Continue exactly where it stopped"),
            "got: {instruction}"
        );
        // A continued run is not an incomplete one: the answer finished.
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(loop_.stream_truncation.lock().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reasoning_only_cut_keeps_thinking_level_when_continuing() {
        // The measured failure: the whole output budget went to reasoning and
        // the reply had zero visible characters. The continuation asks for
        // the answer while keeping the configured thinking level.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ReasoningDelta {
                    id: "r".into(),
                    text: "endless deliberation".into(),
                },
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![ev_text("the answer, at last"), ev_stop()]),
        ]);
        *provider.thinking_level.lock() = Some("high".to_string());
        let loop_ = Loop::new(provider.clone(), "mock");
        let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                move |event| {
                    if let RunEvent::OutputStreamContinuing {
                        attempt,
                        max_continuations,
                    } = event
                    {
                        sink.lock().push((attempt, max_continuations));
                    }
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "the answer, at last");
        assert!(provider.thinking_updates.lock().is_empty());
        assert_eq!(provider.thinking_level.lock().as_deref(), Some("high"));
        assert_eq!(output_continuing_events(&seen), vec![(1, 2)]);
        // Reasoning alone is not "visible output": the continuation gets the
        // instruction that asks for an answer instead of a continuation.
        let second = &provider.requests.lock()[1];
        let instruction = second.last().expect("instruction appended").text();
        assert!(
            instruction.contains("Stop deliberating and produce the answer"),
            "got: {instruction}"
        );
        // The reasoning-only prefix is what the API rejects on resend, so it
        // must not be in the continuation request.
        assert!(
            !second
                .iter()
                .any(|message| message.text().contains("endless deliberation")),
            "a reasoning-only assistant message must not be replayed upstream"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fusion_child_uses_the_continuation_switch_without_transport_retries() {
        crate::test_support::ensure_fd_headroom();
        for enabled in [false, true] {
            let provider = ScriptedProvider::new(vec![
                Script::Events(vec![
                    ev_text("report prefix"),
                    ModelStreamEvent::Finish {
                        reason: FinishReason::Length,
                        usage: None,
                    },
                ]),
                Script::Events(vec![ev_text(" and suffix"), ev_stop()]),
            ]);
            let mut loop_ = Loop::new(provider.clone(), "mock").with_output_continuation(enabled);
            loop_.config.max_retries = 0;
            loop_.fusion_context = Some(crate::fusion::ContextScope::Inner(Arc::new(
                future_fusion::Snapshot {
                    workspace: String::new(),
                    root: String::new(),
                    files: vec![],
                    directories: vec![],
                    excluded: vec![],
                    user_images: vec![],
                    unavailable_user_images: 0,
                    capture_started_at: 0,
                    capture_finished_at: 0,
                },
            )));
            let (text, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    |_| {},
                    None,
                )
                .await
                .unwrap();
            assert_eq!(provider.requests.lock().len(), if enabled { 2 } else { 1 });
            assert_eq!(
                loop_
                    .stream_incomplete
                    .load(std::sync::atomic::Ordering::SeqCst),
                !enabled
            );
            if enabled {
                assert_eq!(text, "report prefix and suffix");
                let prefix = messages[messages.len() - 2].journal_entry_id().unwrap();
                let suffix = messages.last().unwrap().metadata.as_ref().unwrap();
                assert_eq!(suffix[AgentMessage::FUSION_REPORT_PREFIX_KEY], prefix);
            }
        }
    }

    /// A cut that lands mid tool call: the call was never executed and its
    /// arguments may be partial, but every `tool_call_id` still needs a result
    /// or the continuation request is rejected. The placeholder says exactly
    /// that, and the tool must not run.
    #[tokio::test(flavor = "current_thread")]
    async fn a_cut_between_tool_calls_skips_them_with_a_placeholder_and_continues() {
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("thinking out loud"),
                ev_toolcall_start(0, "call-1", "read", "{\"path\":"),
                ev_toolcall_delta(0, "\"half"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let mut loop_ = Loop::new(provider.clone(), "mock").with_output_continuation(true);
        loop_.config.max_retries = 1;
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("read it"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(provider.requests.lock().len(), 2, "the run continued");
        assert!(
            !loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst),
            "a continued run is not reported incomplete"
        );

        // The tool never ran; the placeholder stands in for its result.
        let placeholder = messages
            .iter()
            .find(|message| message.role == "tool" && message.name == "read")
            .expect("the skipped call carries a tool result");
        assert!(
            placeholder.text().contains("output limit reached"),
            "placeholder text: {}",
            placeholder.text()
        );
        assert!(
            placeholder
                .text()
                .contains("was not executed because output limit reached"),
            "placeholder text: {}",
            placeholder.text()
        );
        // The continuation request sees that placeholder instead of a result.
        let second = &provider.requests.lock()[1];
        assert!(
            second
                .iter()
                .any(|message| message.text().contains("output limit reached")),
            "the continuation must carry the placeholder upstream"
        );
        assert_eq!(text, "thinking out louddone");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fusion_reasoning_only_continuation_carries_the_latest_notes_on_the_wire() {
        let cut = |text| {
            Script::Events(vec![
                ModelStreamEvent::ReasoningDelta {
                    id: "r".into(),
                    text,
                },
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ])
        };
        let provider = ScriptedProvider::new(vec![
            cut("First notes".into()),
            cut(format!(
                "Beginning of long notes\n{}\nLatest deduction",
                "界".repeat(8_000)
            )),
            Script::Events(vec![ev_text("Final public answer"), ev_stop()]),
        ]);
        let guarded = crate::fusion::ContextProvider {
            provider: provider.clone(),
            user_images: crate::fusion::UserImageContext::default(),
            settings: future_fusion::StepSettings {
                thinking_level: "high".into(),
                context_window: 16_384,
                max_output_tokens: 4_096,
                max_public_bytes: 4_096,
                report_revision: 0,
                user_image_limit: 0,
                timeout_ms: 300_000,
                idle_timeout_ms: None,
                retry_reason: None,
            },
        };
        let mut loop_ = Loop::new(Arc::new(guarded), "mock");
        loop_.config.max_retries = 0;
        loop_.fusion_context = Some(crate::fusion::ContextScope::Inner(Arc::new(
            future_fusion::Snapshot {
                workspace: String::new(),
                root: String::new(),
                files: vec![],
                directories: vec![],
                excluded: vec![],
                user_images: vec![],
                unavailable_user_images: 0,
                capture_started_at: 0,
                capture_finished_at: 0,
            },
        )));
        let (answer, messages) = loop_
            .run_streaming_with_messages(
                user_messages("Original task"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(answer, "Final public answer");
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1].reasoning_text(), "First notes");
        assert!(messages[1].text().is_empty());
        assert!(messages[2].text().is_empty());
        let requests = provider.requests.lock();
        assert_eq!(requests.len(), 3);
        assert!(requests[1]
            .iter()
            .any(|msg| msg.role == "assistant" && msg.text().ends_with("First notes")));
        let latest_notes: Vec<_> = requests[2]
            .iter()
            .filter(|msg| msg.role == "assistant" && !msg.text().is_empty())
            .map(AgentMessage::text)
            .collect();
        assert_eq!(latest_notes.len(), 1);
        assert!(latest_notes[0].ends_with("Latest deduction"));
        assert!(!latest_notes[0].contains("Beginning of long notes"));
        assert!(!latest_notes[0].contains("First notes"));
        assert!(requests[2]
            .iter()
            .all(|msg| msg.reasoning_text().is_empty()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn output_budget_continuation_is_bounded_and_stays_incomplete() {
        // A model that cannot finish inside its budget will not finish on the
        // Nth attempt either: the allowance is spent, then the run ends exactly
        // as it did before this feature existed.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(
            (0..3)
                .map(|index| {
                    Script::Events(vec![
                        ev_text(&format!("piece {index} ")),
                        ModelStreamEvent::Finish {
                            reason: FinishReason::Length,
                            usage: None,
                        },
                    ])
                })
                .collect(),
        );
        let loop_ = Loop::new(provider.clone(), "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        // One initial attempt plus the whole allowance, and no more.
        assert_eq!(provider.requests.lock().len(), 3);
        let truncation = loop_
            .stream_truncation
            .lock()
            .clone()
            .expect("a spent allowance still ends as a truncation");
        assert_eq!(truncation.detected_by, "finish_length");
        assert!(truncation.error_message().starts_with("[OUTPUT_LIMIT]"));
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn auto_retry_disabled_does_not_continue_output_budget() {
        // `max_retries == 0` is how a caller says "one request per step"
        // for ordinary sessions. Continuation must honour
        // that rather than spending requests the caller opted out of.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("cut off"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Length,
                usage: None,
            },
        ])]);
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.config.max_retries = 0;
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            provider.requests.lock().len(),
            1,
            "an opted-out run must not be continued"
        );
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn output_continuation_switch_off_restores_the_incomplete_ending() {
        // The user-facing switch (`"outputContinuation": false`). It must be
        // honoured even when automatic retry is on, because it is the only gate
        // on a path that spends tokens the user did not ask for one request at
        // a time.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("cut off"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Length,
                usage: None,
            },
        ])]);
        let mut loop_ = Loop::new(provider.clone(), "mock").with_output_continuation(false);
        // Auto-retry deliberately left enabled: the switch must stand alone.
        loop_.config.max_retries = 3;
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            provider.requests.lock().len(),
            1,
            "a switched-off run must issue exactly one request"
        );
        // The pre-feature ending is preserved verbatim.
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        let truncation = loop_.stream_truncation.lock().clone().expect("truncation");
        assert_eq!(truncation.detected_by, "finish_length");
        assert!(truncation.error_message().starts_with("[OUTPUT_LIMIT]"));
    }

    /// A goal worker drives a run to completion, sees its terminal state, and
    /// decides from that alone whether to re-offer the todo. The continuation
    /// lives inside the run, so the worker must never see the intermediate cut —
    /// this is the order the whole goal integration depends on.
    #[tokio::test(flavor = "current_thread")]
    async fn continuation_settles_inside_the_run_before_the_worker_sees_a_state() {
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("batch 3 of 7 done"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![ev_text("; batch 7 of 7 done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider.clone(), "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        // One uninterrupted run with two billed requests. No `incomplete`
        // terminal state was ever produced, so a worker has nothing to retry:
        // `incomplete_streak` cannot even start.
        assert_eq!(provider.requests.lock().len(), 2);
        assert!(
            !loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst),
            "the continuation must settle the cut, not surface it"
        );
        assert!(loop_.stream_truncation.lock().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_marks_content_filter_as_model_response_error() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("partial"),
            ModelStreamEvent::Finish {
                reason: FinishReason::ContentFilter,
                usage: None,
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let _ = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            loop_
                .stream_truncation
                .lock()
                .clone()
                .map(|truncation| truncation.detected_by),
            Some("finish_content_filter".to_string())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn truncated_stream_with_tool_calls_appends_placeholder_results() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_toolcall_start(0, "call_1", "echo", "{}"),
            ev_toolcall_end(),
            ModelStreamEvent::Finish {
                reason: FinishReason::Incomplete,
                usage: None,
            },
        ])]);
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            save_callback: Some({
                let saved = saved.clone();
                Arc::new(move |m: &mut AgentMessage| saved.lock().push(m.role.clone()))
            }),
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock");
        let (_, messages) = loop_
            .run_streaming_with_messages(user_messages("hi"), &ctx, noop_on_text, |_| {}, None)
            .await
            .unwrap();
        // user, assistant(tool_calls), placeholder tool result — the next
        // run must be able to send this history without an HTTP 400.
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].tool_calls().len(), 1);
        assert_eq!(messages[2].role, "tool");
        assert_eq!(messages[2].tool_call_id(), "call_1");
        assert!(messages[2].text().contains("stream was truncated"));
        // Skipped calls never ran: their placeholders must project as failed,
        // not as completed work.
        assert_eq!(tool_result_flags(&messages), vec![true]);
        // The placeholder is persisted so a reload cannot resurrect the
        // dangling assistant tool_calls.
        assert!(saved.lock().contains(&"tool".to_string()));
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stop_condition_with_tool_calls_appends_placeholder_results() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_toolcall_start(0, "call_1", "echo", "{}"),
            ev_toolcall_end(),
            ModelStreamEvent::Finish {
                reason: FinishReason::ToolCalls,
                usage: None,
            },
        ])]);
        let config = crate::types::AgentConfig {
            stop_condition: Some(Arc::new(|_, _| true)),
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock").with_config(config);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].tool_calls().len(), 1);
        assert_eq!(messages[2].role, "tool");
        assert_eq!(messages[2].tool_call_id(), "call_1");
        assert!(messages[2].text().contains("stop condition"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn long_silence_before_and_during_reasoning_does_not_truncate() {
        for budget in [0, 8_000, 16_000, 24_000] {
            let metadata = serde_json::json!({
                "openai": {"id": "rs_1", "encrypted_content": "cipher", "summary": []}
            })
            .as_object()
            .unwrap()
            .clone();
            let provider = ScriptedProvider::new(vec![Script::TimedEvents(vec![
                (
                    Duration::from_secs(300),
                    ModelStreamEvent::ReasoningStart { id: "rs_1".into() },
                ),
                (
                    Duration::from_secs(300),
                    ModelStreamEvent::ReasoningEnd {
                        id: "rs_1".into(),
                        provider_metadata: metadata,
                    },
                ),
                (Duration::ZERO, ev_text("finished after thinking")),
                (Duration::ZERO, ev_stop()),
            ])]);
            let loop_ = Loop::new(provider, "mock").with_config(crate::types::AgentConfig {
                thinking_budget: budget,
                ..Default::default()
            });
            let (_interrupt_tx, interrupt_rx) = mpsc::channel(1);
            let (text, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    |_| {},
                    Some(interrupt_rx),
                )
                .await
                .unwrap();
            assert_eq!(text, "finished after thinking", "budget={budget}");
            assert!(!loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst));
            assert!(
                matches!(&messages[1].content[0], ContentBlock::Reasoning { text, provider_metadata }
                if text.is_empty() && provider_metadata["openai"]["encrypted_content"] == "cipher")
            );
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn long_silence_after_complete_tool_arguments_does_not_skip_execution() {
        let provider = ScriptedProvider::new(vec![
            Script::TimedEvents(vec![
                (Duration::ZERO, ev_toolcall_start(0, "c1", "echo", "{}")),
                (Duration::from_secs(300), ev_toolcall_end()),
                (
                    Duration::ZERO,
                    ModelStreamEvent::Finish {
                        reason: FinishReason::ToolCalls,
                        usage: None,
                    },
                ),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
        let results: Vec<_> = messages.iter().filter(|m| m.role == "tool").collect();
        assert_eq!(results.len(), 1);
        assert!(results[0].text().contains("echo:"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn long_silence_can_be_cancelled_by_flag_without_losing_partial_history() {
        let provider = ScriptedProvider::new(vec![Script::PartialThenStall(vec![
            ev_text("partial"),
            ev_toolcall_start(0, "c1", "echo", "{}"),
        ])]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let flag = loop_.interrupt_flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            save_callback: Some({
                let saved = saved.clone();
                Arc::new(move |message: &mut AgentMessage| saved.lock().push(message.clone()))
            }),
            ..Default::default()
        };
        let start = tokio::time::Instant::now();
        let (text, messages) = tokio::time::timeout(
            Duration::from_secs(301),
            loop_.run_streaming_with_messages(
                user_messages("hi"),
                &ctx,
                noop_on_text,
                |_| {},
                None,
            ),
        )
        .await
        .expect("flag-only cancellation must wake a silent stream")
        .unwrap();
        assert!(start.elapsed() >= Duration::from_secs(300));
        assert!(text.is_empty());
        assert_eq!(messages[1].text(), "partial");
        assert!(messages[2]
            .text()
            .contains("was not executed due to interrupt"));
        assert_eq!(
            saved.lock().len(),
            2,
            "partial reply and tool placeholder are durable"
        );
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_retries_then_succeeds() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Fail("transient boom".to_string()),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 2,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 100,
            context_window: 100,
            model: "mock".into(),
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "recovered");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_returns_error_after_retries_exhausted() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Fail("boom 1".to_string()),
            Script::Fail("boom 2".to_string()),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock").with_config(config);
        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("boom 2"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_fails_when_forced_compaction_finds_no_cut() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Fail(
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                .to_string(),
        )]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        // A single short user message cannot be compacted → hard failure.
        let mut messages = user_messages("hi");
        messages[0].ensure_journal_entry_id();
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("no valid journal boundary"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_compacts_then_retries_on_context_length_error() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Fail(
                "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                    .to_string(),
            ),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        // A complete historical tool exchange gives S2 removable evidence.
        let messages = compactable_messages(20_000);
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "recovered");
        assert!(
            loop_
                .session_context_ceiling
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0,
            "the rejected request must teach this session a ceiling"
        );
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_committed"]
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_limit_retry_commits_only_one_checkpoint_for_the_model_step() {
        let provider = ScriptedProvider::new(vec![
            Script::Fail("[CTX_LIMIT] maximum context length".to_string()),
            Script::Fail("[CTX_LIMIT] maximum context length".to_string()),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 2,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider.clone(), "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let messages = compactable_messages(20_000);
        let committed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let committed = committed.clone();
                    move |event| {
                        if matches!(event, RunEvent::CompactionCommitted { .. }) {
                            committed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                },
                None,
            )
            .await;
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("context was compacted but the provider still rejected it"),
            "{error}"
        );
        assert!(error.contains("same model step"), "{error}");
        assert!(!error.contains("maximum context length"), "{error}");
        assert_eq!(committed.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(
            provider.requests.lock().len(),
            2,
            "one original request and one post-compaction retry, never a third"
        );
    }

    #[test]
    fn ctx_limit_clamps_only_this_sessions_next_trigger() {
        const REJECTED_INPUT: u64 = 230_095;
        const ORIGINAL_ADMISSION_LIMIT: u64 = 227_328;
        let loop_ = Loop::new(ScriptedProvider::new(vec![]), "mock");
        let other_session = Loop::new(ScriptedProvider::new(vec![]), "mock");
        loop_
            .current_request_estimate
            .store(REJECTED_INPUT as i64, std::sync::atomic::Ordering::Relaxed);
        loop_.remember_provider_context_rejection("[CTX_LIMIT] maximum context");
        assert_eq!(
            loop_
                .session_context_ceiling
                .load(std::sync::atomic::Ordering::Relaxed),
            REJECTED_INPUT as i64,
            "without a declared ceiling, the rejected input is the conservative cap"
        );
        assert_eq!(
            context_ceiling_from_error(
                "[CTX_LIMIT] Input length (262332) exceeds the configured maximum input length (262144).",
                262_332,
            ),
            Some(262_144),
            "a provider-declared ceiling wins over the rejected request size"
        );

        let manager = || {
            let (reserve_tokens, keep_recent_tokens) =
                crate::compaction::context_token_budgets(262_144);
            crate::compaction::ContextManager {
                enabled: true,
                reserve_tokens,
                keep_recent_tokens,
                context_window: 262_144,
                model: "mock".into(),
            }
        };
        let mut capped_manager = manager();
        let mut uncapped_manager = manager();
        loop_.apply_session_context_ceiling(&mut capped_manager);
        other_session.apply_session_context_ceiling(&mut uncapped_manager);
        assert_eq!(capped_manager.context_window, REJECTED_INPUT as i32);
        assert_eq!(uncapped_manager.context_window, 262_144);
        assert_eq!(
            other_session
                .session_context_ceiling
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "another session using the same model remains untouched"
        );

        let prompt_for = |manager: &crate::compaction::ContextManager| {
            let mut prompt = crate::compaction::project_prompt_context(
                &[],
                None,
                None,
                manager.context_window as u64,
            );
            crate::compaction::set_request_budget(&mut prompt, "s", &[], 32_768);
            prompt
        };
        let capped_prompt = prompt_for(&capped_manager);
        let uncapped_prompt = prompt_for(&uncapped_manager);
        assert_eq!(
            uncapped_manager.input_limit(&uncapped_prompt),
            ORIGINAL_ADMISSION_LIMIT
        );
        let capped_trigger = capped_manager.effective_trigger(&capped_prompt);
        let uncapped_trigger = uncapped_manager.effective_trigger(&uncapped_prompt);
        assert!(
            capped_trigger < REJECTED_INPUT,
            "the next trigger must be below the known rejection: {capped_trigger}"
        );
        assert!(capped_trigger < uncapped_trigger);
        assert_eq!(uncapped_trigger, 209_715);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn llm_preflight_compacts_only_when_the_selected_model_requires_it() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "small");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            // The model-fit guard is mandatory and independent from optional
            // automatic compaction between tool turns.
            enabled: false,
            reserve_tokens: 8_191,
            keep_recent_tokens: 1,
            context_window: 8_192,
            model: "small".into(),
        });
        loop_.preflight_context_check = true;
        let messages = compactable_messages(40_000);
        let triggers = Arc::new(parking_lot::Mutex::new(Vec::new()));

        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let triggers = triggers.clone();
                    move |event| match event {
                        RunEvent::CompactionStarted { trigger, .. } => {
                            triggers.lock().push(trigger)
                        }
                        RunEvent::CompactionCommitted { checkpoint, .. } => {
                            triggers.lock().push(checkpoint.trigger)
                        }
                        _ => {}
                    }
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        assert_eq!(
            triggers.lock().as_slice(),
            [
                crate::compaction::CompactionTrigger::ModelContextDownshift,
                crate::compaction::CompactionTrigger::ModelContextDownshift,
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_commits_checkpoint_without_replacing_history() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 8_191,
            keep_recent_tokens: 1,
            context_window: 8_192,
            model: "mock".into(),
        });
        let messages = compactable_messages(20_000);
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, final_messages) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| {
                        if matches!(event, RunEvent::CompactionCommitted { .. }) {
                            events.lock().push("compaction_committed")
                        }
                    }
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "ok");
        assert!(events.lock().contains(&"compaction_committed"));
        assert_eq!(final_messages.len(), 5, "full journal history is retained");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn automatic_compaction_records_evidence_and_the_handoff_summary() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let messages = compactable_messages(26_000);
        let (text, _final_messages) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "ok");
        // The checkpoint message is journal-internal and not part of the returned
        // message view, so the observable is that the summary model was consulted
        // exactly once, and that the projection still carries the evidence index
        // (checked through the recorded request the agent then sent).
        assert_eq!(
            provider
                .summary_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            1,
            "C3 must ask the model for exactly one handoff summary"
        );
        let sent = provider
            .requests
            .lock()
            .first()
            .map(|messages| {
                messages
                    .iter()
                    .map(|message| message.text())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        assert!(
            sent.contains("evidence index"),
            "the compacted projection must still carry the deterministic evidence index"
        );
        assert!(
            sent.contains("Model handoff summary"),
            "the compacted projection must carry the model summary"
        );
        assert!(
            !sent.contains(&"x".repeat(2000)),
            "the summarized middle must no longer be sent verbatim"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn automatic_c3_falls_back_to_evidence_when_the_summary_fails() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        provider
            .fail_summary
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let messages = compactable_messages(26_000);
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let outcome = Arc::new(parking_lot::Mutex::new(None));
        let (text, final_messages) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    let outcome = outcome.clone();
                    move |event| {
                        if let RunEvent::CompactionCommitted { checkpoint, .. } = &event {
                            *outcome.lock() = checkpoint.summary_outcome.clone();
                        }
                        record_compaction_event(&events, event);
                    }
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "ok");
        // The summary failed, so the deterministic fallback is committed and no
        // failure is announced: the recorded sequence is the assertion. (The
        // predecessor of this line was a `failed` flag whose store only ran inside
        // a `matches!(event, CompactionFailed)` arm that this scenario — by
        // construction — never reaches, so `assert!(!failed)` could not fail.)
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_committed"],
            "a failed summary falls back to evidence instead of failing the run"
        );
        let outcome = outcome.lock();
        let outcome = outcome.as_ref().expect("committed outcome is observable");
        assert_eq!(
            outcome.status,
            crate::compaction::CompactionSummaryStatus::EvidenceOnly
        );
        assert!(outcome
            .fallback_reason
            .as_ref()
            .unwrap()
            .contains("summary provider unavailable"));
        assert_eq!(
            final_messages.len(),
            5,
            "original history must survive C projection"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn checkpoint_commit_failure_emits_compaction_failed_after_started() {
        let provider = ScriptedProvider::new(vec![]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 8_191,
            keep_recent_tokens: 1,
            context_window: 8_192,
            model: "mock".into(),
        });
        let messages = compactable_messages(20_000);
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    on_checkpoint: Some(Arc::new(|_| Err(anyhow!("checkpoint commit failed")))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("checkpoint commit failed"));
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_failed"]
        );
    }

    /// The same commit failure, but with a durable journal: the failure is
    /// recorded on the receipt, announced once, and the checkpoint is *not*
    /// adopted. The recorded failure is durable — a later attempt over the same
    /// history refuses with `compaction_previous_failed` instead of replaying a
    /// receipt that was never written or paying for the compaction again.
    #[tokio::test(flavor = "current_thread")]
    async fn an_automatic_compaction_whose_receipt_cannot_be_committed_fails_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let messages = compactable_messages(26_000);
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let manager = || crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        };
        let journal = |manager: &std::sync::Arc<crate::session::Manager>| {
            crate::compaction::CompactionJournal::new(
                manager.clone(),
                crate::session::SessionPersistence::new(manager.clone(), "s".into()),
                "s".into(),
                serde_json::json!({"model": "mock"}),
            )
        };
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(manager());
        let persistence = crate::session::SessionPersistence::new(store.clone(), "s".into());
        persistence.fail_next_commit();
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        persistence,
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("injected run commit failure"), "{error}");
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_failed"],
            "the uncommitted checkpoint must be announced as failed, not committed"
        );
        assert!(
            loop_.active_checkpoint.lock().is_none(),
            "a checkpoint whose receipt could not be committed must not be adopted"
        );

        // Reopen the session store: the failure has to be on disk, not just in
        // the failed run's in-memory error slot.
        let reopened = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let retry_provider =
            ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut retry = Loop::new(retry_provider, "mock");
        retry.context_manager = Some(manager());
        let retry_error = retry
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext {
                    compaction_journal: Some(journal(&reopened)),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            retry_error.contains("compaction_previous_failed"),
            "a failed receipt must refuse a retry instead of replaying it: {retry_error}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_rejects_a_window_consumed_by_request_overhead() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 1,
            model: "mock".into(),
        });
        let error = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("leave no input room"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_stop_condition_short_circuits_the_loop() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_toolcall_start(0, "c1", "echo", "{}"),
            ev_toolcall_end(),
            ev_stop(),
        ])]);
        let config = crate::types::AgentConfig {
            stop_condition: Some(Arc::new(|_, _| true)),
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "");
        // The scripted tool turn was never followed by a second LLM call
        // (provider had exactly one script; a second call would panic).
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_interrupt_mid_stream_keeps_partial_reply() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::PartialThenStall(vec![ev_text(
            "before interrupt",
        )])]);
        let loop_ = Loop::new(provider, "mock");
        let (interrupt_tx, interrupt_rx) = mpsc::channel::<()>(1);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = interrupt_tx.send(()).await;
        });
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                Some(interrupt_rx),
            )
            .await
            .unwrap();
        assert_eq!(text, "");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text(), "before interrupt");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_handles_toolcall_streaming_edge_cases() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                // Delta before any start → placeholder that the later start replaces.
                ev_toolcall_delta(0, "{\"pre"),
                ev_toolcall_start(0, "call-1", "echo", "{\"pre"),
                // Same-id start at the same index appends longer args.
                ev_toolcall_start(0, "call-1", "echo", "{\"pre\":1}"),
                // Delta on a placeholder-less slot after the real start appends.
                ev_toolcall_delta(0, ", \"post\":2}"),
                // A second tool call at index 1.
                ev_toolcall_start(1, "call-2", "echo", "{}"),
                ev_toolcall_end(),
                ModelStreamEvent::Usage(crate::types::Usage {
                    prompt_tokens: 7,
                    completion_tokens: 3,
                    total_tokens: 10,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                    credit_cost: None,
                    provider_metadata: None,
                }),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        let assistant = &messages[1];
        // The pre-start delta created a placeholder (empty id/name) that was
        // finalized when the real start arrived; then call-1 and call-2.
        assert_eq!(assistant.tool_calls().len(), 3);
        assert_eq!(assistant.tool_calls()[0].name, "");
        assert_eq!(assistant.tool_calls()[1].id, "call-1");
        assert_eq!(assistant.tool_calls()[2].id, "call-2");
        // call-1's args were concatenated verbatim (same-id start append +
        // non-'{' delta): `{"pre":1}` + `, "post":2}`.
        let calls = assistant.tool_calls();
        let args = calls[1].args.as_str().unwrap();
        assert_eq!(args, "{\"pre\":1}, \"post\":2}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_skips_remaining_tools_after_interrupt() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ev_toolcall_start(1, "c2", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("after"), ev_stop()]),
        ]);
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let config = crate::types::AgentConfig {
            after_tool_call: Some({
                let flag = flag.clone();
                Arc::new(move |_, _, _, _, _| {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    None
                })
            }),
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        // This test pins the sequential interrupt path: the first tool's
        // after-hook raises interrupt before the next call starts.
        loop_.parallel_tools = false;
        loop_.interrupt_flag = flag;
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        // The second tool call was never executed: it got a cancellation
        // placeholder instead of an echo result.
        let tool_messages: Vec<_> = messages.iter().filter(|m| m.role == "tool").collect();
        assert_eq!(tool_messages.len(), 2);
        assert!(tool_messages[0].text().contains("echo:"));
        assert!(tool_messages[1]
            .text()
            .contains("was skipped due to user interrupt"));
        // A skipped call is a cancellation, not a tool failure.
        assert_eq!(tool_result_flags(&messages), vec![false, false]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn skipped_tool_result_reaches_the_journal() {
        // The assistant entry naming both calls is persisted as soon as the
        // turn ends. If the skipped result never reaches the same journal, the
        // transcript ends up with a call that has no result at all, which the
        // next recovery pass cannot tell from a crash.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ev_toolcall_start(1, "c2", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("after"), ev_stop()]),
        ]);
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let config = crate::types::AgentConfig {
            after_tool_call: Some({
                let flag = flag.clone();
                Arc::new(move |_, _, _, _, _| {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    None
                })
            }),
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        // Sequential path: interrupt raised during the first tool skips the
        // second and persists its placeholder.
        loop_.parallel_tools = false;
        loop_.interrupt_flag = flag;
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let collect = {
            let saved = saved.clone();
            Arc::new(move |m: &mut AgentMessage| saved.lock().push(m.text()))
                as crate::agent::PersistCallback
        };
        let ctx = StreamContext {
            model: "mock".to_string(),
            system_prompt: "sys".to_string(),
            on_tool_result: Some(collect.clone()),
            save_callback: Some(collect),
            ..Default::default()
        };
        loop_
            .run_streaming_with_messages(user_messages("hi"), &ctx, noop_on_text, |_| {}, None)
            .await
            .unwrap();
        let saved = saved.lock().clone();
        assert!(
            saved
                .iter()
                .any(|text| text.contains("was skipped due to user interrupt")),
            "the skipped call's result must be persisted: {saved:?}"
        );
    }

    // ── pure helpers ────────────────────────────────────────────────────────

    #[test]
    fn finalize_agent_tool_call_parses_and_repairs_args() {
        let complete = AgentToolCall {
            id: "c1".to_string(),
            name: "echo".to_string(),
            args: serde_json::Value::String("{\"a\":1}".to_string()),
            provider_metadata: Default::default(),
        };
        let finalized = finalize_agent_tool_call(complete);
        assert_eq!(finalized.id, "c1");
        assert_eq!(finalized.name, "echo");
        assert_eq!(
            finalized.args,
            serde_json::Value::String("{\"a\":1}".to_string())
        );

        let partial = AgentToolCall {
            id: "c2".to_string(),
            name: "echo".to_string(),
            args: serde_json::Value::String("{\"a\":\"x".to_string()),
            provider_metadata: Default::default(),
        };
        let finalized = finalize_agent_tool_call(partial);
        // The truncated JSON was repaired into something parseable.
        let args = finalized.args;
        let args_str = args.as_str().unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(args_str).is_ok());
    }

    #[test]
    fn repair_partial_json_object_handles_common_truncations() {
        assert_eq!(repair_partial_json_object("not an object"), None);
        assert_eq!(repair_partial_json_object("{}"), Some("{}".to_string()));
        let repaired = repair_partial_json_object("{\"key\": \"value").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&repaired).unwrap();
        assert_eq!(parsed["key"], "value");
        let repaired = repair_partial_json_object("{\"a\": {\"b\": 1").unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&repaired).is_ok());
        // Unclosed arrays are NOT repaired (best-effort brace balancing only).
        let attempted = repair_partial_json_object("{\"a\": [1, 2").unwrap();
        assert!(attempted.ends_with('}'));
        assert!(serde_json::from_str::<serde_json::Value>(&attempted).is_err());
    }

    #[test]
    fn has_unclosed_string_detects_open_quotes() {
        assert!(!has_unclosed_string("\"closed\""));
        assert!(has_unclosed_string("\"open"));
        assert!(!has_unclosed_string("\"escaped \\\" quote\""));
        assert!(has_unclosed_string("\"trailing escape\\"));
    }

    // ── run_loop batch 2: interrupts, verbose arms, merge variants ─────────

    #[tokio::test(flavor = "current_thread")]
    async fn run_verbose_covers_logging_arms() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ReasoningStart {
                    id: "reasoning".into(),
                },
                ModelStreamEvent::ReasoningDelta {
                    id: "reasoning".into(),
                    text: "ponder".to_string(),
                },
                ModelStreamEvent::ReasoningEnd {
                    id: "reasoning".into(),
                    provider_metadata: Default::default(),
                },
                ModelStreamEvent::TextStart { id: "text".into() },
                ev_text("chunk"),
                ModelStreamEvent::TextEnd { id: "text".into() },
                ev_toolcall_start(0, "c1", "echo", "{}"),
                // Usage piggy-backed on the terminal stop.
                ModelStreamEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(crate::types::Usage {
                        prompt_tokens: 5,
                        completion_tokens: 1,
                        total_tokens: 6,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                        credit_cost: Some(0.1),
                        provider_metadata: None,
                    }),
                },
            ]),
            Script::Events(vec![ev_text("final"), ev_stop()]),
        ]);
        let mut loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        loop_.verbose = true;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "final");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_with_empty_messages_validates_ok() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("hi"), ev_stop()])]);
        let loop_ = Loop::new(provider, "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                vec![],
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "hi");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_stop_event_finalizes_pending_tool_calls_and_usage() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // toolcall_start followed DIRECTLY by a usage-carrying stop: the stop
        // arm both finalizes the pending call and processes usage.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(crate::types::Usage {
                        prompt_tokens: 9,
                        completion_tokens: 4,
                        total_tokens: 13,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                        credit_cost: None,
                        provider_metadata: None,
                    }),
                },
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        assert_eq!(messages[1].tool_calls().len(), 1);
        assert_eq!(
            loop_
                .cumulative_input_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            9
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_verbose_truncated_stream_warns() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let _tracing = tracing_sink();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("cut off"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Incomplete,
                usage: None,
            },
        ])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.verbose = true;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "cut off");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_verbose_completion_logs_usage_details() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let _tracing = tracing_sink();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("final"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: Some(crate::types::Usage {
                    prompt_tokens: 11,
                    completion_tokens: 7,
                    total_tokens: 18,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                    credit_cost: Some(0.01),
                    provider_metadata: None,
                }),
            },
        ])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.verbose = true;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "final");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_interrupt_while_connecting_returns_early() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        struct PendProvider;
        #[async_trait::async_trait]
        impl LLMProvider for PendProvider {
            async fn stream_model(
                &self,
                _request: crate::llm::schema::ModelRequest,
            ) -> Result<ReceiverStream<ModelStreamEvent>> {
                std::future::pending::<()>().await;
                unreachable!("never resolves");
            }
        }
        let loop_ = Loop::new(Arc::new(PendProvider), "mock");
        let (interrupt_tx, interrupt_rx) = mpsc::channel::<()>(1);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = interrupt_tx.send(()).await;
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                Some(interrupt_rx),
            )
            .await
            .unwrap();
        assert_eq!(text, "");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_interrupt_during_retry_backoff_returns_early() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        struct FailOnSignalProvider {
            release: tokio::sync::Notify,
        }
        #[async_trait::async_trait]
        impl LLMProvider for FailOnSignalProvider {
            async fn stream_model(
                &self,
                _request: crate::llm::schema::ModelRequest,
            ) -> Result<ReceiverStream<ModelStreamEvent>> {
                self.release.notified().await;
                Err(anyhow!("signalled failure"))
            }
        }
        let provider = Arc::new(FailOnSignalProvider {
            release: tokio::sync::Notify::new(),
        });
        let config = crate::types::AgentConfig {
            max_retries: 3,
            ..Default::default()
        };
        let loop_ = Loop::new(provider.clone(), "mock").with_config(config);
        let flag = loop_.interrupt_flag.clone();
        let runner = tokio::spawn(async move {
            loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &StreamContext::default(),
                    noop_on_text,
                    |_| {},
                    None,
                )
                .await
        });
        // Let the call start, then release the failure and interrupt while the
        // 2s backoff sleep is in flight.
        tokio::time::sleep(Duration::from_millis(50)).await;
        provider.release.notify_one();
        tokio::time::sleep(Duration::from_millis(100)).await;
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        let (text, _) = runner.await.unwrap().unwrap();
        assert_eq!(text, "");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn interrupted_open_tool_does_not_replay_provider_owned_identity() {
        let mut start = ev_toolcall_start(0, "c1", "echo", "{}");
        if let ModelStreamEvent::ToolInputStart {
            provider_metadata, ..
        } = &mut start
        {
            provider_metadata.insert(
                "openai".into(),
                serde_json::json!({"id":"fc-pending", "item_id":"fc-pending", "other":"keep"}),
            );
        }
        let provider = ScriptedProvider::new(vec![Script::PartialThenStall(vec![start])]);
        let loop_ = Loop::new(provider, "mock");
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            tx.send(()).await.unwrap();
        });
        let (_, history) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                |_| {},
                |_| {},
                Some(rx),
            )
            .await
            .unwrap();
        let calls = history[1].tool_calls();
        let metadata = &calls[0].provider_metadata["openai"];
        assert!(metadata.get("id").is_none());
        assert!(metadata.get("item_id").is_none());
        assert_eq!(metadata["other"], "keep");
        assert!(history[2].text().contains("due to interrupt"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn exhausted_retry_reports_connection_reason_for_unexecuted_tools() {
        let provider = ScriptedProvider::new(
            (0..6)
                .map(|_| {
                    Script::Events(vec![
                        ev_toolcall_start(0, "c1", "echo", "{}"),
                        ev_disconnect(),
                    ])
                })
                .collect(),
        );
        let loop_ = Loop::new(provider, "mock");
        let ends = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let out = ends.clone();
        let (_, history) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                |_| {},
                move |event| {
                    if let RunEvent::ToolExecutionFinished { output, .. } = event {
                        out.lock().push(output);
                    }
                },
                None,
            )
            .await
            .unwrap();
        assert!(history.last().unwrap().text().contains("retries exhausted"));
        assert!(ends.lock().last().unwrap().contains("retries exhausted"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_interrupt_with_finalized_tool_call_writes_placeholders() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![Script::PartialThenStall(vec![
            ev_toolcall_start(0, "c1", "echo", "{}"),
            ev_toolcall_end(),
        ])]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (interrupt_tx, interrupt_rx) = mpsc::channel::<()>(1);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = interrupt_tx.send(()).await;
        });
        let saved = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            save_callback: Some({
                let saved = saved.clone();
                Arc::new(move |m: &mut AgentMessage| saved.lock().push(m.role.clone()))
            }),
            ..Default::default()
        };
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &ctx,
                noop_on_text,
                |_| {},
                Some(interrupt_rx),
            )
            .await
            .unwrap();
        // Partial assistant carries the finalized tool call, followed by its
        // cancellation placeholder.
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].tool_calls().len(), 1);
        assert_eq!(messages[2].role, "tool");
        assert!(messages[2]
            .text()
            .contains("was not executed due to interrupt"));
        // The cancelled call never ran: its placeholder must project as failed,
        // not as a completed write/read.
        assert_eq!(tool_result_flags(&messages), vec![true]);
        assert_eq!(saved.lock().len(), 2, "assistant + placeholder persisted");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_toolcall_merge_and_delta_variants() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                // Same-id start with a longer non-prefix arg string → replace.
                ev_toolcall_start(0, "c1", "echo", "{\"a\""),
                ev_toolcall_start(0, "c1", "echo", "zz{\"longer\""),
                // Same-id start with shorter args → keep existing.
                ev_toolcall_start(0, "c1", "echo", "z"),
                // Start with no tool_call payload (args Null)…
                ModelStreamEvent::ToolInputStart {
                    index: 1,
                    id: "c2".into(),
                    name: "echo".into(),
                    arguments: None,
                    provider_metadata: Default::default(),
                },
                // …then a same-id start with real args → replace the Null.
                ev_toolcall_start(1, "c2", "echo", "{\"b\":2"),
                // Delta on non-String args → set to String.
                ModelStreamEvent::ToolInputStart {
                    index: 2,
                    id: "c3".into(),
                    name: "echo".into(),
                    arguments: Some(serde_json::Value::Null),
                    provider_metadata: Default::default(),
                },
                ev_toolcall_delta(2, "{\"c\":3"),
                // Full-state replacement delta (starts with '{' and extends).
                ev_toolcall_start(3, "c4", "echo", "{\"d\":"),
                ModelStreamEvent::ToolInputDelta {
                    index: 3,
                    id: "c4".into(),
                    delta: "{\"d\":4}".into(),
                    snapshot: true,
                },
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        let calls = messages[1].tool_calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls[0].args,
            serde_json::Value::String("zz{\"longer\"".to_string())
        );
        assert_eq!(
            calls[2].args,
            serde_json::Value::String("{\"c\":3}".to_string()),
            "delta-set args get brace-repaired at finalize"
        );
        assert_eq!(
            calls[3].args,
            serde_json::Value::String("{\"d\":4}".to_string())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_slow_provider_exercises_await_polling() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        struct SlowProvider {
            delay: Duration,
        }
        #[async_trait::async_trait]
        impl LLMProvider for SlowProvider {
            async fn stream_model(
                &self,
                _request: crate::llm::schema::ModelRequest,
            ) -> Result<ReceiverStream<ModelStreamEvent>> {
                tokio::time::sleep(self.delay).await;
                let (tx, rx) = mpsc::channel(2);
                let _ = tx.try_send(ev_text("slow"));
                let _ = tx.try_send(ev_stop());
                drop(tx);
                Ok(ReceiverStream::new(rx))
            }
        }
        // Without an interrupt channel (None arm of await_or_interrupt).
        let loop_ = Loop::new(
            Arc::new(SlowProvider {
                delay: Duration::from_millis(120),
            }),
            "mock",
        );
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "slow");

        // With an interrupt channel that never fires (Some arm + poll sleep).
        let loop_ = Loop::new(
            Arc::new(SlowProvider {
                delay: Duration::from_millis(120),
            }),
            "mock",
        );
        let (_tx, interrupt_rx) = mpsc::channel::<()>(1);
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                Some(interrupt_rx),
            )
            .await
            .unwrap();
        assert_eq!(text, "slow");
    }

    #[test]
    fn repair_partial_tool_args_normalizes_values() {
        // Empty string becomes an empty object.
        let mut args = serde_json::Value::String(String::new());
        repair_partial_tool_args(&mut args);
        assert_eq!(args, serde_json::Value::String("{}".to_string()));
        // Already valid → unchanged.
        let mut args = serde_json::Value::String("{\"a\":1}".to_string());
        repair_partial_tool_args(&mut args);
        assert_eq!(args, serde_json::Value::String("{\"a\":1}".to_string()));
        // Non-string values pass through.
        let mut args = serde_json::json!({"a": 1});
        repair_partial_tool_args(&mut args);
        assert_eq!(args, serde_json::json!({"a": 1}));
        // Unrepairable (not an object) → unchanged.
        let mut args = serde_json::Value::String("[1,2".to_string());
        repair_partial_tool_args(&mut args);
        assert_eq!(args, serde_json::Value::String("[1,2".to_string()));
        // Repaired in place.
        let mut args = serde_json::Value::String("{\"a\":1".to_string());
        repair_partial_tool_args(&mut args);
        assert_eq!(args, serde_json::Value::String("{\"a\":1}".to_string()));
    }

    #[test]
    fn size_error_matches_context_limit_prefix() {
        assert!(is_retryable_size_error(
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
        ));
        assert!(is_retryable_size_error(
            "[CTX_LIMIT] API request failed (HTTP 400). No response body."
        ));
    }

    #[test]
    fn size_error_ignores_unrelated_errors() {
        assert!(!is_retryable_size_error(
            "Authentication failed (401). Check your API key."
        ));
        assert!(!is_retryable_size_error(
            "Rate limited (429). The API is throttling requests."
        ));
        assert!(!is_retryable_size_error("Connection timed out"));
        assert!(!is_retryable_size_error(""));
    }

    #[test]
    fn duplicate_id_fallback_prefers_longer_args() {
        /// Simulates the duplicate-id fallback: merge `new_args` into `existing`.
        fn merge_args(existing: &str, new_args: &str) -> String {
            if new_args.len() > existing.len() {
                if let Some(suffix) = new_args.strip_prefix(existing) {
                    format!("{}{}", existing, suffix)
                } else {
                    new_args.to_string()
                }
            } else {
                existing.to_string()
            }
        }

        // Scenario 1: Normal incremental (each chunk extends previous)
        assert_eq!(merge_args("", "{\""), "{\"");
        assert_eq!(merge_args("{\"", "{\"path"), "{\"path");
        assert_eq!(
            merge_args("{\"path", "{\"path\":\"/etc/hosts\"}"),
            "{\"path\":\"/etc/hosts\"}"
        );

        // Scenario 2: Shorter/equal — keep existing (prevents data loss)
        let good = "{\"path\":\"/Users/ace/.future/agent/skills/future-web/SKILL.md\"}";
        assert_eq!(merge_args(good, "\"}"), good);
        assert_eq!(merge_args(good, good), good);
        assert_eq!(merge_args(good, ""), good);

        // Scenario 3: Longer non-prefix replacement
        assert_eq!(
            merge_args("{\"key2\":\"val2\"}", "{\"key\":\"val\",\"key2\":\"val2\"}"),
            "{\"key\":\"val\",\"key2\":\"val2\"}"
        );

        // Scenario 4: Partial → complete replacement
        assert_eq!(
            merge_args("{\"pa", "{\"path\":\"/etc/hosts\"}"),
            "{\"path\":\"/etc/hosts\"}"
        );
    }

    // ── coverage batch 14: residual run-loop arms ───────────────────────────

    /// Fails the LLM call after tripping the loop's interrupt flag, so the
    /// post-failure interrupt check (not the turn-top one) takes the exit.
    struct FailAndInterruptProvider {
        flag: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait::async_trait]
    impl LLMProvider for FailAndInterruptProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> Result<ReceiverStream<ModelStreamEvent>> {
            self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(anyhow!("boom"))
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_interrupt_during_error_retry_returns_partial() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = FailAndInterruptProvider { flag: flag.clone() };
        let config = crate::types::AgentConfig {
            max_retries: 3,
            ..Default::default()
        };
        let mut loop_ = Loop::new(Arc::new(provider), "mock").with_config(config);
        loop_.interrupt_flag = flag;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(text.is_empty(), "interrupted runs return no final text");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_reports_last_error_when_turn_limit_hit_after_failed_retry() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // Turn 0 fails once, the retry succeeds with a tool call (turn becomes
        // 1); the loop top then hits the turn limit. (The stale-last_error arm
        // was removed as dead by construction — see the limit check comment.)
        let provider = ScriptedProvider::new(vec![
            Script::Fail("late boom".to_string()),
            Script::Events(vec![
                ev_toolcall_start(0, "t1", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
        ]);
        let config = crate::types::AgentConfig {
            max_turns: 1,
            max_retries: 1,
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await;
        let error = result.unwrap_err();
        assert!(error.to_string().contains("turn limit"), "{error}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_verbose_handles_typed_text_events() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let _sink = tracing_sink();
        let provider =
            ScriptedProvider::new(vec![Script::Events(vec![ev_text("done"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.verbose = true;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn run_finalizes_pending_tool_call_when_stream_ends_early() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // toolcall_start with no toolcall_end and no stop: the post-loop sweep
        // finalizes the pending call, then the turn ends as incomplete.
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_toolcall_start(
            0, "t1", "echo", "{}",
        )])]);
        let loop_ = Loop::new(provider, "mock").with_config(crate::types::AgentConfig {
            max_retries: 0,
            ..Default::default()
        });
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_merges_repeated_toolcall_start_over_null_args() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // First chunk carries no tool_call payload (args stay Null); the
        // same-id repeat upgrades Null args to the real string via the
        // overwrite arm (the merge arm needs a String on both sides).
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "t1".into(),
                    name: "echo".into(),
                    arguments: None,
                    provider_metadata: Default::default(),
                },
                ev_toolcall_start(0, "t1", "echo", "{\"a\":1}"),
                // Repeat whose payload args are NOT a string: skipped over.
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "t1".into(),
                    name: "echo".into(),
                    arguments: Some(serde_json::json!({"a": 1})),
                    provider_metadata: Default::default(),
                },
                // Repeat with no payload at all: also skipped over.
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "t1".into(),
                    name: "echo".into(),
                    arguments: None,
                    provider_metadata: Default::default(),
                },
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        let tool_msg = messages
            .iter()
            .find(|m| m.role == "tool")
            .expect("tool result message");
        assert!(tool_msg.text().contains("echo"), "{}", tool_msg.text());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_stop_condition_ends_run_with_text() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider =
            ScriptedProvider::new(vec![Script::Events(vec![ev_text("stop here"), ev_stop()])]);
        let config = crate::types::AgentConfig {
            stop_condition: Some(Arc::new(|_msgs, text| text.contains("stop"))),
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock").with_config(config);
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "stop here");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn sleep_or_interrupt_channel_variants() {
        let loop_ = Loop::new(ScriptedProvider::new(vec![]), "mock");
        // Sender alive but silent: the step sleep elapses, then the deadline.
        let (_tx, mut rx) = mpsc::channel::<()>(1);
        let slept_through = loop_
            .sleep_or_interrupt(Duration::from_millis(5), Some(&mut rx))
            .await;
        assert!(!slept_through);
        // A queued interrupt wakes the sleep immediately.
        let (tx, mut rx) = mpsc::channel::<()>(1);
        tx.try_send(()).unwrap();
        let interrupted = loop_
            .sleep_or_interrupt(Duration::from_secs(60), Some(&mut rx))
            .await;
        assert!(interrupted);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn await_or_interrupt_returns_none_when_flag_pre_set() {
        let loop_ = Loop::new(ScriptedProvider::new(vec![]), "mock");
        loop_.abort();
        let out = loop_.await_or_interrupt(async { 42 }, None).await;
        assert_eq!(out, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_fills_empty_tool_id_from_delta() {
        // Keep the non-segmented control: a later delta may supply the id when
        // no start-time regeneration is involved.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: String::new(),
                    name: "echo".into(),
                    arguments: Some(serde_json::json!("{}")),
                    provider_metadata: Default::default(),
                },
                ModelStreamEvent::ToolInputDelta {
                    index: 0,
                    id: "t1".into(),
                    delta: String::new(),
                    snapshot: false,
                },
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(messages.iter().any(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall { id, .. } if id == "t1"))
        }));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_fills_empty_tool_id_for_segmented_storage() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: String::new(),
                    name: "echo".into(),
                    arguments: Some(serde_json::json!("{}")),
                    provider_metadata: Default::default(),
                },
                ModelStreamEvent::ToolInputDelta {
                    index: 0,
                    id: "t1".into(),
                    delta: String::new(),
                    snapshot: false,
                },
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext {
                    segmented_storage: true,
                    ..Default::default()
                },
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();

        let call_id = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .flat_map(|message| &message.content)
            .find_map(|block| match block {
                ContentBlock::ToolCall { id, .. } => Some(id.clone()),
                _ => None,
            })
            .expect("the tool call is in the history");
        assert!(!call_id.is_empty(), "segmented entries require an id");
        let result_id = messages
            .iter()
            .filter(|message| message.role == "tool")
            .flat_map(|message| &message.content)
            .find_map(|block| match block {
                ContentBlock::ToolResult { tool_call_id, .. } => Some(tool_call_id.clone()),
                _ => None,
            })
            .expect("the tool result is in the history");
        assert_eq!(result_id, call_id, "the result joins the regenerated id");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_handles_tool_input_end_without_start() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // ToolInputEnd with an index beyond the array exercises both the resize
        // and the get_or_insert_with creation arm.
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ToolInputEnd {
                    index: 3,
                    id: "t3".into(),
                    name: "echo".into(),
                    arguments: serde_json::Value::Null,
                    provider_metadata: Default::default(),
                },
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_builds_partial_assistant_with_reasoning_on_stream_error() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        // Reasoning followed by a stream error hits the partial-assistant path
        // with non-empty reasoning content.
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ModelStreamEvent::ReasoningStart { id: "r".into() },
            ModelStreamEvent::ReasoningDelta {
                id: "r".into(),
                text: "thinking".into(),
            },
            ModelStreamEvent::ReasoningEnd {
                id: "r".into(),
                provider_metadata: Default::default(),
            },
            ModelStreamEvent::Error {
                message: "boom".to_string(),
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let (_, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert!(messages.iter().any(|m| m.reasoning_text() == "thinking"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_merges_repeated_toolcall_start_with_provider_metadata() {
        // fd budget: this test builds a runtime and holds its own
        // descriptors while its neighbours do the same.
        crate::test_support::ensure_fd_headroom();
        let mut meta = crate::types::ProviderMetadata::new();
        meta.insert("openai".into(), serde_json::json!({"id": "call_1"}));
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "t1".into(),
                    name: "echo".into(),
                    arguments: Some(serde_json::json!("{}")),
                    provider_metadata: Default::default(),
                },
                // Same-id repeat with non-empty provider_metadata → merge arm.
                ModelStreamEvent::ToolInputStart {
                    index: 0,
                    id: "t1".into(),
                    name: "echo".into(),
                    arguments: Some(serde_json::json!("{\"a\":1}")),
                    provider_metadata: meta.clone(),
                },
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("done"), ev_stop()]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_limit_without_context_manager_fails_with_events() {
        let provider = ScriptedProvider::new(vec![Script::Fail(
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                .to_string(),
        )]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock").with_config(config);
        // No context_manager → provider-limit recovery is unavailable.
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| match event {
                        RunEvent::CompactionStarted { .. } => events.lock().push("started"),
                        RunEvent::CompactionFailed { .. } => events.lock().push("failed"),
                        _ => {}
                    }
                },
                None,
            )
            .await;
        assert!(result.is_err());
        assert_eq!(events.lock().as_slice(), ["started", "failed"]);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_limit_mid_turn_without_context_manager_fails() {
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "t1", "echo", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Fail(
                "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                    .to_string(),
            ),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let loop_ = Loop::new(provider, "mock")
            .with_tools(vec![echo_tool()])
            .with_config(config);
        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await;
        assert!(result.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn automatic_compaction_without_checkpoint_callback_skips_commit() {
        // Automatic compaction producing a checkpoint with no on_checkpoint
        // callback skips the commit (the closing-brace coverage point).
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 8191,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let messages = compactable_messages(20_000);
        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "ok");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_limit_commit_failure_emits_compaction_failed() {
        let provider = ScriptedProvider::new(vec![Script::Fail(
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                .to_string(),
        )]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let messages = compactable_messages(20_000);
        let result = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    on_checkpoint: Some(Arc::new(|_| Err(anyhow!("checkpoint commit failed")))),
                    ..Default::default()
                },
                noop_on_text,
                noop_on_event,
                None,
            )
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("checkpoint commit failed"));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_limit_unchanged_with_empty_messages_fails_no_progress() {
        // With nothing to compact, provider-limit recovery returns Unchanged and
        // reports "no progress" instead of looping.
        let provider = ScriptedProvider::new(vec![Script::Fail(
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                .to_string(),
        )]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 1,
            model: "mock".into(),
        });
        let result = loop_
            .run_streaming_with_messages(
                vec![],
                &StreamContext::default(),
                noop_on_text,
                noop_on_event,
                None,
            )
            .await;
        assert!(result.unwrap_err().to_string().contains("no progress"));
    }

    // ─── batch 3: projection fallbacks, evaluated log fields, catalog window ──

    /// Compatibility streams may omit a start frame or an id, so a block can
    /// exist with no matching (or an out-of-range) order entry, and an order
    /// entry can name an id that was never accumulated. Nothing may be dropped:
    /// the assistant message must stay API-valid for the next turn.
    #[test]
    fn assemble_assistant_content_keeps_blocks_that_the_event_order_could_not_place() {
        let reasoning = vec![
            AccumulatedReasoningBlock {
                id: "r-kept".into(),
                text: "thought".into(),
                ..Default::default()
            },
            // Declared but never given text or metadata.
            AccumulatedReasoningBlock {
                id: "r-empty".into(),
                ..Default::default()
            },
        ];
        let text = vec![
            AccumulatedTextBlock {
                id: "t-kept".into(),
                text: "answer".into(),
            },
            AccumulatedTextBlock {
                id: "t-empty".into(),
                text: String::new(),
            },
        ];
        let tools = vec![AgentToolCall {
            id: "c1".into(),
            name: "echo".into(),
            args: serde_json::json!({}),
            provider_metadata: Default::default(),
        }];
        let order = vec![
            AssistantBlockOrder::Reasoning("r-empty".into()),
            AssistantBlockOrder::Text("t-empty".into()),
            // Ids that were never accumulated, and an index past the tool list.
            AssistantBlockOrder::Reasoning("r-missing".into()),
            AssistantBlockOrder::Text("t-missing".into()),
            AssistantBlockOrder::Tool(9),
        ];

        let content = assemble_assistant_content(&order, &reasoning, &text, &tools);

        assert_eq!(
            content.len(),
            3,
            "empty blocks are skipped, unplaceable ones are kept: {content:?}"
        );
        assert!(matches!(content[0], ContentBlock::Reasoning { .. }));
        assert!(matches!(content[1], ContentBlock::Text { .. }));
        assert!(matches!(&content[2], ContentBlock::ToolCall { id, .. } if id == "c1"));
    }

    // ─── batch 3: projection fallbacks, evaluated log fields, catalog window ──

    /// Every verbose log field must be evaluable on the paths that report them:
    /// run start, every turn request, generation end, tool execution, per-turn
    /// usage and the final completion. Drives two turns (one with a tool) whose
    /// usage carries cache counters, so the accumulation assertions below are a
    /// real check of `process_usage_event`, not just a line visit.
    #[tokio::test(flavor = "current_thread")]
    async fn verbose_log_fields_are_evaluated_for_a_tool_turn_and_a_final_turn() {
        let _tracing = tracing_sink_at(tracing::Level::DEBUG);
        let usage = |prompt: i64, completion: i64, read: i64, write: i64| crate::types::Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            cache_read_tokens: Some(read),
            cache_write_tokens: Some(write),
            reasoning_tokens: None,
            credit_cost: Some(0.0),
            provider_metadata: None,
        };
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("working"),
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ev_toolcall_end(),
                ModelStreamEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(usage(20, 5, 7, 11)),
                },
            ]),
            Script::Events(vec![
                ev_text("final"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Stop,
                    usage: Some(usage(50, 17, 19, 23)),
                },
            ]),
        ]);
        let mut loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        loop_.verbose = true;
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "final");
        let read = |counter: &std::sync::atomic::AtomicI64| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        // Both turns are reported and accumulated, cache counters included.
        // (`prompt` must cover its own cache counters — no single request can be
        // served more cached bytes than it had prompt, and the fixtures are
        // shaped like a real report so that invariant is never faked away.)
        assert_eq!(read(&loop_.cumulative_input_tokens), 20 + 50);
        assert_eq!(read(&loop_.cumulative_output_tokens), 5 + 17);
        assert_eq!(read(&loop_.cumulative_cache_read_tokens), 7 + 19);
        assert_eq!(read(&loop_.cumulative_cache_write_tokens), 11 + 23);
    }

    /// One request whose usage reaches the loop three times is one request and
    /// must add one record.
    ///
    /// The numbers are the shape measured on `future/kimi-k3.1-pro`
    /// (2026-10-26): a coarse frame without cache counters whose prompt is 15%
    /// larger, then the provider's real block (delivered on the finish chunk and
    /// repeated in the trailing empty-choices chunk — the chat adapter reads the
    /// top-level copy, see `openai_chat::tests::the_future_gateway_reports_one_requests_usage_three_times`).
    /// Counting the coarse frame as well is what reported a 99.9%-cached session
    /// as a 46% one.
    #[tokio::test(flavor = "current_thread")]
    async fn one_request_reporting_usage_three_times_is_counted_once() {
        let coarse = crate::types::Usage {
            prompt_tokens: 607_162,
            completion_tokens: 271,
            total_tokens: 607_433,
            credit_cost: Some(7.911_534),
            ..Default::default()
        };
        let detailed = crate::types::Usage {
            prompt_tokens: 526_759,
            completion_tokens: 351,
            total_tokens: 527_110,
            cache_read_tokens: Some(526_336),
            cache_write_tokens: Some(256),
            reasoning_tokens: Some(1),
            credit_cost: Some(0.713_603_8),
            ..Default::default()
        };
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("answer"),
            ModelStreamEvent::Usage(coarse.clone()),
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: Some(detailed.clone()),
            },
            // The trailing `choices: []` frame the gateway sends after the
            // finish chunk carries the same block again.
            ModelStreamEvent::Usage(detailed.clone()),
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "answer");
        let read = |counter: &std::sync::atomic::AtomicI64| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        // The detailed block wins: it is the provider's own count and the only
        // one that explains the request.
        assert_eq!(read(&loop_.cumulative_input_tokens), 526_759);
        assert_eq!(read(&loop_.cumulative_output_tokens), 351);
        assert_eq!(read(&loop_.cumulative_cache_read_tokens), 526_336);
        assert_eq!(read(&loop_.cumulative_cache_write_tokens), 256);
        // One request, one cost — and the real one, not the coarse estimate.
        assert!((*loop_.cumulative_cost.lock() - 0.713_603_8).abs() < f64::EPSILON);
        let rate = crate::models::cache_hit_rate(
            read(&loop_.cumulative_input_tokens),
            read(&loop_.cumulative_cache_read_tokens),
        )
        .expect("a session with prompt tokens has a hit rate");
        assert!(rate > 0.999, "the real cache hit rate is 99.9%, got {rate}");
        // The invariant the double counting broke: cached bytes are part of the
        // prompt, never a second prompt on top of it.
        assert!(
            read(&loop_.cumulative_cache_read_tokens) + read(&loop_.cumulative_cache_write_tokens)
                <= read(&loop_.cumulative_input_tokens)
        );
    }

    /// `Usage` and `Finish { usage }` are two deliveries of the same meter for
    /// one request (a provider that reports usage both on a standalone chunk and
    /// on its terminal frame): the call is charged once, not twice.
    #[tokio::test(flavor = "current_thread")]
    async fn usage_and_finish_usage_for_one_call_are_counted_once() {
        let block = crate::types::Usage {
            prompt_tokens: 1_000,
            completion_tokens: 50,
            total_tokens: 1_050,
            cache_read_tokens: Some(900),
            cache_write_tokens: Some(100),
            credit_cost: Some(0.25),
            ..Default::default()
        };
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("answer"),
            ModelStreamEvent::Usage(block.clone()),
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: Some(block),
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        let read = |counter: &std::sync::atomic::AtomicI64| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        assert_eq!(read(&loop_.cumulative_input_tokens), 1_000);
        assert_eq!(read(&loop_.cumulative_output_tokens), 50);
        assert_eq!(read(&loop_.cumulative_cache_read_tokens), 900);
        assert_eq!(read(&loop_.cumulative_cache_write_tokens), 100);
        assert!((*loop_.cumulative_cost.lock() - 0.25).abs() < f64::EPSILON);
    }

    /// The guard above must not collapse a *turn* into one record: two LLM calls
    /// in one turn (a tool round-trip and its follow-up) are two requests and
    /// two records.
    #[tokio::test(flavor = "current_thread")]
    async fn two_calls_in_one_turn_are_counted_twice() {
        let block = |prompt: i64, cache_read: i64| crate::types::Usage {
            prompt_tokens: prompt,
            completion_tokens: 5,
            total_tokens: prompt + 5,
            cache_read_tokens: Some(cache_read),
            cache_write_tokens: Some(0),
            credit_cost: Some(0.5),
            ..Default::default()
        };
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("working"),
                ev_toolcall_start(0, "c1", "echo", "{}"),
                ev_toolcall_end(),
                ModelStreamEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(block(400, 300)),
                },
            ]),
            Script::Events(vec![
                ev_text("final"),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Stop,
                    usage: Some(block(600, 500)),
                },
            ]),
        ]);
        let loop_ = Loop::new(provider, "mock").with_tools(vec![echo_tool()]);
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "final");
        let read = |counter: &std::sync::atomic::AtomicI64| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        assert_eq!(read(&loop_.cumulative_input_tokens), 400 + 600);
        assert_eq!(read(&loop_.cumulative_output_tokens), 5 + 5);
        assert_eq!(read(&loop_.cumulative_cache_read_tokens), 300 + 500);
        assert!((*loop_.cumulative_cost.lock() - 1.0).abs() < 1e-12);
    }

    /// A mid-stream provider failure must log the accumulated prefix and record a
    /// stable client-visible category. A gateway timeout is `request_timeout`,
    /// *not* the generic `model_response_error`: an orchestrator decides whether
    /// to resume from that code.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stream_error_logs_its_fields_and_records_a_timeout_category() {
        let _tracing = tracing_sink_at(tracing::Level::DEBUG);
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("partial"),
            ModelStreamEvent::Error {
                message: "[RESPONSE_TIMEOUT] the gateway gave up".to_string(),
            },
        ])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.verbose = true;
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .expect("a hard stream error ends the run with a partial answer, not an Err");

        // The partial prefix reaches the conversation (so the next run can
        // continue from it) and is measured in the truncation record, while the
        // run's return value stays empty: `text` is the *completed* answer.
        assert!(text.is_empty());
        let last = messages.last().expect("the partial assistant message");
        assert_eq!(last.role, "assistant");
        assert!(last.text().contains("partial"), "{:?}", last.text());
        let truncation = loop_
            .stream_truncation
            .lock()
            .clone()
            .expect("the truncated run records why");
        assert_eq!(truncation.detected_by, "request_timeout");
        assert_eq!(truncation.output_len, "partial".len());
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    /// The catalog window is provider authority: a session template can be stale
    /// (the user just switched to a model with a different window), and the loop
    /// must refresh the compaction budget from the registry before every request.
    /// With the stale 8 k template a 26 k-token conversation needs a checkpoint;
    /// the catalog's 200 k window means none is written and no summary is bought.
    #[tokio::test(flavor = "current_thread")]
    async fn the_catalog_context_window_replaces_a_stale_session_template() {
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![crate::models::Model {
                    id: "deepseek-chat".to_string(),
                    name: "DeepSeek Chat".to_string(),
                    provider: "deepseek".to_string(),
                    api: "chat".to_string(),
                    base_url: "https://api.deepseek.com".to_string(),
                    context_window: 200_000,
                    max_tokens: 32_000,
                    input: vec!["text".to_string()],
                    output: vec!["text".to_string()],
                    cost: crate::models::Cost {
                        input: 1.0,
                        output: 2.0,
                        cache_read: 0.0,
                        cache_write: 0.0,
                    },
                    ..Default::default()
                }],
                r#"{"deepseek":{"type":"api_key","key":"k"}}"#,
            ),
        ));
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider.clone(), "deepseek-chat");
        loop_.model_ref = "deepseek/deepseek-chat".to_string();
        loop_.model_registry = Some(registry.clone());
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 1_000,
            model: "stale-template".into(),
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(120_000),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        let observed = events.lock().clone();
        assert!(
            observed.is_empty(),
            "the 200k catalog window must replace the stale 8k template: {observed:?}"
        );
        assert_eq!(
            provider
                .summary_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "no checkpoint means no handoff summary"
        );

        // The other direction, and the discriminating one: the *same* conversation
        // against a tiny catalog entry is refused, because the guard compares against
        // the window the catalog reports. With the 200k template still in force the
        // request would fit, so this can only pass if the refresh ran.
        let tiny = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![crate::models::Model {
                    id: "deepseek-chat".to_string(),
                    name: "DeepSeek Chat".to_string(),
                    provider: "deepseek".to_string(),
                    api: "chat".to_string(),
                    base_url: "https://api.deepseek.com".to_string(),
                    context_window: 1_000,
                    max_tokens: 512,
                    input: vec!["text".to_string()],
                    output: vec!["text".to_string()],
                    cost: crate::models::Cost {
                        input: 1.0,
                        output: 2.0,
                        cache_read: 0.0,
                        cache_write: 0.0,
                    },
                    ..Default::default()
                }],
                r#"{"deepseek":{"type":"api_key","key":"k"}}"#,
            ),
        ));
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider.clone(), "deepseek-chat");
        loop_.model_ref = "deepseek/deepseek-chat".to_string();
        loop_.model_registry = Some(tiny);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 200_000,
            model: "large-template".into(),
        });
        let result = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await;
        let error = result.expect_err(
            "the 1k catalog window must replace the 200k template, so the same \
             conversation no longer fits",
        );
        // The refresh shrinks the budget, so the run now refuses through the
        // compaction/capacity guards instead of sending the oversized request.
        let message = error.to_string();
        assert!(
            message.contains("budget exceeded") || message.contains("exceeds model capacity"),
            "expected a budget/capacity refusal, got: {message}"
        );

        // An empty canonical reference resolves to nothing, so the manager's own
        // numbers stay in force and the run still has to work end to end.
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "deepseek-chat");
        loop_.model_ref = String::new();
        loop_.model_registry = Some(registry.clone());
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 200_000,
            model: "template".into(),
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "ok");
        // The empty reference is resolved through the registry's own default, so
        // the fallback line above is what makes this run still get a real budget
        // instead of silently keeping the template's numbers.
        assert!(
            registry.read().resolve_request_target("").is_some(),
            "the registry resolves an empty reference to its default model"
        );
    }

    /// A direct/ephemeral `Loop` has no canonical model reference, so pricing must
    /// fall back to the loop's own model name — otherwise a one-off run reports a
    /// zero cost for a model the catalog prices.
    #[tokio::test(flavor = "current_thread")]
    async fn an_empty_model_reference_prices_the_loop_model_name() {
        let provider = ScriptedProvider::new(vec![usage_script(1_000_000, 1_000_000)]);
        let mut loop_ = Loop::new(provider, "deepseek-chat");
        loop_.model_ref = String::new();
        loop_.model_registry = Some(priced_registry(vec![crate::models::Model {
            id: "deepseek-chat".to_string(),
            name: "DeepSeek Chat".to_string(),
            provider: "deepseek".to_string(),
            api: "chat".to_string(),
            base_url: "https://api.deepseek.com".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            cost: crate::models::Cost {
                input: 1.0,
                output: 2.0,
                cache_read: 0.0,
                cache_write: 0.0,
            },
            ..Default::default()
        }]));
        let (text, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "answer");
        // 1M input at 1.0/M + 1M output at 2.0/M.
        let cost = *loop_.cumulative_cost.lock();
        assert!((cost - 3.0).abs() < 1e-9, "estimated cost was {cost}");
        assert!(loop_.cumulative_cost_split.lock().input > 0.0);
    }

    /// The provider-calibrated economic trigger and the local hard-admission
    /// check must not leave an unrecoverable band between them. This is the
    /// Android supervisor session shape: local estimation is 1.19x the
    /// provider count, so the economic trigger has not fired while the request
    /// admission guard would reject it before reaching the provider.
    #[tokio::test(flavor = "current_thread")]
    async fn admission_dead_zone_compaction_uses_the_android_session_shape() {
        const WINDOW: i32 = 262_144;
        const FIXED: u64 = 25_671;
        const OUTPUT_RESERVE: u64 = 32_768;
        const LOCAL_TOTAL: u64 = 230_672;
        const PROVIDER_TOTAL: u64 = 194_000;
        const ADMISSION_LIMIT: u64 = 227_328;

        // Four ASCII characters per estimated token make the system text
        // 25 670 tokens; serializing the empty tool list adds one more. The
        // resulting fixed input is exactly 25 671, standing in for system +
        // skills + tool definitions because the budget code sees their sum.
        let system = "s".repeat((FIXED - 1) as usize * 4);
        let budget_for = |messages: &[AgentMessage]| {
            let mut prompt = crate::compaction::project_prompt_context(
                messages,
                None,
                Some(PROVIDER_TOTAL),
                WINDOW as u64,
            );
            crate::compaction::set_request_budget(&mut prompt, &system, &[], OUTPUT_RESERVE as i32);
            prompt
        };

        // Size the removable tool result so the complete request is exactly the
        // measured local total rather than merely crossing the same threshold.
        let base_total = budget_for(&compactable_messages(0))
            .usage
            .estimated_input_tokens;
        let output_bytes = usize::try_from((LOCAL_TOTAL - base_total) * 4).unwrap();
        let messages = compactable_messages(output_bytes);
        let mut prompt = budget_for(&messages);
        prompt.usage.prompt_anchor = Some(crate::compaction::PromptAnchor {
            provider_tokens: PROVIDER_TOTAL,
            local_estimate: LOCAL_TOTAL,
        });
        assert_eq!(prompt.usage.fixed_input_tokens, FIXED);
        assert_eq!(prompt.usage.output_reserve_tokens, OUTPUT_RESERVE);
        assert_eq!(prompt.usage.estimated_input_tokens, LOCAL_TOTAL);
        assert_eq!(prompt.usage.admission_estimate(LOCAL_TOTAL), PROVIDER_TOTAL);

        let (reserve_tokens, keep_recent_tokens) = crate::compaction::context_token_budgets(WINDOW);
        let manager = crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens,
            keep_recent_tokens,
            context_window: WINDOW,
            model: "deepseek-flash".into(),
        };
        assert_eq!(manager.input_limit(&prompt), ADMISSION_LIMIT);
        assert_eq!(manager.effective_trigger(&prompt), 209_715);
        assert!(PROVIDER_TOTAL < manager.effective_trigger(&prompt));
        assert!(!manager.admits(&prompt.usage, LOCAL_TOTAL));

        let mut model = priced_model("deepseek-flash", 0.0, 0.0);
        model.context_window = WINDOW;
        model.max_tokens = OUTPUT_RESERVE as i32;
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("admitted after compaction"),
            ev_stop(),
        ])]);
        let mut loop_ = Loop::new(provider.clone(), "test/deepseek-flash");
        loop_.model_registry = Some(priced_registry(vec![model]));
        loop_.context_manager = Some(manager);
        loop_
            .last_prompt_tokens
            .store(PROVIDER_TOTAL as i64, std::sync::atomic::Ordering::Relaxed);
        *loop_.prompt_anchor.lock() = prompt.usage.prompt_anchor;

        // Use the durable path as the real session does, so the test covers the
        // journal gate and the semantic planner as well as the final guard.
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    system_prompt: system,
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store, "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "deepseek-flash"}),
                    )),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .expect("the admission dead zone must compact, not reject the run");

        assert_eq!(text, "admitted after compaction");
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_committed"]
        );
        assert_eq!(
            provider
                .summary_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the forced pre-admission compaction ran exactly once"
        );
        assert_eq!(provider.requests.lock().len(), 1);
        let checkpoint = loop_.active_checkpoint.lock().clone().unwrap();
        assert_eq!(checkpoint.tokens_before, LOCAL_TOTAL);
        assert!(checkpoint.tokens_after <= ADMISSION_LIMIT);
        assert!(
            loop_
                .current_request_estimate
                .load(std::sync::atomic::Ordering::Relaxed)
                <= ADMISSION_LIMIT as i64,
            "the request sent after compaction must pass the same local guard"
        );
    }

    /// The post-preparation capacity guard is the last line of defence: automatic
    /// compaction may be gated off, and a projection that still does not fit the
    /// window must be refused here rather than sent to the provider.
    #[tokio::test(flavor = "current_thread")]
    async fn a_projection_that_still_exceeds_the_window_is_refused() {
        let provider = ScriptedProvider::new(vec![]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8_192,
            model: "mock".into(),
        });
        let error = loop_
            .run_streaming_with_messages(
                compactable_messages(400_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("exceeds model capacity"),
            "{error}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn post_compaction_admission_failure_recommends_reset_or_fork() {
        let provider = ScriptedProvider::new(vec![]);
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8_192,
            model: "mock".into(),
        });
        *loop_.active_checkpoint.lock() = Some(crate::compaction::ContextCheckpoint {
            entry_id: "checkpoint-entry".into(),
            checkpoint_id: "cp-existing".into(),
            covered_from_entry_id: None,
            cutoff_entry_id: None,
            summary: vec![ContentBlock::text("an earlier compaction")],
            protected_entry_ids: Vec::new(),
            tokens_before: 100,
            tokens_after: 50,
            trigger: crate::compaction::CompactionTrigger::Manual,
            phase: Some(crate::compaction::CompactionPhase::Standalone),
            algorithm_version: "test".into(),
            summary_outcome: None,
            model: "mock".into(),
            context_window: 8_192,
            created_at: chrono::Utc::now(),
        });

        let error = loop_
            .run_streaming_with_messages(
                compactable_messages(400_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("context remains too large after compaction"),
            "{message}"
        );
        assert!(
            message.contains("fork from an earlier message"),
            "{message}"
        );
        assert!(message.contains("reset the session"), "{message}");
        assert!(message.contains("start a new session"), "{message}");
        assert!(
            !message.contains("reduce input or compact history"),
            "{message}"
        );
        assert!(provider.requests.lock().is_empty());
    }

    /// A handoff summary is a billed model call: its final usage chunk must reach
    /// the session's counters once (prompt, completion and the cache split), even
    /// when the model has no price on file — a zero-priced summary must not look
    /// like no request was made. The main call reports no usage here, so every
    /// counter holds exactly the summary's chunk.
    #[tokio::test(flavor = "current_thread")]
    async fn a_compaction_summary_usage_is_charged_once() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        provider
            .summary_usage
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        assert_eq!(
            provider
                .summary_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the compaction asked for exactly one handoff summary"
        );
        let read = |counter: &std::sync::atomic::AtomicI64| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        assert_eq!(read(&loop_.cumulative_input_tokens), 1_000_000);
        assert_eq!(read(&loop_.cumulative_output_tokens), 500_000);
        assert_eq!(read(&loop_.cumulative_cache_read_tokens), 4);
        assert_eq!(read(&loop_.cumulative_cache_write_tokens), 6);
        // The provider's own `credit_cost` is authoritative and is charged once,
        // never per progressive chunk.
        assert_eq!(*loop_.cumulative_cost.lock(), 0.5);
    }

    /// A handoff summary is a billed model call, so it has to reach the run's
    /// journal as a `usage` event exactly like a normal request.
    ///
    /// The session's per-category cost split is rebuilt from the journal
    /// (`RpcSession::replay_cost_split` → `pricing_event_payloads`, which reads
    /// only `usage`/`model_changed` rows), and for a record written before the
    /// split was persisted that replay is the only source of the breakdown. A
    /// summary charged to the counters but never journaled therefore leaves the
    /// rebuilt split short by a whole request, and it is then cached with
    /// `cost_split_complete = true`, so the understatement is permanent (h1-C2).
    #[tokio::test(flavor = "current_thread")]
    async fn a_compaction_summary_is_journaled_as_a_usage_event() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        provider
            .summary_usage
            .store(true, std::sync::atomic::Ordering::Relaxed);
        provider
            .summary_unpriced
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        // The main call reports no usage, so every journaled `usage` event in
        // this run can only come from the summary the compaction requested.
        let journaled = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let record = journaled.clone();
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                move |event| {
                    if let RunEvent::Model(ModelStreamEvent::Usage(usage)) = &event {
                        record
                            .lock()
                            .push((usage.prompt_tokens, usage.completion_tokens));
                    }
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        let recorded = journaled.lock().clone();
        assert_eq!(
            recorded,
            vec![(1_000_000, 500_000)],
            "the summary request must be journaled once, with the usage it charged"
        );
    }

    /// A summary whose provider reports usage *without* a price still has to be
    /// priced from the catalog: dropping it would make a paid summarisation look
    /// free. With no registry entry the estimate is zero, so the run must not
    /// invent a cost either — the counters are the evidence the request happened.
    #[tokio::test(flavor = "current_thread")]
    async fn a_summary_without_a_credit_cost_is_estimated_from_the_catalog() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        provider
            .summary_usage
            .store(true, std::sync::atomic::Ordering::Relaxed);
        provider
            .summary_unpriced
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        // No price on file for the model: the estimate is zero rather than a
        // made-up charge, but the summary's tokens are still accounted for.
        assert_eq!(*loop_.cumulative_cost.lock(), 0.0);
        assert_eq!(
            loop_
                .cumulative_input_tokens
                .load(std::sync::atomic::Ordering::Relaxed),
            1_000_000
        );
    }

    /// A provider that ends its stream with `FinishReason::Error` is a truncated
    /// run whose category is `finish_error` — not the generic model-response
    /// error — so an orchestrator can tell a provider-side failure from a
    /// malformed payload.
    #[tokio::test(flavor = "current_thread")]
    async fn a_finish_error_reason_is_classified_as_finish_error() {
        let provider = ScriptedProvider::new(vec![Script::Events(vec![
            ev_text("cut"),
            ModelStreamEvent::Finish {
                reason: FinishReason::Error,
                usage: None,
            },
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let (_, _) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        let truncation = loop_
            .stream_truncation
            .lock()
            .clone()
            .expect("the error finish is a truncation");
        assert_eq!(truncation.detected_by, "finish_error");
        assert!(loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    /// The pump task must notice that the consumer dropped the stream: a send
    /// into a closed channel ends the task instead of leaving it waiting for a
    /// reader that will never come back. The interrupt drops the receiver while a
    /// timed event is still pending, then the runtime is advanced so the task
    /// really reaches the failing send.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_timed_stream_stops_sending_when_the_run_drops_the_receiver() {
        let provider = ScriptedProvider::new(vec![Script::TimedEvents(vec![
            (Duration::from_millis(0), ev_text("early")),
            (Duration::from_secs(30), ev_text("never delivered")),
        ])]);
        let loop_ = Loop::new(provider, "mock");
        let flag = loop_.interrupt_flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let (text, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .unwrap();

        // The interrupted stream delivers no completed answer, but the prefix it
        // had already received survives in the conversation.
        assert!(text.is_empty());
        assert_eq!(messages[1].text(), "early");
        // Let the pump task reach its second send into the dropped receiver.
        tokio::time::advance(Duration::from_secs(31)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }

    /// A journal-backed compaction records a receipt the first time and *replays*
    /// it the second: the loop must adopt the cached preparation and must not
    /// announce a second `CompactionCommitted`. This is the only place the loop
    /// consumes an `Admission::Replayed` ticket, so without it the idempotency
    /// contract is untested at its real call site.
    #[tokio::test(flavor = "current_thread")]
    async fn a_replayed_compaction_receipt_is_adopted_without_a_second_commit() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let messages = compactable_messages(26_000);
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();
        let manager = || crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        };

        let run = |label: &'static str| {
            let provider =
                ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
            let mut loop_ = Loop::new(provider, "mock");
            loop_.context_manager = Some(manager());
            let messages = messages.clone();
            let journal = crate::compaction::CompactionJournal::new(
                store.clone(),
                crate::session::SessionPersistence::new(store.clone(), "s".into()),
                "s".into(),
                serde_json::json!({"model": "mock"}),
            );
            let committed = Arc::new(parking_lot::Mutex::new(0usize));
            let counter = committed.clone();
            async move {
                let (text, _) = loop_
                    .run_streaming_with_messages(
                        messages,
                        &StreamContext {
                            compaction_journal: Some(journal),
                            on_checkpoint: Some(Arc::new(|_| Ok(()))),
                            ..Default::default()
                        },
                        noop_on_text,
                        move |event| {
                            if matches!(event, RunEvent::CompactionCommitted { .. }) {
                                *counter.lock() += 1;
                            }
                        },
                        None,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{label} run failed: {error}"));
                (text, *committed.lock())
            }
        };

        let (text, committed) = run("first").await;
        assert_eq!(text, "ok");
        assert_eq!(committed, 1, "the first run commits its checkpoint");

        // Same history, same policy: the receipt is replayed, so the second run
        // must not pay for a second summary or announce a second commit.
        let (text, committed) = run("second").await;
        assert_eq!(text, "ok");
        assert_eq!(committed, 0, "a replayed receipt is not a new commit");
    }

    /// A prompt can cross the *journal* gating threshold while still fitting the
    /// model: `effective_trigger = min(window - reserve, input_limit)` is below
    /// `input_limit` whenever `reserve_tokens` exceeds the output reserve plus the
    /// margin, and a lone oversized user input has no compactable boundary. The
    /// receipt must then be closed with `checkpoint: null` so a second run does not
    /// replay a compaction that never produced a checkpoint.
    #[tokio::test(flavor = "current_thread")]
    async fn a_ticket_is_closed_without_a_checkpoint_when_nothing_could_be_compacted() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        // One lone user input: there is no older turn to summarise.
        let mut lone =
            crate::types::AgentMessage::new_user("user", serde_json::json!("x".repeat(27_000)));
        lone.ensure_journal_entry_id();
        let messages = vec![lone];
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            // Above the 512-token margin, so the economic trigger sits below the
            // hard input limit and the receipt is claimed.
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "ok");
        // No checkpoint was needed, so nothing was adopted and nothing announced.
        assert!(loop_.active_checkpoint.lock().is_none());
        let observed = events.lock().clone();
        assert!(
            observed.is_empty(),
            "a receipt closed without a checkpoint must not announce one: {observed:?}"
        );

        // A second run over the same journal and policy replays that receipt. The
        // recorded answer was "nothing to compact", so the replay must stay a
        // no-op — no checkpoint, no lifecycle event — while the turn itself still
        // runs (the receipt answers the compaction question, not the request).
        let mut lone_again =
            crate::types::AgentMessage::new_user("user", serde_json::json!("x".repeat(27_000)));
        lone_again.ensure_journal_entry_id();
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        let mut again = Loop::new(provider, "mock");
        again.context_manager = loop_.context_manager.clone();
        let replayed_events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = again
            .run_streaming_with_messages(
                vec![lone_again],
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let replayed_events = replayed_events.clone();
                    move |event| record_compaction_event(&replayed_events, event)
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            text, "ok",
            "a replayed 'nothing to compact' receipt still runs the turn"
        );
        assert!(again.active_checkpoint.lock().is_none());
        let replayed = replayed_events.lock().clone();
        assert!(
            replayed.is_empty(),
            "a replayed receipt must not announce a compaction: {replayed:?}"
        );
        // The discriminating check: a *fresh* claim would insert its own receipt
        // row (and a replay is the only other way this run can succeed, since the
        // row for this key already exists). One completed receipt means the second
        // run read the recorded answer instead of claiming again.
        assert_eq!(
            store
                .storage()
                .unwrap()
                .db
                .call(|db| {
                    Ok(db.query_row(
                        "SELECT COUNT(*) FROM compaction_operations WHERE session_id='s' \
                         AND state='completed'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )?)
                })
                .unwrap(),
            1,
            "the replay must reuse the recorded receipt, not claim a second one"
        );
    }

    /// The provider-limit recovery path with a durable journal: the checkpoint
    /// computed for the retry must be committed through its *ticket* and announced,
    /// and the recovery receipt is what makes the retry idempotent. Without a
    /// journal (the existing test) none of that exists, which is why these arms
    /// were never reached.
    #[tokio::test(flavor = "current_thread")]
    async fn a_provider_limit_recovery_commits_its_checkpoint_through_the_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let messages = compactable_messages(20_000);
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let provider = ScriptedProvider::new(vec![
            Script::Fail(
                "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                    .to_string(),
            ),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(text, "recovered");
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_committed"],
            "the recovered checkpoint is committed and announced once"
        );
        assert!(
            loop_.active_checkpoint.lock().is_some(),
            "the loop adopts the checkpoint it just committed"
        );
    }

    /// A provider-limit recovery that computes a checkpoint it cannot commit:
    /// the receipt is marked failed, the failure is announced once, and the loop
    /// returns the error without adopting the checkpoint. The retry after the
    /// failure must refuse on the recorded receipt and announce nothing, so a
    /// broken store can never be turned into a silent duplicate compaction.
    #[tokio::test(flavor = "current_thread")]
    async fn a_provider_limit_recovery_whose_receipt_cannot_be_committed_fails_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let entries = compactable_messages(20_000)
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let ctx_limit =
            "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                .to_string();
        let provider = ScriptedProvider::new(vec![
            Script::Fail(ctx_limit.clone()),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let persistence = crate::session::SessionPersistence::new(store.clone(), "s".into());
        persistence.fail_next_commit();
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let error = loop_
            .run_streaming_with_messages(
                compactable_messages(20_000),
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        persistence,
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("injected run commit failure"), "{error}");
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_failed"]
        );
        assert!(
            loop_.active_checkpoint.lock().is_none(),
            "the recovery must not adopt a checkpoint it could not commit"
        );

        // A fresh store handle over the same database: the failure is durable, so
        // the next recovery refuses on the receipt and announces no new attempt.
        let reopened = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let retry_provider = ScriptedProvider::new(vec![
            Script::Fail(ctx_limit),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let mut retry = Loop::new(retry_provider, "mock").with_config(crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        });
        retry.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 1,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let retry_events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let retry_error = retry
            .run_streaming_with_messages(
                compactable_messages(20_000),
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        reopened.clone(),
                        crate::session::SessionPersistence::new(reopened.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let retry_events = retry_events.clone();
                    move |event| record_compaction_event(&retry_events, event)
                },
                None,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            retry_error.contains("compaction_previous_failed"),
            "a failed receipt must refuse a retry instead of replaying it: {retry_error}"
        );
        assert_eq!(
            retry_events.lock().as_slice(),
            ["compaction_failed"],
            "a refused recovery announces the failure but never a compaction it did not start"
        );
    }

    /// A provider-limit retry whose history offers no boundary at all must stop
    /// with a specific error rather than retrying the same oversized request until
    /// the retry budget runs out. (This is the *other* outcome of the recovery
    /// step: the committed case is above, this is the refusal. The
    /// `Unchanged`-with-a-ticket arm is unreachable from here — see the module
    /// record's `unreachable-by-construction` row — because a `ProviderContextLimit`
    /// trigger is not threshold-gated, so the planner refuses with
    /// `NoValidBoundary` instead of returning `Unchanged`.)
    #[tokio::test(flavor = "current_thread")]
    async fn a_provider_limit_recovery_without_a_boundary_refuses_instead_of_looping() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        let mut lone =
            crate::types::AgentMessage::new_user("user", serde_json::json!("x".repeat(27_000)));
        lone.ensure_journal_entry_id();
        let messages = vec![lone];
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let provider = ScriptedProvider::new(vec![Script::Fail(
            "[CTX_LIMIT] maximum context length".to_string(),
        )]);
        let config = crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        };
        let mut loop_ = Loop::new(provider, "mock").with_config(config);
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: false,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let error = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("no valid journal boundary"),
            "a history with no boundary must be refused with a specific reason: {error}"
        );
        // A refusal that never got as far as a plan announces only the failure —
        // no phantom "started" for work that was never attempted.
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_failed"],
            "a refused receipt is announced as a failure, not a commit"
        );
        assert!(loop_.active_checkpoint.lock().is_none());
    }
    /// The summary text is used **verbatim**: there is no template validation
    /// anywhere between the model's answer and the checkpoint. That is what makes
    /// the `InvalidSummary` arm in this loop unreachable from a "bad template"
    /// summary, and it is the falsifier for that claim — introduce a section check
    /// that reports `InvalidSummary` and this test fails, because the committed
    /// checkpoint would no longer carry the marker text.
    #[tokio::test(flavor = "current_thread")]
    async fn a_summary_that_matches_no_documented_section_is_used_verbatim() {
        const MARKER: &str = "THIS-SUMMARY-MATCHES-NO-SECTION-AT-ALL";
        let provider = ScriptedProvider::new(vec![Script::Events(vec![ev_text("ok"), ev_stop()])]);
        *provider.summary_text.lock() = Some(MARKER.to_string());
        let mut loop_ = Loop::new(provider.clone(), "mock");
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let checkpoints = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (text, _) = loop_
            .run_streaming_with_messages(
                compactable_messages(26_000),
                &StreamContext::default(),
                noop_on_text,
                {
                    let checkpoints = checkpoints.clone();
                    let events = events.clone();
                    move |event| {
                        if let RunEvent::CompactionCommitted { checkpoint, .. } = &event {
                            checkpoints.lock().push(checkpoint.clone());
                        }
                        record_compaction_event(&events, event);
                    }
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            text, "ok",
            "a summary with no sections must not fail the run"
        );
        assert_eq!(
            events.lock().as_slice(),
            ["compaction_started", "compaction_committed"],
            "an unstructured summary is committed, not reported as a failure"
        );
        let checkpoints = checkpoints.lock();
        let checkpoint = checkpoints.first().expect("the compaction committed");
        assert_eq!(
            checkpoint
                .summary_outcome
                .as_ref()
                .map(|outcome| outcome.status),
            Some(crate::compaction::CompactionSummaryStatus::Generated),
            "the model's text was accepted as a summary rather than refused"
        );
        let summary = serde_json::to_string(&checkpoint.summary).unwrap();
        assert!(
            summary.contains(MARKER),
            "the model's text must reach the checkpoint unchanged: {summary}"
        );
    }

    /// A provider-limit recovery must claim its **own** receipt, even when an
    /// automatic attempt in the same run already recorded a "nothing to compact"
    /// receipt over the same journal input. The claim key is
    /// `hash(input_hash, policy)` and the policy JSON carries `trigger` and `phase`,
    /// so the two attempts are distinct operations; if that stopped being true the
    /// recovery would replay the automatic answer, return `Unchanged`, and fail the
    /// run with "no progress after provider limit" instead of doing the recovery at
    /// all. This test is the falsifier: it asserts the recovery claimed a *second*
    /// receipt (two rows over one input digest) and that the run did not take the
    /// replay path.
    #[tokio::test(flavor = "current_thread")]
    async fn a_provider_limit_recovery_claims_its_own_receipt_not_the_automatic_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::session::Manager::new(dir.path().to_owned()));
        // One lone oversized input: the automatic attempt can claim but has no
        // compactable boundary, so it closes its receipt with `checkpoint: null`.
        let mut lone =
            crate::types::AgentMessage::new_user("user", serde_json::json!("x".repeat(27_000)));
        lone.ensure_journal_entry_id();
        let messages = vec![lone];
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        store.storage().unwrap().replace("s", entries).unwrap();

        let provider = ScriptedProvider::new(vec![
            Script::Fail(
                "[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."
                    .to_string(),
            ),
            Script::Events(vec![ev_text("recovered"), ev_stop()]),
        ]);
        let mut loop_ = Loop::new(provider, "mock").with_config(crate::types::AgentConfig {
            max_retries: 1,
            ..Default::default()
        });
        loop_.context_manager = Some(crate::compaction::ContextManager {
            enabled: true,
            // Above the 512-token margin, so the economic trigger sits below the
            // hard input limit and the automatic receipt is claimed.
            reserve_tokens: 2000,
            keep_recent_tokens: 1,
            context_window: 8192,
            model: "mock".into(),
        });
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let error = loop_
            .run_streaming_with_messages(
                messages,
                &StreamContext {
                    compaction_journal: Some(crate::compaction::CompactionJournal::new(
                        store.clone(),
                        crate::session::SessionPersistence::new(store.clone(), "s".into()),
                        "s".into(),
                        serde_json::json!({"model": "mock"}),
                    )),
                    on_checkpoint: Some(Arc::new(|_| Ok(()))),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| record_compaction_event(&events, event)
                },
                None,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no valid journal boundary"),
            "the recovery must reach its own planner and refuse there: {error}"
        );
        assert!(
            !error.contains("no progress after provider limit"),
            "the recovery replayed the automatic receipt instead of claiming its own: {error}"
        );

        // The mechanical proof: two receipts over ONE input digest, so the claim key
        // differed by policy (trigger/phase) alone — and exactly one of them is the
        // null-checkpoint answer the automatic attempt recorded.
        const ROWS: &str = "SELECT COUNT(*) FROM compaction_operations WHERE session_id='s'";
        const KEYS: &str =
            "SELECT COUNT(DISTINCT input_key) FROM compaction_operations WHERE session_id='s'";
        const NULLS: &str = "SELECT COUNT(*) FROM compaction_operations WHERE session_id='s' \
             AND state='completed' AND json_extract(result_json,'$.checkpoint') IS NULL";
        const DIGESTS: &str =
            "SELECT COUNT(DISTINCT input_digest) FROM compaction_operations WHERE session_id='s'";
        let measured = store
            .storage()
            .unwrap()
            .db
            .call(|db| {
                let one = |sql: &str| -> rusqlite::Result<i64> {
                    db.query_row(sql, [], |row| row.get(0))
                };
                Ok((one(ROWS)?, one(KEYS)?, one(NULLS)?, one(DIGESTS)?))
            })
            .unwrap();
        assert_eq!(
            measured,
            (2, 2, 1, 1),
            "one input, two policies: the automatic null-checkpoint receipt plus the recovery's own"
        );
    }

    /// A closed fusion run ends by *delivering* the moderator's answer, not by
    /// asking the model again.
    ///
    /// The parent's only tool is `fusion`, which makes the run "closed": once the
    /// tools execute, the answer the tool returned *is* the answer of the whole run.
    /// Delivering it as a fresh assistant message -- with its own streamed block and
    /// its `fusion_delivery` provenance -- is what lets a client render one coherent
    /// answer instead of a tool result followed by a second model turn (which the
    /// moderator has no say in and which would cost a second request).
    ///
    /// Both storage shapes are exercised because the message bracket is the one part
    /// of the delivery a legacy session cannot express: with no entry to bind the
    /// block to, `MessageStart`/`MessageEnd` must not be emitted at all.
    #[tokio::test]
    async fn a_closed_fusion_run_delivers_the_moderator_answer_as_its_own_turn() {
        fn moderator_answer(
            _args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>>
        {
            Box::pin(async move {
                Ok(serde_json::json!({
                    "status": "completed",
                    "has_conclusion": true,
                    "final_answer": "ship parser A",
                    "fusion_run_id": "disc-1",
                })
                .to_string())
            })
        }

        for segmented in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let work = tempfile::tempdir().unwrap();
            let workspace = work.path().to_path_buf();
            let provider = ScriptedProvider::new(vec![Script::Events(vec![
                ev_toolcall_start(0, "c1", "fusion", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ])]);
            let mut loop_ = Loop::new(provider, "mock");
            loop_.tools = vec![crate::types::AgentTool {
                def: crate::types::ToolDef {
                    tool_type: "function".into(),
                    function: crate::types::FunctionDef {
                        name: "fusion".into(),
                        description: String::new(),
                        parameters: serde_json::json!({}),
                    },
                },
                handler: moderator_answer,
                guidelines: vec![],
            }];
            loop_.fusion_context = Some(crate::fusion::ContextScope::Parent {
                parent: future_fusion::Parent {
                    database_id: "db-1".into(),
                    session_id: "session-1".into(),
                    run_id: "run-1".into(),
                    tool_call_id: String::new(),
                },
                parent_request: None,
                user_images: std::sync::Arc::new(future_fusion::UserImages::default()),
                answer_only: true,
                workspace: workspace.clone(),
                store: future_fusion::Store::open(home.path()).unwrap(),
                sandbox: std::sync::Arc::new(crate::sandbox::ResolvedSandbox::disabled(
                    &workspace.to_string_lossy(),
                )),
                cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });

            let texts = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
            let events = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
            let ctx = StreamContext {
                segmented_storage: segmented,
                ..Default::default()
            };
            let (answer, messages) = loop_
                .run_streaming_with_messages(
                    user_messages("hi"),
                    &ctx,
                    {
                        let texts = texts.clone();
                        move |text| texts.lock().push(text)
                    },
                    {
                        let events = events.clone();
                        move |event| events.lock().push(event)
                    },
                    None,
                )
                .await
                .unwrap();

            assert_eq!(
                answer, "ship parser A",
                "the run ends with the tool's answer, not with a second model turn (segmented={segmented})"
            );
            assert_eq!(
                *texts.lock(),
                vec!["ship parser A".to_string()],
                "the answer is published as the run's text exactly once (segmented={segmented})"
            );

            let events = events.lock();
            let block = "fusion-answer";
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    RunEvent::Model(ModelStreamEvent::TextStart { id }) if id == block
                )),
                "the answer opens its own block (segmented={segmented})"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    RunEvent::Model(ModelStreamEvent::TextDelta { id, text })
                        if id == block && text == "ship parser A"
                )),
                "the whole answer streams into that block (segmented={segmented})"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    RunEvent::Model(ModelStreamEvent::TextEnd { id }) if id == block
                )),
                "the block is closed (segmented={segmented})"
            );
            let text_end = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        RunEvent::Model(ModelStreamEvent::TextEnd { id }) if id == block
                    )
                })
                .expect("the answer's block ends");
            if segmented {
                // The tool-call turn has a message bracket of its own, so only the
                // answer's own bracket is asserted here: it closes right after the
                // answer's block, and it is complete.
                assert!(
                    matches!(
                        events.get(text_end + 1),
                        Some(RunEvent::MessageEnd { complete: true, .. })
                    ),
                    "the answer's message is closed immediately after its block, as a complete message"
                );
                assert!(
                    events[..text_end]
                        .iter()
                        .any(|e| matches!(e, RunEvent::MessageStart { .. })),
                    "the answer's message is opened before its block"
                );
            } else {
                let brackets = |m: fn(&RunEvent) -> bool| events.iter().filter(|e| m(e)).count();
                assert_eq!(
                    (
                        brackets(|e| matches!(e, RunEvent::MessageStart { .. })),
                        brackets(|e| matches!(e, RunEvent::MessageEnd { .. }))
                    ),
                    (0, 0),
                    "a legacy session has no entry to bind, so it gets no message bracket at all"
                );
            }

            let delivered = messages
                .last()
                .expect("the answer is appended to the context");
            assert_eq!(delivered.role, "assistant");
            assert_eq!(delivered.text(), "ship parser A");
            let provenance = delivered
                .metadata
                .as_ref()
                .and_then(|m| m.get("fusion_delivery"))
                .expect("the delivered answer carries its provenance");
            assert_eq!(provenance["origin"], "moderator_answer");
            assert_eq!(provenance["fusion_run_id"], "disc-1");
            assert_eq!(
                provenance["additional_model_request"], false,
                "delivering the answer must not claim it cost another model request"
            );
            assert_eq!(provenance["version"], 1);
        }
    }

    /// The control for the delivery test above.
    ///
    /// Both of its assertions are about a *delivery* that must happen; without
    /// this test they would also pass for a loop that delivers the tool result
    /// unconditionally, whatever the moderator concluded. Here the tool answers
    /// without a conclusion, so the run must fall through to the moderator's own
    /// next turn instead of publishing an answer.
    #[tokio::test]
    async fn a_fusion_tool_without_a_conclusion_falls_through_to_the_next_turn() {
        fn unfinished_answer(
            _args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>>
        {
            Box::pin(async move {
                Ok(serde_json::json!({
                    "status": "running",
                    "has_conclusion": false,
                    "fusion_run_id": "disc-1",
                })
                .to_string())
            })
        }

        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let workspace = work.path().to_path_buf();
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "fusion", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            Script::Events(vec![ev_text("the moderator's own summary"), ev_stop()]),
        ]);
        let mut loop_ = Loop::new(provider, "mock");
        loop_.tools = vec![crate::types::AgentTool {
            def: crate::types::ToolDef {
                tool_type: "function".into(),
                function: crate::types::FunctionDef {
                    name: "fusion".into(),
                    description: String::new(),
                    parameters: serde_json::json!({}),
                },
            },
            handler: unfinished_answer,
            guidelines: vec![],
        }];
        loop_.fusion_context = Some(crate::fusion::ContextScope::Parent {
            parent: future_fusion::Parent {
                database_id: "db-1".into(),
                session_id: "session-1".into(),
                run_id: "run-1".into(),
                tool_call_id: String::new(),
            },
            parent_request: None,
            user_images: std::sync::Arc::new(future_fusion::UserImages::default()),
            answer_only: true,
            workspace: workspace.clone(),
            store: future_fusion::Store::open(home.path()).unwrap(),
            sandbox: std::sync::Arc::new(crate::sandbox::ResolvedSandbox::disabled(
                &workspace.to_string_lossy(),
            )),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });

        let events = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ctx = StreamContext {
            segmented_storage: true,
            ..Default::default()
        };
        let (answer, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &ctx,
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            answer, "the moderator's own summary",
            "an unfinished consultation continues with the moderator's own turn"
        );
        let events = events.lock();
        assert!(
            !events.iter().any(|e| matches!(
                e,
                RunEvent::Model(ModelStreamEvent::TextDelta { id, .. }) if id == "fusion-answer"
            )),
            "nothing is delivered under the delivery block's identity"
        );
        let last = messages.last().expect("the run produced a message");
        assert!(
            last.metadata
                .as_ref()
                .and_then(|m| m.get("fusion_delivery"))
                .is_none(),
            "the moderator's own turn is not marked as a delivered answer"
        );
    }
    /// A cut mid-tool-call still has to close every call out.
    ///
    /// When the output budget is spent *while tool calls are being streamed*, the
    /// run continues with another request -- but those calls were never executed and
    /// their arguments may be partial. Every tool_call_id must still get a result or
    /// the continuation request is rejected (HTTP 400), so the calls are answered
    /// with a note saying they were skipped. The same note goes to the client, which
    /// renders a failed-but-not-soft-failed tool row rather than a spinner that never
    /// resolves.
    ///
    /// The handler must not run: the calls were not executed, and saying so while
    /// executing them anyway would be the worst of both readings.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_tool_call_cut_by_the_output_limit_is_closed_out_unexecuted() {
        let provider = ScriptedProvider::new(vec![
            Script::Events(vec![
                ev_text("prefix"),
                ev_toolcall_start(0, "call-cut", "cut_tool", "{\"partial\":"),
                ev_toolcall_end(),
                ModelStreamEvent::Finish {
                    reason: FinishReason::Length,
                    usage: None,
                },
            ]),
            Script::Events(vec![ev_text(" suffix"), ev_stop()]),
        ]);
        // Keep the default retry budget: the continuation switch is gated on
        // `output_continuation && (fusion_inner || max_retries > 0)`, so zeroing it
        // here would disable the very continuation under test.
        let mut loop_ = Loop::new(provider, "mock").with_output_continuation(true);
        loop_.tools = vec![crate::types::AgentTool {
            def: crate::types::ToolDef {
                tool_type: "function".into(),
                function: crate::types::FunctionDef {
                    name: "cut_tool".into(),
                    description: "must not run".into(),
                    parameters: serde_json::json!({}),
                },
            },
            // Never invoked: the run is asserted to skip the call. If it were
            // invoked, the execute path would emit this handler's output with
            // `error: None`, which the single-event assertion below rules out.
            handler: answered_fusion_tool,
            guidelines: vec![],
        }];

        let events = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (answer, messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            answer, "prefix suffix",
            "the continuation completes the answer the cut interrupted"
        );

        let note = "[Tool execution skipped — cut_tool was not executed because output limit reached (continuing)]";
        let events = events.lock();
        let finishes: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::ToolExecutionFinished {
                    name,
                    output,
                    error,
                    exit_code,
                    is_soft_fail,
                    ..
                } if name == "cut_tool" => {
                    Some((output.clone(), error.clone(), *exit_code, *is_soft_fail))
                }
                _ => None,
            })
            .collect();
        // Exactly one finish, and it says "skipped". An executed call would instead
        // emit its handler's output with `error: None`, and emitting both would leave
        // a client with a spinner that resolves twice.
        assert_eq!(
            finishes.len(),
            1,
            "the skipped call produces exactly one client-visible finish"
        );
        let finished = finishes.into_iter().next().unwrap();
        assert_eq!(finished.0, note);
        assert_eq!(
            finished.1.as_deref(),
            Some(note),
            "the client is told the call was skipped, not that it succeeded"
        );
        assert_eq!(finished.2, None, "nothing ran, so there is no exit code");
        assert_eq!(
            finished.3, None,
            "a skipped call is not a soft failure: soft failure invites a retry"
        );

        let placeholder = messages
            .iter()
            .find(|m| m.role == "tool" && m.name == "cut_tool")
            .expect("every tool_call_id gets a result, or the continuation is rejected");
        let ContentBlock::ToolResult {
            tool_call_id,
            content,
            is_error,
        } = &placeholder.content[0]
        else {
            panic!("the placeholder is a tool result");
        };
        assert_eq!(tool_call_id, "call-cut");
        assert_eq!(content, note);
        assert!(
            !is_error,
            "the placeholder is not an error result: the arguments were never judged"
        );
    }

    /// Past routing, a closed fusion run may not restart its discussion with tool calls.
    ///
    /// The moderator answers; it does not get new tool results. A provider that asks
    /// for one anyway must be refused, because executing it would start a conversation
    /// the closed answer already settled — and the refusal still has to answer every
    /// call id, or the next request would be rejected for having none.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_closed_run_refuses_to_restart_its_discussion_with_tool_calls() {
        fn unfinished_answer(
            _args: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>>
        {
            Box::pin(async move {
                Ok(serde_json::json!({
                    "status": "running",
                    "has_conclusion": false,
                    "fusion_run_id": "disc-1",
                })
                .to_string())
            })
        }

        let provider = ScriptedProvider::new(vec![
            // Routing: the one required discovery call, with no conclusion yet.
            Script::Events(vec![
                ev_toolcall_start(0, "c1", "fusion", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
            // Delivery: the moderator asks for another tool result instead of answering.
            Script::Events(vec![
                ev_toolcall_start(1, "c2", "fusion", "{}"),
                ev_toolcall_end(),
                ev_stop(),
            ]),
        ]);
        let (loop_, _home, _work) = fusion_parent_loop(provider, unfinished_answer);
        let events = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let saved = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));

        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext {
                    save_callback: Some({
                        let saved = saved.clone();
                        std::sync::Arc::new(move |message: &mut AgentMessage| {
                            saved.lock().push(message.clone())
                        })
                    }),
                    ..Default::default()
                },
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await;

        let err = result.expect_err("a closed discussion cannot be restarted");
        assert!(
            err.to_string().contains("[FUSION_REPEAT_BLOCKED]"),
            "the refusal names its own cause so an operator can tell it from a \
             routing failure: {err}"
        );

        // The refused call is still answered, and the answer says it was skipped
        // rather than judged - the arguments were never evaluated.
        let note = "[Tool execution skipped — fusion was not executed because \
                    a closed answer discussion cannot be automatically restarted]";
        let saved = saved.lock();
        let placeholder = saved
            .iter()
            .find(|m| m.role == "tool" && m.name == "fusion")
            .expect("every tool_call_id gets a result, or the next request is rejected");
        let ContentBlock::ToolResult {
            tool_call_id,
            content,
            is_error,
        } = &placeholder.content[0]
        else {
            panic!("the placeholder is a tool result");
        };
        assert_eq!(tool_call_id, "c2", "the refused call is the delivery one");
        assert_eq!(content, note);
        assert!(
            !is_error,
            "the placeholder is not an error result: nothing was judged"
        );
    }

    /// A fusion stage whose stream goes silent without a terminal frame fails as a
    /// *stage* timeout, not as a generic disconnect.
    ///
    /// The distinction is what tells an operator whether the provider stopped or the
    /// stage's own budget ran out: the message carries the stage and its deadline
    /// wording, the run is marked truncated with `fusion_stage_timeout` as the
    /// detector, and the client sees a model error rather than an empty answer. Its
    /// control is right below: the same silence *after* a terminal frame is not a
    /// failure at all.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_silent_fusion_stage_fails_as_a_stage_timeout() {
        let stalled = Script::PartialThenStall(vec![ev_text("partial report")]);
        // The handler is irrelevant here: the stage deadline fires before any tool
        // call exists, so the tool is never reached.
        let (loop_, _home, _work) =
            fusion_parent_loop(ScriptedProvider::new(vec![stalled]), answered_fusion_tool);
        let events = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));

        let result = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                {
                    let events = events.clone();
                    move |event| events.lock().push(event)
                },
                None,
            )
            .await;

        let (answer, messages) = result.expect("a truncated turn is reported, not thrown");
        let events = events.lock();
        let emitted = events
            .iter()
            .find_map(|e| match e {
                RunEvent::Model(ModelStreamEvent::Error { message }) => Some(message.clone()),
                _ => None,
            })
            .expect("the client is told the stream failed");
        assert!(
            emitted.contains("[FUSION_STAGE_TIMEOUT]"),
            "the diagnosis names the stage budget, not the transport: {emitted}"
        );
        assert!(
            emitted.contains("routing stage deadline expired"),
            "each stage has its own deadline wording, and routing's says its budget expired: {emitted}"
        );
        assert!(
            loop_
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst),
            "the run is marked incomplete, so a client does not record a finished turn"
        );
        assert_eq!(
            answer, "",
            "the partial reply is not presented as the run's answer"
        );
        let kept = messages
            .iter()
            .find(|m| m.role == "assistant")
            .expect("the partial reply stays in the history");
        assert_eq!(
            kept.text(),
            "partial report",
            "the prefix is kept even though it is not the answer: losing it would lose work"
        );
    }

    /// The control for the test above.
    ///
    /// The same silence after a *terminal* frame is not a failure: usage that arrives
    /// after a finish must not turn an already completed answer into a failed or
    /// replayed run. Without this, the assertion above would also hold for a loop that
    /// failed every stalled stream regardless of whether the answer was already complete.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn silence_after_a_terminal_frame_still_completes_the_answer() {
        let stalled = Script::PartialThenStall(vec![
            ev_toolcall_start(0, "c1", "fusion", "{}"),
            ev_toolcall_end(),
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: None,
            },
        ]);
        let (loop_, _home, _work) =
            fusion_parent_loop(ScriptedProvider::new(vec![stalled]), answered_fusion_tool);

        let (answer, _messages) = loop_
            .run_streaming_with_messages(
                user_messages("hi"),
                &StreamContext::default(),
                noop_on_text,
                |_| {},
                None,
            )
            .await
            .expect("a terminal frame is not failed by trailing silence");

        assert_eq!(
            answer, "the moderator's answer",
            "the turn completed at its terminal frame and delivered the consultation's answer"
        );
    }

    /// A closed fusion run with nothing but the `fusion` tool.
    ///
    /// The tempdirs are returned because the loop's scope holds a store opened in
    /// one of them: dropping them early would delete the directory under a live
    /// connection.
    fn fusion_parent_loop(
        provider: Arc<ScriptedProvider>,
        handler: crate::types::ToolHandler,
    ) -> (Loop, tempfile::TempDir, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let workspace = work.path().to_path_buf();
        let mut loop_ = Loop::new(provider, "mock");
        loop_.tools = vec![crate::types::AgentTool {
            def: crate::types::ToolDef {
                tool_type: "function".into(),
                function: crate::types::FunctionDef {
                    name: "fusion".into(),
                    description: String::new(),
                    parameters: serde_json::json!({}),
                },
            },
            handler,
            guidelines: vec![],
        }];
        loop_.fusion_context = Some(crate::fusion::ContextScope::Parent {
            parent: future_fusion::Parent {
                database_id: "db-1".into(),
                session_id: "session-1".into(),
                run_id: "run-1".into(),
                tool_call_id: String::new(),
            },
            parent_request: None,
            user_images: std::sync::Arc::new(future_fusion::UserImages::default()),
            answer_only: false,
            workspace: workspace.clone(),
            store: future_fusion::Store::open(home.path()).unwrap(),
            sandbox: std::sync::Arc::new(crate::sandbox::ResolvedSandbox::disabled(
                &workspace.to_string_lossy(),
            )),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        (loop_, home, work)
    }

    fn answered_fusion_tool(
        _args: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> {
        Box::pin(async move {
            Ok(serde_json::json!({
                "status": "completed",
                "has_conclusion": true,
                "final_answer": "the moderator's answer",
                "fusion_run_id": "disc-2",
            })
            .to_string())
        })
    }
}
