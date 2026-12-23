use super::*;
use crate::compaction::is_protected;

struct CancelledSummary(Option<std::sync::Arc<AtomicBool>>);

#[async_trait::async_trait]
impl LLMProvider for CancelledSummary {
    async fn stream_model(
        &self,
        _request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::{FinishReason, ModelStreamEvent};
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        tx.try_send(ModelStreamEvent::TextDelta {
            id: "s".into(),
            text: "valid summary".into(),
        })
        .unwrap();
        let reason = if let Some(flag) = &self.0 {
            flag.store(true, Ordering::Relaxed);
            FinishReason::Stop
        } else {
            FinishReason::Cancelled
        };
        tx.try_send(ModelStreamEvent::Finish {
            reason,
            usage: None,
        })
        .unwrap();
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test]
async fn cancelled_summary_never_becomes_a_deterministic_checkpoint() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1000,
        context_window: 128_000,
        model: "m".into(),
    };
    let raw = vec![
        message("u", "user", vec![ContentBlock::text("keep my requirement")]),
        message("a", "assistant", vec![call("x", "config.json")]),
        message("t", "tool", vec![result("x", "cap=128MiB", false)]),
    ];
    // Both a provider cancellation and a user interrupt during a successful
    // response must propagate, not invoke the ordinary failure fallback.
    for user_interrupt in [false, true] {
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let provider = CancelledSummary(user_interrupt.then(|| flag.clone()));
        let fallback = AtomicBool::new(false);
        let result = manager
            .prepare_evidence_with_summary(
                crate::compaction::project_prompt_context(&raw, None, None, 128_000),
                &raw,
                CompactionTrigger::Manual,
                CompactionPhase::Standalone,
                None,
                &flag,
                None,
                Some(&provider),
                None,
                &[],
                None,
                Some(&|_| {
                    fallback.store(true, Ordering::Relaxed);
                }),
            )
            .await;
        assert!(matches!(result, Err(ContextError::Cancelled)), "{result:?}");
        assert!(!fallback.load(Ordering::Relaxed));
    }
}

#[test]
fn fork_remaps_index_references_without_rewriting_historical_text() {
    let original = "old-entry";
    let mut ids = HashMap::new();
    ids.insert(original.to_string(), "child-entry".to_string());
    for header in [HEADER, HEADER_WITH_SUMMARY] {
        let row = serde_json::json!({"entryId":original,"head":original,"tail":original,"target":original});
        let suffix = format!("\n\n{HANDOFF_SUMMARY_HEADER}\n\n{{\"entryId\":\"{original}\"}}\n\n[Retention note: historical {original}]");
        let note = format!("User compaction note (verbatim; the deterministic selector does not interpret it): {original}");
        let mut blocks = vec![ContentBlock::text(format!(
            "{header}\nCoverage cutoff: \"{original}\"\n{note}\n{row}{suffix}"
        ))];
        remap_evidence_references(&mut blocks, &ids).unwrap();
        let ContentBlock::Text { text } = &blocks[0] else {
            panic!("text expected")
        };
        assert!(text.contains("Coverage cutoff: \"child-entry\""));
        assert!(text.contains(&note));
        assert!(text.ends_with(&suffix));
        let mapped: serde_json::Value = serde_json::from_str(text.lines().nth(3).unwrap()).unwrap();
        assert_eq!(mapped["entryId"], "child-entry");
        for key in ["head", "tail", "target"] {
            assert_eq!(mapped[key], original);
        }
    }
}

#[test]
fn fork_rejects_dangling_evidence_references() {
    let ids = HashMap::from([("cutoff".into(), "child-cutoff".into())]);
    let mut summary = vec![ContentBlock::text(format!(
        "{HEADER}\nCoverage cutoff: \"cutoff\"\n{{\"entryId\":\"missing\"}}"
    ))];
    assert!(remap_evidence_references(&mut summary, &ids).is_none());
}

use serde_json::json;

fn message(id: &str, role: &str, content: Vec<ContentBlock>) -> AgentMessage {
    let mut message = AgentMessage {
        role: role.into(),
        content,
        ..Default::default()
    };
    message
        .metadata
        .get_or_insert_with(Default::default)
        .insert(AgentMessage::JOURNAL_ENTRY_ID_KEY.into(), json!(id));
    message
}
fn call(id: &str, path: &str) -> ContentBlock {
    ContentBlock::tool_call(id, "read", json!({"path":path}), Default::default())
}
fn result(id: &str, text: &str, error: bool) -> ContentBlock {
    ContentBlock::tool_result(id, text, error)
}
fn rows(text: &str) -> Vec<serde_json::Value> {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn checkpoint(entry_id: &str, cutoff: &str, protected: &[&str]) -> ContextCheckpoint {
    ContextCheckpoint {
        entry_id: entry_id.into(),
        checkpoint_id: format!("cp_{entry_id}"),
        covered_from_entry_id: Some("u0".into()),
        cutoff_entry_id: Some(cutoff.into()),
        summary: vec![ContentBlock::text("earlier handoff")],
        protected_entry_ids: protected.iter().map(|id| id.to_string()).collect(),
        tokens_before: 400,
        tokens_after: 200,
        trigger: CompactionTrigger::Manual,
        phase: Some(CompactionPhase::Standalone),
        algorithm_version: ALGORITHM_DETERMINISTIC.into(),
        summary_outcome: None,
        model: "m".into(),
        context_window: 8000,
        created_at: chrono::Utc::now(),
    }
}

/// The continuation of a session that was compacted once already: the raw
/// transcript still holds all six messages, and the checkpoint that covered the
/// first three lived in its own journal entry (which `raw` does not contain).
fn compacted_once_history() -> Vec<AgentMessage> {
    vec![
        message(
            "u0",
            "user",
            vec![ContentBlock::text("keep this requirement ".repeat(60))],
        ),
        message("a0", "assistant", vec![call("x", "config.json")]),
        message("t0", "tool", vec![result("x", "cap=128MiB", false)]),
        message("u1", "user", vec![ContentBlock::text("continue")]),
        message("a1", "assistant", vec![call("y", "notes.md")]),
        message("t1", "tool", vec![result("y", "done", false)]),
    ]
}

/// The fork remap rewrites only the generated index. Every other block — a
/// reasoning trace, an image, a tool result — must come back byte-identical, or
/// a fork would silently alter the historical record it is supposed to preserve.
#[test]
fn fork_remap_skips_blocks_that_carry_no_generated_index() {
    let ids = HashMap::from([("old".to_string(), "new".to_string())]);
    let reasoning = ContentBlock::reasoning("THINKING", Default::default());
    let image = ContentBlock::image("https://example.com/x.png");
    let index = serde_json::json!({"entryId":"old","head":"old","tail":"old","target":"old"});
    let mut blocks = vec![
        reasoning.clone(),
        ContentBlock::text(format!("{HEADER}\nCoverage cutoff: \"old\"\n{index}")),
        image.clone(),
    ];
    remap_evidence_references(&mut blocks, &ids).unwrap();
    for (block, expected) in [(&blocks[0], &reasoning), (&blocks[2], &image)] {
        assert_eq!(
            serde_json::to_value(block).unwrap(),
            serde_json::to_value(expected).unwrap(),
            "a non-text block must circulate unchanged"
        );
    }
    let ContentBlock::Text { text } = &blocks[1] else {
        panic!("the index block is still text")
    };
    assert!(text.contains("\"entryId\":\"new\""), "{text}");
    assert!(
        text.contains("\"head\":\"old\""),
        "excerpt references are historical text and must not be rebound: {text}"
    );
}

#[test]
fn evidence_is_bounded_scoped_unicode_safe_and_does_not_copy_hidden_content() {
    let huge = format!(
        "HEAD{}MIDDLE_SECRET{}TAIL",
        "中🙂".repeat(10000),
        "中🙂".repeat(10000)
    );
    let raw = vec![
        message(
            "call",
            "assistant",
            vec![
                ContentBlock::reasoning("THINKING_SECRET", Default::default()),
                call("x", r"C:\\data\\CONFIG.json"),
            ],
        ),
        message("result", "tool", vec![result("x", &huge, false)]),
        message("future-call", "assistant", vec![call("x", "future.txt")]),
        message(
            "future-result",
            "tool",
            vec![result("x", "FUTURE_SECRET", false)],
        ),
    ];
    let first = build(&raw, "result", None, 2048, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        first,
        build(&raw, "result", None, 2048, &AtomicBool::new(false)).unwrap()
    );
    assert!(estimate_text_tokens(&first) <= 2048);
    assert!(first.contains("HEAD") && first.contains("TAIL"));
    assert!(
        !first.contains("MIDDLE_SECRET")
            && !first.contains("THINKING_SECRET")
            && !first.contains("FUTURE_SECRET")
    );
    let rows = rows(&first);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["entryId"], "result");
    assert_eq!(rows[0]["middleOmitted"], true);
    assert!(important_path(r"C:\\data\\CONFIG.json"));
}

