use super::*;
use crate::llm::schema::{FinishReason, ModelStreamEvent as Event};
use crate::models::Registry;
use crate::types::{FunctionDef, ToolDef};

fn request() -> ModelRequest {
    ModelRequest {
        model: "test".into(),
        system_prompt: "Host rules".into(),
        messages: Vec::new(),
        tools: vec![ToolDef {
            tool_type: "function".into(),
            function: FunctionDef {
                name: "read".into(),
                description: "Read a file".into(),
                parameters: json!({"type":"object"}),
            },
        }],
    }
}

#[test]
fn discovery_preserves_the_model_specific_vocabulary_and_identity() {
    let m = model(&json!({
        "model":"test", "displayName":"Test", "inputModalities":["text","image"],
        "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"ultra"},{"reasoningEffort":"low"}],
        "defaultReasoningEffort":"ultra"
    })).unwrap();
    assert_eq!(m.allowed_thinking_levels(), ["default", "low", "ultra"]);
    assert_eq!(m.default_thinking_level.as_deref(), Some("ultra"));
    assert_eq!(m.clamp_thinking_level("high"), "default");
    assert!(model(&json!({"model":"old","hidden":true})).is_none());
    let astra = model(&json!({"model":"gpt-6.3-astra"})).unwrap();
    assert_eq!(astra.cost.input, 56.);
    assert_eq!(astra.cost.output, 280.);
    let plain = model(&json!({"model":"plain","defaultReasoningEffort":"medium"})).unwrap();
    assert_eq!(plain.allowed_thinking_levels(), ["default"]);
    assert!(plain.default_thinking_level.is_none());
    let mut reg = Registry::from_models_and_auth(vec![], "{}");
    assert!(!reg.reference_is_stale("codex-cli/test"));
    reg.replace_codex_models(vec![m, plain]);
    assert!(reg.request_model_accepts_images("codex-cli/test"));
    assert!(!reg.request_model_accepts_images("codex-cli/plain"));
    assert!(reg.resolve_request_target("codex-cli/missing").is_none());
    let (name, entry, key) = reg.resolve_request_target("codex-cli/test").unwrap();
    assert!(key.is_empty());
    assert_eq!(name, "codex-cli/test");
    assert_eq!(entry.base_url, ENDPOINT);
    reg.replace_codex_models(vec![]);
    assert!(reg.resolve_request_target("codex-cli/test").is_none());
    assert!(!reg.reference_is_stale("codex-cli/test"));
}

#[test]
fn gpt_budgets_apply_to_discovery_and_each_ephemeral_thread() {
    for id in ["gpt-5.6-luna", "gpt-6.3-astra"] {
        let m = model(&json!({"model":id})).unwrap();
        assert_eq!(m.context_window, 828_400);
        assert_eq!(crate::models::effective_max_tokens(&m), 65_536);
        let target = ResolvedModelTarget::from_model(&m, String::new(), None, None).unwrap();
        let start = thread_params(&target, &request()).unwrap();
        assert_eq!(start["config"]["model_context_window"], 872_000);
    }
}

#[test]
fn gpt_thread_requests_the_full_window_without_applying_the_discount_twice() {
    let m = model(&json!({"model":"gpt-6.3-astra", "contextWindow":272000, "maxContextWindow":872000, "effectiveContextWindowPercent":95})).unwrap();
    assert_eq!(m.context_window, 828400);
    let target = ResolvedModelTarget::from_model(&m, String::new(), None, None).unwrap();
    let start = thread_params(&target, &request()).unwrap();
    assert_eq!(start["config"]["model_context_window"], 872_000);
}

#[test]
fn starts_only_with_host_tools_and_passes_effort_verbatim() {
    let m = model(&json!({"model":"test"})).unwrap();
    let target = ResolvedModelTarget::from_model(&m, String::new(), None, None).unwrap();
    let start = thread_params(&target, &request()).unwrap();
    assert_eq!((m.context_window, m.max_tokens), (128_000, 0));
    assert!(start.get("config").is_none());
    assert_eq!(start["model"], "test");
    assert_eq!(start["ephemeral"], true);
    assert_eq!(start["isolatedDynamicTools"], true);
    assert_eq!(start["environments"], json!([]));
    assert_eq!(start["baseInstructions"], "Host rules");
    assert_eq!(start["dynamicTools"][0]["name"], "read");
    assert_eq!(turn_params("t", "persistent")["effort"], "persistent");
    assert_eq!(turn_params("t", "ultra")["effort"], "ultra");
    assert_eq!(
        turn_params("t", "default"),
        json!({"threadId":"t","input":[]})
    );
}

