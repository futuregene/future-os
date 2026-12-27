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

fn assert_window(model: &Model, effective: i32, raw: i64) {
    assert_eq!(model.context_window, effective);
    let target = ResolvedModelTarget::from_model(model, String::new(), None, None).unwrap();
    let start = thread_params(&target, &request()).unwrap();
    assert_eq!(start["config"]["model_context_window"], raw);
}

#[test]
fn gpt_uses_the_advertised_maximum_and_percentage_independently() {
    for (metadata, effective, raw) in [
        (
            json!({"maxContextWindow":2000001,"effectiveContextWindowPercent":90}),
            1_800_000,
            2_000_001,
        ),
        (json!({"maxContextWindow":2000000}), 1_900_000, 2_000_000),
        (
            json!({"effectiveContextWindowPercent":80}),
            697_600,
            872_000,
        ),
        (
            json!({"maxContextWindow":500000,"effectiveContextWindowPercent":100}),
            500_000,
            500_000,
        ),
        (
            json!({"maxContextWindow":i64::MAX,"effectiveContextWindowPercent":0}),
            828_400,
            872_000,
        ),
    ] {
        let mut row = metadata;
        row["model"] = json!("gpt-test");
        assert_window(&model(&row).unwrap(), effective, raw);
    }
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
    assert_eq!(start["baseInstructions"], "");
    assert_eq!(start["developerInstructions"], "Host rules");
    assert_eq!(start["allowProviderModelFallback"], false);
    let mut blank = request();
    blank.system_prompt.clear();
    blank.tools.clear();
    let empty = thread_params(&target, &blank).unwrap();
    assert_eq!(empty["developerInstructions"], "");
    assert_eq!(empty["baseInstructions"], "");
    assert_eq!(start["dynamicTools"][0]["name"], "read");
    assert_eq!(turn_params("t", "persistent")["effort"], "persistent");
    assert_eq!(turn_params("t", "ultra")["effort"], "ultra");
    assert_eq!(
        turn_params("t", "default"),
        json!({"threadId":"t","input":[]})
    );
}

#[test]
fn persistent_guidance_is_local_to_the_selected_effort() {
    let m = model(&json!({"model":"gpt-test"})).unwrap();
    let mut target = ResolvedModelTarget::from_model(&m, String::new(), None, Some(128)).unwrap();
    let r = request();
    let original = thread_params(&target, &r).unwrap();
    let host = original["developerInstructions"].as_str().unwrap();
    assert!(host.starts_with("Host rules") && host.contains("128 tokens"));
    assert!(!host.contains("<persistent_mode>"));

    for level in [
        "", "default", "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ] {
        target.generation.thinking_level = "persistent".into();
        let mut active = thread_params(&target, &r).unwrap();
        let instructions = active["developerInstructions"].as_str().unwrap();
        assert!(instructions.starts_with(host));
        assert_eq!(instructions.matches("<persistent_mode>").count(), 1);
        assert_eq!(thread_params(&target, &r).unwrap(), active);
        active["developerInstructions"] = json!(host);
        assert_eq!(active, original);

        target.generation.thinking_level = level.into();
        assert_eq!(thread_params(&target, &r).unwrap(), original, "{level:?}");
    }
    assert_eq!(r.system_prompt, "Host rules");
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

fn discovered_gpt_astra() -> Model {
    model(&json!({
        "model": "gpt-6.3-astra",
        "displayName": "GPT-6.3-Astra",
        "inputModalities": ["text", "image"],
        "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}],
        "defaultReasoningEffort": "high"
    }))
    .unwrap()
}

fn write_codex_models(home: &crate::test_support::TestHome, models: Value) {
    let path = home.models_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({"providers": {"codex-cli": {"models": models}}}).to_string(),
    )
    .unwrap();
}