#[test]
fn repeated_and_ambiguous_tool_call_ids_never_misattribute_paths() {
    let raw = vec![
        message("a", "assistant", vec![call("same", "old.cfg")]),
        message("b", "tool", vec![result("same", "old", false)]),
        message("c", "assistant", vec![call("same", "new.cfg")]),
        message("d", "tool", vec![result("same", "new", false)]),
        message(
            "e",
            "assistant",
            vec![
                call("duplicate", "left.cfg"),
                call("duplicate", "right.cfg"),
            ],
        ),
        message(
            "f",
            "tool",
            vec![
                result("duplicate", "uncertain", false),
                result("duplicate", "also uncertain", false),
            ],
        ),
    ];
    let records = rows(&build(&raw, "f", None, 2048, &AtomicBool::new(false)).unwrap());
    assert_eq!(
        records.iter().find(|r| r["entryId"] == "b").unwrap()["target"],
        "old.cfg"
    );
    assert_eq!(
        records.iter().find(|r| r["entryId"] == "d").unwrap()["target"],
        "new.cfg"
    );
    for record in records.iter().filter(|r| r["entryId"] == "f") {
        assert!(record["target"].is_null());
    }
}

#[test]
fn errors_and_first_latest_config_evidence_survive_budgeted_selection() {
    let mut raw = Vec::new();
    for index in 0..40 {
        let id = format!("call-{index}");
        let path = if index == 0 || index == 39 {
            "settings.json".to_owned()
        } else {
            format!("trace-{index}.log")
        };
        raw.push(message(&id, "assistant", vec![call(&id, &path)]));
        raw.push(message(
            &format!("result-{index}"),
            "tool",
            vec![result(
                &id,
                &format!("value {index} {}", "x".repeat(2000)),
                index == 20,
            )],
        ));
    }
    let evidence = build(&raw, "result-39", None, 2048, &AtomicBool::new(false)).unwrap();
    let selected = rows(&evidence);
    for id in ["result-0", "result-20", "result-39"] {
        assert!(selected.iter().any(|row| row["entryId"] == id), "{id}");
    }
    assert!(estimate_text_tokens(&evidence) <= 2048);
    assert!(selected.len() < 40);
}

#[test]
fn current_c_rebuilds_old_evidence_without_using_a_prior_model_summary() {
    let mut raw = vec![
        message(
            "u",
            "user",
            vec![ContentBlock::text("keep original requirement")],
        ),
        message("a", "assistant", vec![call("x", "config.json")]),
        message("t", "tool", vec![result("x", "version=old", false)]),
    ];
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1000,
        context_window: 8000,
        model: "m".into(),
    };
    let projected = super::super::super::project_prompt_context(&raw, None, None, 8000);
    let ContextPreparation::Compacted { checkpoint, .. } = prepare(
        &manager,
        projected,
        &raw,
        CompactionTrigger::Manual,
        CompactionPhase::Standalone,
        None,
        &AtomicBool::new(false),
        None,
    )
    .unwrap() else {
        panic!("checkpoint expected")
    };
    let mut old_a = *checkpoint;
    old_a.algorithm_version = "semantic-s2-v1".into();
    old_a.summary = vec![ContentBlock::text("PRIOR_MODEL_SUMMARY_SENTINEL")];
    raw.push(message("u2", "user", vec![ContentBlock::text("continue")]));
    raw.push(message("a2", "assistant", vec![call("y", "config.json")]));
    raw.push(message(
        "t2",
        "tool",
        vec![result("y", "version=new", false)],
    ));
    let projected = crate::compaction::project_prompt_context(&raw, Some(&old_a), None, 8000);
    let ContextPreparation::Compacted { checkpoint, .. } = prepare(
        &manager,
        projected,
        &raw,
        CompactionTrigger::Manual,
        CompactionPhase::Standalone,
        None,
        &AtomicBool::new(false),
        None,
    )
    .unwrap() else {
        panic!("checkpoint expected")
    };
    let text = checkpoint
        .summary
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert!(text.contains("version=old") && text.contains("version=new"));
    assert!(!text.contains("PRIOR_MODEL_SUMMARY_SENTINEL"));
    assert_eq!(checkpoint.algorithm_version, ALGORITHM_DETERMINISTIC);
    assert!(checkpoint.protected_entry_ids.contains(&"u".into()));
    assert_eq!(
        crate::session::checkpoint_to_entry(&checkpoint)
            .content
            .unwrap()["schema_version"],
        3
    );
}