#[test]
fn streams_public_summary_and_text_once_and_accounts_usage() {
    let mut turn = events::Turn::default();
    let mut decode = |method: &str, mut params: Value| {
        params["threadId"] = json!("t");
        turn.decode(&json!({"method":method,"params":params}), "t", &request())
            .unwrap()
    };
    assert!(decode(
        "item/reasoning/textDelta",
        json!({"itemId":"r","delta":"private"})
    )
    .is_empty());
    let summary = decode(
        "item/reasoning/summaryTextDelta",
        json!({"itemId":"r","delta":"plan"}),
    );
    assert!(
        matches!(&summary[..],[Event::ReasoningStart{..},Event::ReasoningDelta{text,..}] if text=="plan")
    );
    let end = decode(
        "item/completed",
        json!({"item":{"type":"reasoning","id":"r","summary":["plan"],"content":["private"]}}),
    );
    assert!(matches!(&end[..], [Event::ReasoningEnd { .. }]));
    let start = decode(
        "item/agentMessage/delta",
        json!({"itemId":"a","delta":"Hi"}),
    );
    assert!(matches!(&start[..],[Event::TextStart{..},Event::TextDelta{text,..}] if text=="Hi"));
    let tail = decode(
        "item/completed",
        json!({"item":{"id":"a","type":"agentMessage","text":"Hi!"}}),
    );
    assert!(matches!(&tail[..],[Event::TextDelta{text,..},Event::TextEnd{..}] if text=="!"));
    decode(
        "thread/tokenUsage/updated",
        json!({"tokenUsage":{"total":{"inputTokens":42,"cachedInputTokens":7}}}),
    );
    let done = decode("turn/completed", json!({"turn":{"status":"completed"}}));
    assert!(
        matches!(&done[..],[Event::Finish{reason:FinishReason::Stop,usage:Some(u)}] if u.prompt_tokens==42 && u.cache_read_tokens==Some(7))
    );
}

#[test]
fn only_advertised_tool_requests_reach_the_normal_run_loop() {
    let mut turn = events::Turn::default();
    let mut frame = json!({"method":"item/tool/call","id":0,"params":{"threadId":"t","tool":"read","callId":"c","arguments":{"path":"file"}}});
    let result = turn.decode(&frame, "t", &request()).unwrap();
    assert!(matches!(&result[..],[
        Event::ToolInputStart{..},Event::ToolInputEnd{id,name,arguments,..},Event::Finish{reason:FinishReason::ToolCalls,..}
    ] if id=="c" && name=="read" && arguments["path"]=="file"));
    assert!(turn.decode(&frame, "other", &request()).is_err());
    frame["params"]["tool"] = json!("other");
    assert!(turn.decode(&frame, "t", &request()).is_err());
    frame["method"] = json!("item/commandExecution/requestApproval");
    assert!(turn.decode(&frame, "t", &request()).is_err());
}

#[test]
fn distinguishes_interrupt_retry_and_terminal_failure() {
    let mut turn = events::Turn::default();
    let mut frame = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"status":"interrupted"}}});
    let result = turn.decode(&frame, "t", &request()).unwrap();
    assert!(matches!(
        result[..],
        [Event::Finish {
            reason: FinishReason::Cancelled,
            ..
        }]
    ));
    frame["params"]["turn"] = json!({"status":"failed","error":{"message":"bad model"}});
    assert!(turn
        .decode(&frame, "t", &request())
        .unwrap_err()
        .to_string()
        .contains("bad model"));
    let retry = json!({"method":"error","params":{"threadId":"t","willRetry":true}});
    assert!(turn.decode(&retry, "t", &request()).unwrap().is_empty());
}