#[test]
fn pricing_catalogue_reload_keeps_current_request_and_final_cny_overrides() {
    use crate::{agent::Pricing, types::Usage};
    let home = crate::test_support::TestHome::new();
    let id = "gpt-6.3-astra";
    let mut registry = Registry::new();
    assert!(registry.replace_codex_models(vec![discovered_gpt_astra()]));
    let price = |registry: &Registry| {
        let (_, m, _) = registry
            .resolve_request_target("codex-cli/gpt-6.3-astra")
            .unwrap();
        Pricing::new("", Some(&m))
    };
    let first = price(&registry);
    let u = Usage {
        prompt_tokens: 1000,
        completion_tokens: 100,
        cache_read_tokens: Some(500),
        cache_write_tokens: Some(200),
        provider_metadata: Some(serde_json::Map::from_iter([(
            "codex".into(),
            json!({"cacheWrite12hTokens":100,"serviceTier":"fast"}),
        )])),
        ..Default::default()
    };
    let original = first.parts(&u);
    let custom = json!({"input":1,"output":2,"cacheRead":0,"cacheWrite":3,"cacheWrite12h":5,"longContext":{"after":999,"input":3,"output":4},"fast":2});
    write_codex_models(
        &home,
        json!([{"id":id,"pricingUsd":custom,"cost":{"output":0.25}}]),
    );
    registry.reload();
    let updated = price(&registry);
    let expected = [
        300. * 7. * 6. / 1e6,
        100. * 0.25 / 1e6,
        0.,
        100. * (3. + 5.) * 7. * 6. / 1e6,
    ];
    for (got, want) in updated.parts(&u).iter().zip(expected) {
        assert!((got - want).abs() < 1e-12);
    }
    assert_eq!(first.parts(&u), original);
    for bad in [
        json!({"input":1}),
        json!({"input":-1,"output":1,"cacheWrite":2,"cacheRead":0}),
        json!(null),
    ] {
        write_codex_models(&home, json!([{"id":id,"pricingUsd":bad}]));
        registry.reload();
        assert_eq!(price(&registry).parts(&u), original);
    }
    write_codex_models(
        &home,
        json!([{"id":id,"pricingUsd":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]),
    );
    registry.reload();
    let free = price(&registry);
    assert_eq!(free.record(&u, free.parts(&u))["estimatedCostCny"], 0.0);
}

#[test]
fn models_json_overrides_codex_limits_without_suppressing_discovery() {
    let home = crate::test_support::TestHome::new();
    write_codex_models(
        &home,
        json!([{"id": "gpt-6.3-astra", "contextWindow": 524_288, "maxTokens": 32_768}]),
    );

    let mut registry = Registry::new();
    assert!(registry.replace_codex_models(vec![discovered_gpt_astra()]));

    let configured = registry
        .resolve("codex-cli/gpt-6.3-astra")
        .expect("configured Codex model resolves");
    assert_eq!(configured.context_window, 524_288);
    assert_eq!(configured.max_tokens, 32_768);
    assert_eq!(crate::models::effective_max_tokens(&configured), 32_768);
    // The override inherits the discovered transport and model metadata.
    assert_eq!(configured.base_url, ENDPOINT);
    assert_eq!(configured.api, "openai-responses");
    assert_eq!(configured.name, "Codex · GPT-6.3-Astra");
    assert_eq!(
        configured.allowed_thinking_levels(),
        ["default", "low", "high"]
    );
    assert!(configured.input.iter().any(|input| input == "image"));
    assert!(registry
        .resolve_request_target("codex-cli/gpt-6.3-astra")
        .is_some());
    assert_eq!(
        registry
            .all_models()
            .iter()
            .filter(|m| m.provider == PROVIDER && m.id == "gpt-6.3-astra")
            .count(),
        1,
        "the override must not create a second catalog entry"
    );

    let target = ResolvedModelTarget::from_model(&configured, String::new(), None, None).unwrap();
    let start = thread_params(&target, &request()).unwrap();
    assert_eq!(GPT_FALLBACK.thread_window(524_288), 551_883);
    assert_eq!(start["config"]["model_context_window"], 551_883);
}

#[test]
fn custom_window_tracks_discovered_percentage_and_omitted_window_tracks_rediscovery() {
    let home = crate::test_support::TestHome::new();
    let id = "codex-cli/gpt-test";
    write_codex_models(&home, json!([{"id":"gpt-test","maxTokens":32768}]));
    let mut registry = Registry::new();
    let discover = |percent| {
        model(&json!({"model":"gpt-test", "maxContextWindow":2000000,
        "effectiveContextWindowPercent":percent}))
        .unwrap()
    };
    assert!(registry.replace_codex_models(vec![discover(80)]));
    assert_window(&registry.resolve(id).unwrap(), 1_600_000, 2_000_000);
    assert!(registry.replace_codex_models(vec![discover(90)]));
    assert_window(&registry.resolve(id).unwrap(), 1_800_000, 2_000_000);

    // Even the old fallback is a real override if explicitly configured.
    write_codex_models(&home, json!([{"id":"gpt-test","contextWindow":828400}]));
    registry.reload();
    assert_window(&registry.resolve(id).unwrap(), 828_400, 920_445);
    assert!(registry.replace_codex_models(vec![discover(80)]));
    assert_window(&registry.resolve(id).unwrap(), 828_400, 1_035_500);
    write_codex_models(&home, json!([]));
    registry.reload();
    assert_window(&registry.resolve(id).unwrap(), 1_600_000, 2_000_000);
}

#[test]
fn codex_models_json_omitted_limits_keep_discovery_defaults() {
    let home = crate::test_support::TestHome::new();
    write_codex_models(&home, json!([{"id": "gpt-6.3-astra"}]));

    let mut registry = Registry::new();
    assert!(registry.replace_codex_models(vec![discovered_gpt_astra()]));

    let configured = registry.resolve("codex-cli/gpt-6.3-astra").unwrap();
    assert_eq!(configured.context_window, GPT_FALLBACK.effective());
    assert_eq!(configured.max_tokens, crate::models::MAX_OUTPUT_TOKENS);
    assert_eq!(crate::models::effective_max_tokens(&configured), 65_536);
    assert_eq!(configured.name, "Codex · GPT-6.3-Astra");
    assert_eq!(
        configured.allowed_thinking_levels(),
        ["default", "low", "high"]
    );
}

#[test]
fn reload_picks_up_and_clears_codex_models_json_limits() {
    let home = crate::test_support::TestHome::new();
    write_codex_models(
        &home,
        json!([{"id": "gpt-6.3-astra", "contextWindow": 524_288, "maxTokens": 32_768}]),
    );
    let mut registry = Registry::new();
    assert!(registry.replace_codex_models(vec![discovered_gpt_astra()]));
    assert_eq!(
        registry
            .resolve("codex-cli/gpt-6.3-astra")
            .unwrap()
            .context_window,
        524_288
    );

    write_codex_models(
        &home,
        json!([{"id": "gpt-6.3-astra", "contextWindow": 600_000, "maxTokens": 40_000}]),
    );
    registry.reload();
    let updated = registry.resolve("codex-cli/gpt-6.3-astra").unwrap();
    assert_eq!(updated.context_window, 600_000);
    assert_eq!(updated.max_tokens, 40_000);
    assert_eq!(updated.base_url, ENDPOINT);

    write_codex_models(&home, json!([]));
    registry.reload();
    let reverted = registry.resolve("codex-cli/gpt-6.3-astra").unwrap();
    assert_eq!(reverted.context_window, GPT_FALLBACK.effective());
    assert_eq!(reverted.max_tokens, crate::models::MAX_OUTPUT_TOKENS);
    assert_eq!(reverted.base_url, ENDPOINT);
}

#[test]
fn cli_media_and_overrides_follow_the_live_catalog() {
    let home = crate::test_support::TestHome::new();
    write_codex_models(&home, json!([{"id":"gpt-test","contextWindow":600000}]));
    let mut registry = Registry::new();
    let id = "codex-cli/gpt-test";
    let row = json!({"model":"gpt-test","inputModalities":["text","image","audio","video"]});
    let cached = discovery::windows(
        &json!({"client_version":"v","models":[{"slug":"gpt-test","supports_image_detail_original":true}]}),
        "v",
    );
    let discovered = model_with_cache(&row, &cached).unwrap();
    registry.replace_codex_models(vec![discovered.clone()]);
    let media = registry.request_model_input_modalities(id);
    assert!(media.audio && media.image && media.original_image && !media.video);
    let m = registry.resolve(id).unwrap();
    let target = ResolvedModelTarget::from_model(&m, String::new(), None, None).unwrap();
    assert!(target.capabilities.supports_audio_input && target.capabilities.original_image);
    assert!(!target.capabilities.supports_video_input);
    let new = model_with_cache(&json!({"model":"gpt-test","inputModalities":["text","image"],"supportsImageDetailOriginal":false}),&cached).unwrap();
    registry.replace_codex_models(vec![new]);
    let media = registry.request_model_input_modalities(id);
    assert!(media.image && !media.audio && !media.original_image);
    registry.replace_codex_models(vec![]);
    assert!(registry.resolve(id).is_none());
    assert!(registry.resolve("gpt-test").is_none());
    assert!(registry.default_for_provider(PROVIDER).is_none());
    assert!(!registry.all_models().iter().any(|m| m.provider == PROVIDER));
    assert!(!registry.reference_is_stale(id));
    registry.replace_codex_models(vec![discovered]);
    assert_eq!(registry.resolve(id).unwrap().context_window, 600000);
    assert!(registry.request_model_accepts_audio(id));
    write_codex_models(
        &home,
        json!([{"id":"gpt-test","modalities":["text","video"]}]),
    );
    registry.reload();
    let restricted = registry.request_model_input_modalities(id);
    assert!(!restricted.audio && !restricted.image && !restricted.video);
}

#[test]
fn codex_budget_is_advisory_and_video_uses_only_available_tools() {
    let m = discovered_gpt_astra();
    let target = ResolvedModelTarget::from_model(&m, String::new(), None, Some(64)).unwrap();
    let mut r = request();
    r.messages.push(crate::types::AgentMessage {
        role: "user".into(),
        metadata: Some(
            json!({"attachments":[{"kind":"file","path":"abc.mp4"}]})
                .as_object()
                .unwrap()
                .clone(),
        ),
        ..Default::default()
    });
    let start = thread_params(&target, &r).unwrap();
    let instructions = start["developerInstructions"].as_str().unwrap();
    assert!(instructions.contains("64 tokens") && !instructions.contains("FFmpeg"));
    for name in ["shell", "view_image"] {
        let mut tool = r.tools[0].clone();
        tool.function.name = name.into();
        r.tools.push(tool);
    }
    let start = thread_params(&target, &r).unwrap();
    let instructions = start["developerInstructions"].as_str().unwrap();
    assert!(instructions.contains("FFmpeg") && !instructions.contains("abc.mp4"));
    r.messages.push(crate::types::AgentMessage {
        role: "user".into(),
        metadata: Some(serde_json::Map::from_iter([(
            "viewImage".into(),
            json!(["frame"]),
        )])),
        ..Default::default()
    });
    assert_eq!(thread_params(&target, &r).unwrap(), start);
    r.messages.push(crate::types::AgentMessage {
        role: "user".into(),
        content: vec![crate::types::ContentBlock::text("next question")],
        ..Default::default()
    });
    assert!(
        !thread_params(&target, &r).unwrap()["developerInstructions"]
            .as_str()
            .unwrap()
            .contains("FFmpeg")
    );
}

#[test]
fn idle_timeout_errors_name_the_codex_transport_and_the_wait() {
    let message = format!("{:#}", idle_timeout_error(300));
    assert!(
        message.starts_with("[RESPONSE_TIMEOUT] idle_timeout"),
        "{message}"
    );
    assert!(
        message.contains("no reasoning or text for 300 seconds"),
        "{message}"
    );
}

#[cfg(unix)]
#[test]
fn app_server_stderr_is_retained_in_the_log() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
        type Writer = Capture;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("fake-codex");
    std::fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
IFS= read -r initialize
printf '%s\n' '{"id":1,"result":{}}'
IFS= read -r initialized
i=0
while [ "$i" -lt 40 ]; do
  printf '%s\n' 'CODE_STDERR_MARKER' >&2
  sleep 0.05
  i=$((i + 1))
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();

    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        // Interest is cached per callsite; recompute it once this thread's
        // subscriber is the active default rather than when it was built.
        // Interest is cached per callsite and a parallel test's child can hit
        // the same callsite before this subscriber is visible to it; recompute
        // on this thread until a marker line lands in the capture.
        runtime.block_on(async {
            let _server = Server::connect(binary.clone()).await.unwrap();
            for _ in 0..100 {
                tracing::callsite::rebuild_interest_cache();
                let text = String::from_utf8_lossy(&capture.0.lock().unwrap().clone()).into_owned();
                if text.contains("CODE_STDERR_MARKER") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    });
    let text = String::from_utf8_lossy(&capture.0.lock().unwrap().clone()).into_owned();
    assert!(
        text.contains("Codex app-server stderr"),
        "{text:?} marker={:?}",
        std::fs::read_to_string(binary.with_extension("marker"))
    );
    assert!(text.contains("CODE_STDERR_MARKER"), "{text:?}");
}

#[test]
fn revoked_credentials_are_not_misreported_as_an_incompatible_binary() {
    for e in [
        json!({"code":401}),
        json!({"data":{"statusCode":401}}),
        json!({"message":"Your token has expired (private)"}),
    ] {
        assert!(super::needs_login(&e));
    }
    assert!(!super::needs_login(
        &json!({"code":403,"message":"plan not available"})
    ));
    assert!(!super::needs_login(
        &json!({"message":"network unavailable"})
    ));
    assert!(!super::account_available(&json!({"account":{}})));
    assert!(!super::account_available(&json!({"account":false})));
    assert!(super::account_available(
        &json!({"account":{"type":"chatgpt"}})
    ));
    assert!(super::account_available(
        &json!({"requiresOpenaiAuth":false})
    ));
}