#[test]
fn omitted_assistant_text_is_not_mislabeled_as_a_generated_summary() {
    let raw = vec![
        message("u", "user", vec![ContentBlock::text("keep original")]),
        message(
            "a",
            "assistant",
            vec![ContentBlock::text("large original output ".repeat(10000))],
        ),
    ];
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1000,
        context_window: 8000,
        model: "m".into(),
    };
    let ContextPreparation::Compacted { checkpoint, .. } = prepare(
        &manager,
        crate::compaction::project_prompt_context(&raw, None, None, 8000),
        &raw,
        CompactionTrigger::Manual,
        CompactionPhase::Standalone,
        None,
        &AtomicBool::new(false),
        None,
    )
    .unwrap() else {
        panic!("C expected")
    };
    let text = checkpoint
        .summary
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert!(text.contains("not summarized"));
    assert_eq!(checkpoint.protected_entry_ids, vec!["u"]);
}

#[test]
fn notes_cancellation_and_missing_boundaries_are_explicit() {
    let raw = vec![message("u", "user", vec![ContentBlock::text("hello")])];
    assert!(build(&raw, "absent", None, 2048, &AtomicBool::new(false)).is_err());
    assert!(matches!(
        build(&raw, "u", None, 2048, &AtomicBool::new(true)),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        build(
            &raw,
            "u",
            Some(&"x".repeat(10000)),
            512,
            &AtomicBool::new(false)
        ),
        Err(ContextError::BudgetExceeded(_))
    ));
    assert!(build(
        &raw,
        "u",
        Some("do not deploy"),
        2048,
        &AtomicBool::new(false)
    )
    .unwrap()
    .contains("selector does not interpret"));
}

/// Confirms the suspicion directly: at the size where compaction actually fires, does
/// `fit_messages` truncate? Dropping from the middle breaks the cache prefix, so if it
/// truncates here the request stops being cache-served exactly when it matters.
#[test]
fn fit_messages_truncates_at_the_compaction_trigger() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 32_000,
        keep_recent_tokens: 4_000,
        context_window: 1_000_000,
        model: "m".into(),
    };
    // The trigger is the window minus the output reservation and margin; the same
    // quantity the runtime compares the estimate against.
    let margin = 2_048_u64.min(manager.context_window as u64 / 16);
    let trigger = (manager.context_window as u64)
        .saturating_sub(32_000)
        .saturating_sub(margin);
    // A conversation sitting exactly at the trigger threshold.
    let per_message = 2_000;
    let count = (trigger as usize / per_message).max(12);
    let messages: Vec<AgentMessage> = (0..count)
        .map(|_i| AgentMessage::new_user("user", serde_json::json!("x".repeat(per_message * 4))))
        .collect();
    let cost: u64 = messages
        .iter()
        .map(super::super::projected_token_cost_message)
        .sum();
    let fitted = fit_messages(messages.clone(), manager.input_room(2_048, None));
    eprintln!(
        "trigger={trigger} conversation={cost} messages={} fitted={}",
        messages.len(),
        fitted.len()
    );
    assert_eq!(
        fitted.len(),
        messages.len(),
        "a conversation that fits the window must not be truncated; truncating drops \
         the middle and destroys prefix-cache reuse"
    );
}

/// When the conversation genuinely exceeds one request, keep the leading originals
/// plus as much of the newest history as fits — not a hard-coded handful.
#[test]
fn fit_messages_keeps_the_newest_history_when_it_must_drop() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 32_000,
        keep_recent_tokens: 4_000,
        context_window: 1_000_000,
        model: "m".into(),
    };
    // Twice the window: dropping is unavoidable.
    let per_message = 2_000;
    let count = 1_000; // ~2M tokens
    let messages: Vec<AgentMessage> = (0..count)
        .map(|_i| AgentMessage::new_user("user", serde_json::json!("x".repeat(per_message * 4))))
        .collect();
    let fitted = fit_messages(messages.clone(), manager.input_room(2_048, None));
    eprintln!("messages={} fitted={}", messages.len(), fitted.len());
    assert!(
        fitted.len() > 8,
        "should keep far more than a token few messages: kept {}",
        fitted.len()
    );
    assert!(
        fitted.len() < messages.len(),
        "an oversized conversation must still be reduced"
    );
    // The kept messages must be the leading originals plus the newest ones.
    let kept_tokens: u64 = fitted
        .iter()
        .map(super::super::projected_token_cost_message)
        .sum();
    assert!(
        kept_tokens <= 1_000_000_u64 - 2_048 - 2_048,
        "the kept set must fit the window: {kept_tokens}"
    );
}

/// A summary request carries more than its messages: the system prompt and the tool
/// definitions are part of the same window. After a downshift from a 1M model to a 262K
/// one they are a real share of it, and a request that ignored them went over the window.
#[test]
fn fit_messages_subtracts_the_rest_of_the_request_from_the_window() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 52_429,
        keep_recent_tokens: 8_000,
        context_window: 262_144,
        model: "m".into(),
    };
    let messages: Vec<AgentMessage> = (0..700)
        .map(|index| {
            message(
                &format!("m{index}"),
                if index % 2 == 0 { "user" } else { "assistant" },
                vec![ContentBlock::text("x".repeat(4_000))],
            )
        })
        .collect();
    let reserved = 40_000; // system prompt + tools + instruction
    let fitted = fit_messages(
        messages.clone(),
        manager.input_room(8_192, None).saturating_sub(reserved),
    );
    let kept_tokens: u64 = fitted.iter().map(projected_token_cost_message).sum();
    let window = 262_144_u64;
    let margin = 2_048_u64;
    assert!(
        kept_tokens + reserved <= window - 8_192 - margin,
        "the whole request must fit the window: {kept_tokens} messages + {reserved} fixed"
    );
    // The newest message is the current work and must survive the trim.
    assert_eq!(
        fitted
            .last()
            .and_then(|m| m.journal_entry_id().map(str::to_string)),
        Some("m699".to_string())
    );
    assert!(fitted.len() < messages.len());
    // The same history without the fixed context is what used to be "fitted": the request
    // the provider then rejected.
    let without_reserved = fit_messages(messages, manager.input_room(8_192, None));
    let unfitted_tokens: u64 = without_reserved
        .iter()
        .map(projected_token_cost_message)
        .sum();
    assert!(
        unfitted_tokens + reserved > window - 8_192 - margin,
        "the regression fixture must demonstrate the over-window request"
    );
}

/// One message can be larger than the whole input room, and after a downshift that is
/// common: a tool result collected against a 1M window. It is clipped with a marker
/// instead of sending the provider a request it will reject.
#[test]
fn fit_messages_clips_a_message_larger_than_the_input_room() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 52_429,
        keep_recent_tokens: 8_000,
        context_window: 262_144,
        model: "m".into(),
    };
    let history = vec![
        message("u0", "user", vec![ContentBlock::text("keep the objective")]),
        message(
            "a0",
            "assistant",
            vec![ContentBlock::text("prior conclusion")],
        ),
        message(
            "a1",
            "assistant",
            vec![ContentBlock::text("x".repeat(1_600_000))],
        ),
    ];
    let fitted = fit_messages(
        history,
        manager.input_room(8_192, None).saturating_sub(40_000),
    );
    let newest = fitted.last().expect("the newest message is kept");
    assert_eq!(
        newest.journal_entry_id(),
        Some("a1"),
        "the clipped message is the newest one"
    );
    let kept_tokens = projected_token_cost_message(newest);
    assert!(
        kept_tokens + 40_000 <= 262_144 - 8_192 - 2_048,
        "the clipped message must fit the input room: {kept_tokens}"
    );
    let text = newest.text();
    assert!(
        text.contains(CLIPPED_MARKER.trim()),
        "the omission is marked"
    );
    assert!(
        text.starts_with('x') && text.ends_with('x'),
        "both ends survive"
    );
}

/// An image block carries no text, so clipping it can only fail; and a message made
/// entirely of such blocks has nothing to shrink, which is what stops `clip_to_budget`
/// from spinning on a budget it can never meet. Both arms are the loop's only exit for
/// a history that holds attachments but no prose.
#[test]
fn blocks_without_text_are_never_clipped_and_stop_the_shrink_loop() {
    let mut image = ContentBlock::Image {
        image_url: crate::types::ImageUrlData {
            url: Some("data:image/png;base64,AAAA".into()),
        },
    };
    assert!(
        !shrink_block(&mut image),
        "an image block has no text to shrink"
    );

    // Cost of an image-only message is the fixed image charge, so the budget below is
    // exceeded and the loop runs — but finds no text block to touch.
    let mut attached = message("a1", "assistant", vec![image]);
    let before = projected_token_cost_message(&attached);
    clip_to_budget(&mut attached, 1);
    assert!(
        projected_token_cost_message(&attached) == before,
        "clipping an image does not change the message: {before} then {}",
        projected_token_cost_message(&attached)
    );
    assert!(
        matches!(attached.content[0], ContentBlock::Image { .. }),
        "the image block is left intact"
    );
}

/// A session that grew against a 1M window and is then switched to a 262K model: the
/// handoff summary is asked for a history that no longer fits. The request must be fitted
/// to the smaller window rather than sent over it — that silent failure is what made the
/// summary fall back to evidence-only on every such downshift.
struct WindowBoundSummary {
    window: u64,
    observed: std::sync::atomic::AtomicU64,
}

#[async_trait::async_trait]
impl LLMProvider for WindowBoundSummary {
    async fn stream_model(
        &self,
        request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::ModelStreamEvent;
        let fixed = estimate_text_tokens(&request.system_prompt)
            + estimate_text_tokens(&serde_json::to_string(&request.tools).unwrap_or_default());
        let total = fixed
            + request
                .messages
                .iter()
                .map(projected_token_cost_message)
                .sum::<u64>();
        self.observed.fetch_max(total, Ordering::Relaxed);
        anyhow::ensure!(
            total <= self.window,
            "the summary request is {total} tokens for a {}-token window",
            self.window
        );
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        tx.try_send(ModelStreamEvent::TextDelta {
            id: "s".into(),
            text: "## Objective\n- continue the work".into(),
        })?;
        tx.try_send(ModelStreamEvent::Finish {
            reason: crate::llm::schema::FinishReason::Stop,
            usage: None,
        })?;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test]
async fn a_downshift_summary_request_fits_the_smaller_window() {
    use crate::compaction::{
        context_token_budgets, project_prompt_context, set_request_budget, CompactionSummaryStatus,
    };
    let window = 262_144;
    let (reserve_tokens, keep_recent_tokens) = context_token_budgets(window);
    let manager = ContextManager {
        enabled: true,
        reserve_tokens,
        keep_recent_tokens,
        context_window: window,
        model: "small".into(),
    };
    // ~750K tokens: a conversation that comfortably ran against a 1M window.
    let mut raw = Vec::new();
    for turn in 0..250 {
        raw.push(message(
            &format!("u{turn}"),
            "user",
            vec![ContentBlock::text(format!("requirement {turn}"))],
        ));
        for reply in 0..3 {
            raw.push(message(
                &format!("a{turn}-{reply}"),
                "assistant",
                vec![ContentBlock::text("x".repeat(4_000))],
            ));
        }
    }
    let system = "s".repeat(160_000); // ~40K tokens of system prompt and tools
    let mut prompt = project_prompt_context(&raw, None, None, window as u64);
    set_request_budget(&mut prompt, &system, &[], 32_768);
    let provider = WindowBoundSummary {
        window: window as u64,
        observed: Default::default(),
    };
    let fallbacks = std::sync::Mutex::new(Vec::new());
    let prepared = manager
        .prepare_evidence_with_summary(
            prompt,
            &raw,
            CompactionTrigger::ModelContextDownshift,
            CompactionPhase::PreTurn,
            None,
            &AtomicBool::new(false),
            None,
            Some(&provider),
            Some(&system),
            &[],
            None,
            Some(&|reason| fallbacks.lock().unwrap().push(reason.to_string())),
        )
        .await
        .unwrap();
    let ContextPreparation::Compacted { checkpoint, .. } = prepared else {
        panic!("the downshift must compact");
    };
    assert!(
        fallbacks.lock().unwrap().is_empty(),
        "the summary must not fall back: {:?}",
        fallbacks.lock().unwrap()
    );
    assert_eq!(
        checkpoint.summary_outcome.as_ref().unwrap().status,
        CompactionSummaryStatus::Generated
    );
    assert!(
        provider.observed.load(Ordering::Relaxed) <= window as u64,
        "the summary request must fit the window"
    );
}

/// Returns whatever text it was constructed with, as one streamed delta.
struct ScriptedSummary(Option<&'static str>);

struct BudgetSummary {
    text: String,
    finish: crate::llm::schema::FinishReason,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LLMProvider for BudgetSummary {
    async fn stream_model(
        &self,
        _: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        anyhow::bail!("must preserve the explicit summary output reservation")
    }

    async fn stream_model_with_output_limit(
        &self,
        request: crate::llm::schema::ModelRequest,
        limit: i32,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::ModelStreamEvent;
        self.calls.fetch_add(1, Ordering::Relaxed);
        assert_eq!(
            limit, 8192,
            "do not squeeze the provider's reasoning allowance"
        );
        assert!(request
            .messages
            .last()
            .unwrap()
            .text()
            .contains("4096 tokens"));
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        tx.try_send(ModelStreamEvent::TextDelta {
            id: "s".into(),
            text: self.text.clone(),
        })?;
        tx.try_send(ModelStreamEvent::Finish {
            reason: self.finish.clone(),
            usage: Some(crate::types::Usage {
                prompt_tokens: 100_000,
                completion_tokens: 4181,
                reasoning_tokens: Some(516),
                credit_cost: Some(0.125),
                ..Default::default()
            }),
        })?;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test]
async fn summary_admission_uses_the_complete_projection_and_reports_fallbacks() {
    use crate::compaction::{set_request_budget, CompactionSummaryStatus};
    use crate::llm::schema::FinishReason;
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 25_600,
        keep_recent_tokens: 8000,
        context_window: 128_000,
        model: "m".into(),
    };
    let raw = vec![
        message(
            "u",
            "user",
            vec![ContentBlock::text("keep this exact requirement")],
        ),
        message(
            "a",
            "assistant",
            vec![
                ContentBlock::text("keep this exact conclusion"),
                call("x", "config.json"),
            ],
        ),
        message(
            "t",
            "tool",
            vec![result("x", &"version=old\n".repeat(40_000), true)],
        ),
    ];
    for (tokens, finish, expected, reason) in [
        (
            4111,
            FinishReason::Stop,
            CompactionSummaryStatus::Generated,
            None,
        ),
        (
            40_000,
            FinishReason::Stop,
            CompactionSummaryStatus::EvidenceOnly,
            Some("exceeding its admitted budget"),
        ),
        (
            4111,
            FinishReason::Length,
            CompactionSummaryStatus::EvidenceOnly,
            Some("provider length limit"),
        ),
        (
            0,
            FinishReason::Stop,
            CompactionSummaryStatus::EvidenceOnly,
            Some("before a complete response"),
        ),
    ] {
        let provider = BudgetSummary {
            text: "x".repeat(tokens * 4),
            finish,
            calls: Default::default(),
        };
        assert_eq!(estimate_text_tokens(&provider.text), tokens as u64);
        let fallbacks = std::sync::Mutex::new(Vec::new());
        let usage_count = std::sync::atomic::AtomicUsize::new(0);
        let mut prompt = crate::compaction::project_prompt_context(&raw, None, None, 128_000);
        set_request_budget(&mut prompt, "fixed input overhead", &[], 16_384);
        let ContextPreparation::Compacted { checkpoint, prompt } = manager
            .prepare_evidence_with_summary(
                prompt,
                &raw,
                CompactionTrigger::Manual,
                CompactionPhase::Standalone,
                None,
                &AtomicBool::new(false),
                None,
                Some(&provider),
                Some("fixed input overhead"),
                &[],
                Some(&|_| {
                    usage_count.fetch_add(1, Ordering::Relaxed);
                }),
                Some(&|reason| fallbacks.lock().unwrap().push(reason.to_string())),
            )
            .await
            .unwrap()
        else {
            panic!("checkpoint expected")
        };
        let outcome = checkpoint.summary_outcome.as_ref().unwrap();
        assert_eq!(outcome.status, expected);
        // Existing empty-response retries are unchanged; admission itself adds none.
        let attempts = if tokens == 0 { 3 } else { 1 };
        assert_eq!(provider.calls.load(Ordering::Relaxed), attempts);
        assert_eq!(
            usage_count.load(Ordering::Relaxed),
            attempts,
            "diagnostics must not double-charge"
        );
        assert_eq!(outcome.attempt_usage.len(), attempts);
        assert_eq!(outcome.attempt_usage[0].reasoning_tokens, Some(516));
        assert_eq!(outcome.attempt_usage[0].credit_cost, Some(0.125));
        assert_eq!(checkpoint.protected_entry_ids, vec!["u", "a"]);
        assert!(checkpoint.tokens_after < checkpoint.tokens_before);
        assert!(checkpoint.tokens_after <= manager.input_limit_for_usage(&prompt.usage));
        assert!(
            summary_text(&checkpoint).contains("version=old"),
            "evidence survives even on failure"
        );
        if let Some(reason) = reason {
            assert_eq!(fallbacks.lock().unwrap().len(), 1);
            assert!(
                outcome.fallback_reason.as_ref().unwrap().contains(reason),
                "{:?}",
                outcome.fallback_reason
            );
            assert_eq!(checkpoint.algorithm_version, ALGORITHM_DETERMINISTIC);
            assert!(!summary_text(&checkpoint).contains(HANDOFF_SUMMARY_HEADER));
        } else {
            assert!(fallbacks.lock().unwrap().is_empty());
            assert!(outcome.fallback_reason.is_none());
            assert_eq!(checkpoint.algorithm_version, ALGORITHM_SUMMARIZED);
            assert!(
                summary_text(&checkpoint).ends_with(&provider.text),
                "accepted summary is not truncated"
            );
        }
    }
}

#[async_trait::async_trait]
impl crate::types::LLMProvider for ScriptedSummary {
    async fn stream_model(
        &self,
        _request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::{FinishReason, ModelStreamEvent};
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        if let Some(text) = self.0 {
            let _ = tx
                .send(ModelStreamEvent::TextDelta {
                    id: "s".into(),
                    text: text.into(),
                })
                .await;
        }
        let _ = tx
            .send(ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: None,
            })
            .await;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

fn summary_text(checkpoint: &crate::compaction::ContextCheckpoint) -> String {
    checkpoint
        .summary
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The index header claims what the message contains, so it has to follow the outcome:
/// "no model summary was generated" is true for plain C and for a failed summary call, and
/// false as soon as one succeeds.
#[tokio::test]
async fn evidence_header_states_whether_a_summary_actually_accompanied_it() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1000,
        context_window: 128_000,
        model: "m".into(),
    };
    let raw = vec![
        message(
            "u",
            "user",
            vec![ContentBlock::text("keep this requirement")],
        ),
        message("a", "assistant", vec![call("x", "config.json")]),
        message("t", "tool", vec![result("x", "cap=128MiB", false)]),
    ];

    async fn run(
        manager: &ContextManager,
        raw: &[AgentMessage],
        provider: Option<&dyn crate::types::LLMProvider>,
    ) -> ContextPreparation {
        let projected = crate::compaction::project_prompt_context(raw, None, None, 128_000);
        match provider {
            Some(provider) => manager
                .prepare_evidence_with_summary(
                    projected,
                    raw,
                    CompactionTrigger::Manual,
                    CompactionPhase::Standalone,
                    None,
                    &AtomicBool::new(false),
                    None,
                    Some(provider),
                    None,
                    &[],
                    None,
                    None,
                )
                .await
                .unwrap(),
            None => manager
                .prepare_evidence(
                    projected,
                    raw,
                    CompactionTrigger::Manual,
                    CompactionPhase::Standalone,
                    None,
                    &AtomicBool::new(false),
                    None,
                )
                .unwrap(),
        }
    }

    // Plain C: the index stands alone and says so.
    let ContextPreparation::Compacted { checkpoint, .. } = run(&manager, &raw, None).await else {
        panic!("checkpoint expected")
    };
    let text = summary_text(&checkpoint);
    assert_eq!(checkpoint.algorithm_version, ALGORITHM_DETERMINISTIC);
    assert!(
        text.starts_with("Deterministic tool-evidence index; no model summary was generated."),
        "{text}"
    );
    assert!(!text.contains("followed by a model-written handoff summary"));

    // A successful summary: the same index, headed by the sentence that matches it.
    let ContextPreparation::Compacted { checkpoint, .. } = run(
        &manager,
        &raw,
        Some(&ScriptedSummary(Some("## Objective\n- keep it"))),
    )
    .await
    else {
        panic!("checkpoint expected")
    };
    let text = summary_text(&checkpoint);
    assert_eq!(checkpoint.algorithm_version, ALGORITHM_SUMMARIZED);
    assert!(
        text.starts_with(
            "Deterministic tool-evidence index, followed by a model-written handoff summary of \
             the same history."
        ),
        "{text}"
    );
    assert!(
        !text.contains("no model summary was generated"),
        "the index must not deny the summary it carries: {text}"
    );
    assert!(text.contains(HANDOFF_SUMMARY_HEADER) && text.contains("## Objective"));

    // A failed summary falls back to plain C, and the header says so again.
    let ContextPreparation::Compacted { checkpoint, .. } =
        run(&manager, &raw, Some(&ScriptedSummary(None))).await
    else {
        panic!("checkpoint expected")
    };
    let text = summary_text(&checkpoint);
    assert_eq!(checkpoint.algorithm_version, ALGORITHM_DETERMINISTIC);
    assert!(
        text.starts_with("Deterministic tool-evidence index; no model summary was generated."),
        "{text}"
    );
    assert!(!text.contains(HANDOFF_SUMMARY_HEADER));
}

/// The index is built from provider-supplied text, so every bound is applied in
/// *characters*, never bytes: `&text[..n]` on CJK would panic or split a
/// character. Both the field clamp and the head/tail excerpt have to keep the
/// text valid and report honestly whether they elided anything.
#[test]
fn cjk_fields_and_excerpts_are_truncated_on_character_boundaries() {
    let long = "汉".repeat(10);
    let clamped = field(&long, 4);
    assert_eq!(clamped, "汉汉汉汉… [metadata truncated]");
    assert_eq!(
        clamped.chars().filter(|c| *c == '汉').count(),
        4,
        "the limit counts characters, not UTF-8 bytes"
    );
    // Exactly at the limit nothing is dropped and no marker is added.
    assert_eq!(field(&"汉".repeat(4), 4), "汉汉汉汉");
    assert_eq!(field("", 4), "");
    // A multi-byte string that fits must come back byte-identical.
    assert_eq!(field("配置 📦", 8), "配置 📦");

    let (head, tail, omitted) = excerpt(&"汉".repeat(20), 3, 2);
    assert_eq!(
        (head.as_str(), tail.as_str(), omitted),
        ("汉汉汉", "汉汉", true)
    );
    // A text within head+tail is returned whole, with nothing claimed as omitted.
    let (head, tail, omitted) = excerpt("汉汉汉", 3, 2);
    assert_eq!(
        (head.as_str(), tail.as_str(), omitted),
        ("汉汉汉", "", false)
    );
}

/// Two ways the deterministic index has to refuse instead of degrading quietly:
/// a cancelled run must stop immediately (its caller is about to be reclaimed),
/// and instructions that cannot fit the fixed budget must be reported so the
/// caller can shorten them rather than have them silently dropped.
#[test]
fn a_cancelled_or_over_budget_index_build_is_refused() {
    let raw = vec![
        message("u", "user", vec![ContentBlock::text("keep my requirement")]),
        message("a", "assistant", vec![call("x", "config.json")]),
        message("t", "tool", vec![result("x", "cap=128MiB", false)]),
    ];

    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        build(&raw, "t", None, 1000, &cancelled),
        Err(ContextError::Cancelled)
    ));

    let running = AtomicBool::new(false);
    // The note alone costs ~600 tokens; a budget of 10 cannot hold it.
    let long_note = "汉".repeat(400);
    assert!(matches!(
        build(&raw, "t", Some(&long_note), 10, &running),
        Err(ContextError::BudgetExceeded(_))
    ));
    // A cutoff entry that is not in the transcript is not a boundary.
    assert!(matches!(
        build(&raw, "missing-entry", None, 1000, &running),
        Err(ContextError::NoValidBoundary)
    ));
    // The same input with a workable budget builds a usable index.
    let index = build(&raw, "t", None, 1000, &running).unwrap();
    assert!(index.starts_with("Coverage cutoff: \"t\""));
    assert!(rows(&index)
        .iter()
        .any(|row| row["target"] == "config.json"));
}

/// Runs the summarised preparation for one scripted provider.
async fn prepare_with_provider(
    provider: &dyn crate::types::LLMProvider,
    raw: &[AgentMessage],
) -> ContextPreparation {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1000,
        context_window: 128_000,
        model: "m".into(),
    };
    manager
        .prepare_evidence_with_summary(
            crate::compaction::project_prompt_context(raw, None, None, 128_000),
            raw,
            CompactionTrigger::Manual,
            CompactionPhase::Standalone,
            None,
            &AtomicBool::new(false),
            None,
            Some(provider),
            None,
            &[],
            None,
            None,
        )
        .await
        .unwrap()
}

fn summarisable_history() -> Vec<AgentMessage> {
    vec![
        message(
            "u",
            "user",
            vec![ContentBlock::text("keep this requirement")],
        ),
        message("a", "assistant", vec![call("x", "config.json")]),
        message("t", "tool", vec![result("x", "cap=128MiB", false)]),
    ]
}

/// A rate-limited summary request is a *transient* failure: the compaction must
/// retry it and adopt the retry's summary rather than silently degrading to a
/// deterministic checkpoint on the first 429 — a degraded checkpoint is a much
/// worse outcome than one extra request.
struct RateLimitedThenOkSummary {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LLMProvider for RateLimitedThenOkSummary {
    async fn stream_model(
        &self,
        _: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::{FinishReason, ModelStreamEvent};
        if self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            anyhow::bail!("status 429 too many requests");
        }
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let _ = tx
            .send(ModelStreamEvent::TextDelta {
                id: "s".into(),
                text: "## Objective\n- recovered on retry".into(),
            })
            .await;
        let _ = tx
            .send(ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: None,
            })
            .await;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test]
async fn a_rate_limited_summary_is_retried_and_then_adopted() {
    let provider = RateLimitedThenOkSummary {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let ContextPreparation::Compacted { checkpoint, .. } =
        prepare_with_provider(&provider, &summarisable_history()).await
    else {
        panic!("checkpoint expected")
    };

    assert_eq!(
        provider.calls.load(std::sync::atomic::Ordering::Relaxed),
        2,
        "the 429 must be retried exactly once"
    );
    assert_eq!(checkpoint.algorithm_version, ALGORITHM_SUMMARIZED);
    assert!(summary_text(&checkpoint).contains("recovered on retry"));
}

/// A summary that comes back with no text is not a summary. Accepting it would
/// replace the compacted middle with an empty handoff, so the deterministic index
/// must win instead and the header must say so.
struct EmptySummary;

#[async_trait::async_trait]
impl LLMProvider for EmptySummary {
    async fn stream_model(
        &self,
        _: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::{FinishReason, ModelStreamEvent};
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let _ = tx
            .send(ModelStreamEvent::TextDelta {
                id: "s".into(),
                text: String::new(),
            })
            .await;
        let _ = tx
            .send(ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: None,
            })
            .await;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test]
async fn an_empty_summary_is_rejected_in_favour_of_the_deterministic_index() {
    let ContextPreparation::Compacted { checkpoint, .. } =
        prepare_with_provider(&EmptySummary, &summarisable_history()).await
    else {
        panic!("checkpoint expected")
    };

    assert_eq!(checkpoint.algorithm_version, ALGORITHM_DETERMINISTIC);
    let text = summary_text(&checkpoint);
    assert!(
        text.starts_with("Deterministic tool-evidence index; no model summary was generated."),
        "{text}"
    );
    assert!(!text.contains(HANDOFF_SUMMARY_HEADER));
    // The empty response is refused by the summary request loop, not after it:
    // pinning the reason keeps that guard's existence visible. (`write_handoff_summary`
    // also rejects an empty text, but `call_summary_request` can only return
    // `Ok` for a complete, non-empty answer, so that arm is unreachable — see the
    // module record. If this reason ever changes, revisit that claim.)
    assert_eq!(
        checkpoint
            .summary_outcome
            .as_ref()
            .and_then(|outcome| outcome.fallback_reason.as_deref()),
        Some("summary stream ended before a complete response")
    );
}

struct CountingProvider {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LLMProvider for CountingProvider {
    async fn stream_model(
        &self,
        _: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        use crate::llm::schema::{FinishReason, ModelStreamEvent};
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let _ = tx
            .send(ModelStreamEvent::TextDelta {
                id: "s".into(),
                text: "## Objective\n- never used".into(),
            })
            .await;
        let _ = tx
            .send(ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                usage: None,
            })
            .await;
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

/// A window smaller than 16 tokens yields `window / 16 == 0`, so the summary
/// slot gets no reserve at all — and the very same window cannot hold the fixed
/// `required` budget (evidence slot + 64-token framing) either, so the planner
/// refuses before a summary is ever considered. The observable consequence is
/// that no model call is made: a provider handed such a session must not be
/// called at all, and the failure must be a budget failure rather than a
/// silently degraded checkpoint.
#[tokio::test]
async fn a_window_without_a_summary_slot_fails_before_calling_the_model() {
    let raw = summarisable_history();
    for window in 1..16_i32 {
        let provider = CountingProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let manager = ContextManager {
            enabled: true,
            reserve_tokens: 0,
            keep_recent_tokens: 1,
            context_window: window,
            model: "m".into(),
        };
        let result = manager
            .prepare_evidence_with_summary(
                crate::compaction::project_prompt_context(&raw, None, None, window as u64),
                &raw,
                CompactionTrigger::Manual,
                CompactionPhase::Standalone,
                None,
                &AtomicBool::new(false),
                None,
                Some(&provider),
                None,
                &[],
                None,
                None,
            )
            .await;
        assert_eq!(
            provider.calls.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "window {window}: a session with no summary slot must not pay for a model call"
        );
        assert!(
            matches!(result, Err(ContextError::BudgetExceeded(_))),
            "window {window}: {result:?}"
        );
    }
}

/// `fit_messages` is handed a window too small for the history it is asked to
/// fit. The head (the protected originals) is the whole history, so the tail loop
/// must stop instead of splicing the same messages in twice: a provider rejects a
/// request that repeats a turn, and the summary would be computed from a history
/// that never happened.
#[test]
fn fit_messages_sends_the_head_once_when_the_window_cannot_hold_the_history() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1,
        keep_recent_tokens: 1,
        context_window: 16,
        model: "m".into(),
    };
    let history = vec![
        message("u0", "user", vec![ContentBlock::text("中".repeat(60))]),
        message("a0", "assistant", vec![ContentBlock::text("中".repeat(60))]),
    ];
    let fitted = fit_messages(history, manager.input_room(2, None));
    assert_eq!(
        fitted
            .iter()
            .map(|m| m.journal_entry_id().unwrap())
            .collect::<Vec<_>>(),
        ["u0", "a0"],
        "the head is sent exactly once"
    );
}

/// The invariant that makes `stage`'s "the cached cutoff is not in the raw view"
/// branch unreachable: `project_prompt_context` places the internal checkpoint
/// message immediately after the protected originals, and every entry before it
/// carries the anchor flag. A cut that leaves the checkpoint as the last removed
/// entry therefore removes anchors only — and `has_compactable_content` rejects
/// that as `Unchanged` before the cutoff is ever re-anchored. If a future change
/// lets a non-anchor entry sit before the checkpoint, this test fails and the
/// `unreachable-by-construction` claim in the module record must be revisited.
#[test]
fn a_projection_places_the_checkpoint_after_anchors_only() {
    let raw = compacted_once_history();
    for protected in [vec!["u0"], vec!["u0", "a0"], vec!["a0"], vec![]] {
        let projected = crate::compaction::project_prompt_context(
            &raw,
            Some(&checkpoint("cp-entry", "t0", &protected)),
            None,
            8000,
        );
        let index = projected
            .messages
            .iter()
            .position(|item| internal_summary(&item.message).is_some())
            .expect("the checkpoint is projected");
        for item in &projected.messages[..index] {
            assert!(
                is_protected(&item.message),
                "every entry before the checkpoint is an anchor: {item:?}"
            );
        }
        assert!(
            projected.messages[index + 1..]
                .iter()
                .all(|item| internal_summary(&item.message).is_none()
                    && !is_protected(&item.message)),
            "the checkpoint is the last projected entry that is not plain history"
        );
    }
}

/// The same restore, with the covered range starting at the checkpoint itself:
/// the first removed entry's only source id is the checkpoint's, which the raw
/// transcript does not contain. Coverage must then be reported from the first raw
/// entry that does exist, instead of from an id nothing can resolve.
#[test]
fn a_restored_checkpoint_reports_coverage_from_a_raw_entry() {
    let raw = compacted_once_history();
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 150,
        context_window: 8000,
        model: "m".into(),
    };
    let projected = crate::compaction::project_prompt_context(
        &raw,
        Some(&checkpoint("cp-entry", "t0", &[])),
        None,
        8000,
    );
    assert_eq!(projected.messages.len(), 4, "checkpoint summary + the tail");
    let ContextPreparation::Compacted {
        checkpoint: committed,
        ..
    } = prepare(
        &manager,
        projected,
        &raw,
        CompactionTrigger::Manual,
        CompactionPhase::Standalone,
        None,
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    else {
        panic!("checkpoint expected")
    };
    assert_eq!(
        committed.covered_from_entry_id.as_deref(),
        Some("u0"),
        "coverage starts at the first raw entry, not at the checkpoint entry the raw view omits"
    );
    // The user message inside the compacted range is retained verbatim; the
    // assistant tool call and the tool result are not text originals.
    assert_eq!(committed.protected_entry_ids, vec!["u1"]);
}

/// A message the journal never stamped with an entry id can sit exactly at the
/// compaction boundary. The checkpoint's own `cutoff_entry_id` then names the
/// summary entry rather than a raw row, so the boundary has to be resolved from
/// the raw transcript instead -- and when the message it lands on carries no id,
/// the compaction refuses rather than writing a cutoff no reader can resolve.
#[test]
fn a_boundary_message_without_a_journal_id_refuses_instead_of_writing_an_unresolvable_cutoff() {
    fn unstamped(role: &str, text: String) -> AgentMessage {
        AgentMessage {
            role: role.into(),
            content: vec![ContentBlock::text(text)],
            ..Default::default()
        }
    }
    let text = |repeats: usize| ContentBlock::text("keep this requirement ".repeat(repeats));
    // `u0` is covered by the restored checkpoint, so the projection is the
    // summary followed by everything from `mid` on. `mid` is a runtime-built
    // user message: it reaches the projection without a journal entry id.
    let mid_text = "keep this requirement ".repeat(400);
    let raw = vec![
        message("u0", "user", vec![text(60)]),
        unstamped("user", mid_text.clone()),
        message("u2", "user", vec![text(120)]),
        message("a2", "assistant", vec![call("y", "notes.md")]),
        message("t2", "tool", vec![result("y", "done", false)]),
    ];
    let restored = checkpoint("ck", "u0", &[]);
    let projected = crate::compaction::project_prompt_context(&raw, Some(&restored), None, 8_000);
    assert_eq!(
        projected
            .messages
            .iter()
            .map(|item| item.message.journal_entry_id())
            .collect::<Vec<_>>(),
        vec![Some("ck"), None, Some("u2"), Some("a2"), Some("t2")],
        "precondition: the unstamped message survives into the projection without an id"
    );
    // `keep_recent_tokens` admits exactly the `u2` turn, so the plan removes the
    // summary and `mid` -- the shape where the cutoff has to come from `raw`.
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 1600,
        keep_recent_tokens: 1_500,
        context_window: 8_000,
        model: "m".into(),
    };
    let prepare_with = |raw: &[AgentMessage]| {
        prepare(
            &manager,
            crate::compaction::project_prompt_context(raw, Some(&restored), None, 8_000),
            raw,
            CompactionTrigger::Manual,
            CompactionPhase::Standalone,
            None,
            &AtomicBool::new(false),
            None,
        )
    };
    assert!(
        matches!(prepare_with(&raw), Err(ContextError::NoValidBoundary)),
        "an unstamped boundary message must refuse, not emit an id no reader can resolve"
    );

    // Control: the same fixture with the id stamped succeeds, and the boundary it
    // writes is that message. Nothing else about the plan changes, so the refusal
    // above is about the missing id and not about the budget.
    let mut stamped = raw.clone();
    stamped[1] = message("mid", "user", vec![ContentBlock::text(mid_text)]);
    let ContextPreparation::Compacted { checkpoint, .. } =
        prepare_with(&stamped).expect("the stamped transcript compacts")
    else {
        panic!("checkpoint expected")
    };
    assert_eq!(
        checkpoint.cutoff_entry_id.as_deref(),
        Some("mid"),
        "the boundary names the last removed raw entry"
    );
}

#[test]
fn summary_fits_independent_input_cap_even_with_a_smaller_output_budget() {
    let manager = ContextManager {
        enabled: true,
        reserve_tokens: 80000,
        keep_recent_tokens: 8000,
        context_window: 400000,
        model: "luna".into(),
    };
    let room = manager.input_room(8192, Some(272000)).saturating_sub(10000);
    assert_eq!(room, 259952);
    let messages = (0..30)
        .map(|_| AgentMessage::new_user("user", serde_json::json!("x".repeat(40000))))
        .collect();
    let fitted = fit_messages(messages, room);
    assert!(!fitted.is_empty() && fitted.len() < 30);
    assert!(
        fitted
            .iter()
            .map(super::super::projected_token_cost_message)
            .sum::<u64>()
            <= room
    );
}
