use super::*;
use crate::agent::Pricing;
use crate::llm::schema::FinishReason;
use crate::types::{AgentMessage, ContentBlock, FunctionDef, ToolDef, Usage};
use serde_json::json;

fn row() -> Value {
    json!({"providerID":"opencode-go","id":"demo-free","type":"chat","enabled":true,
        "name":"Demo","headers":{"private":"do not forward"},"settings":{"baseURL":"https://unused.invalid"},
        "capabilities":{"input":["text","image","video"]},"variants":[{"id":"low"},{"id":"high"},{"id":"low"}],
        "experimental":{"defaultVariant":"high"},"limit":{"context":1048576,"output":1048576},
        "cost":[{"input":0,"output":0,"cache":{"read":0,"write":0}}]})
}
fn fixture() -> (ResolvedModelTarget, ModelRequest) {
    let m = model(&row()).unwrap();
    (
        ResolvedModelTarget::from_model(&m, String::new(), None, Some(64)).unwrap(),
        ModelRequest {
            model: m.id,
            system_prompt: "Host policy".into(),
            messages: vec![],
            tools: vec![ToolDef {
                tool_type: "function".into(),
                function: FunctionDef {
                    name: "read".into(),
                    description: "read file".into(),
                    parameters: json!({"type":"object"}),
                },
            }],
        },
    )
}
fn response(text: &str) -> Value {
    json!({"text":text,"tokens":{"input":223,"output":5,"reasoning":13,"cache":{"read":256,"write":6}},"cost":0.0})
}

#[test]
fn only_cli_routes_with_explicit_metadata_are_imported() {
    let mut r = row();
    let go = model(&r).unwrap();
    assert_eq!(go.id, "opencode-go/demo-free");
    assert_eq!(go.thinking_levels, ["low", "high"]);
    assert_eq!(go.default_thinking_level.as_deref(), Some("high"));
    assert_eq!(go.input, ["text", "image"]);
    assert_eq!(go.context_window, 1048576);
    assert_eq!(
        crate::models::effective_max_tokens(&go),
        crate::models::MAX_OUTPUT_TOKENS
    );
    assert!(go.headers.is_empty() && go.api_key.is_empty());
    assert!(!serde_json::to_string(&go)
        .unwrap()
        .contains("do not forward"));
    r["providerID"] = json!("opencode");
    assert_eq!(model(&r).unwrap().id, "opencode/demo-free");
    for (k, v) in [
        ("providerID", json!("deepseek")),
        ("type", json!("image")),
        ("enabled", json!(false)),
        ("id", json!("../foreign")),
        ("limit", json!({"context":0})),
    ] {
        let mut bad = r.clone();
        bad[k] = v;
        assert!(model(&bad).is_none());
    }
}

#[test]
fn transient_prompt_projects_ordered_images_not_reasoning_or_private_metadata() {
    let (target, mut request) = fixture();
    for id in ["YQ==", "Yg=="] {
        request.messages.push(AgentMessage {
            role: "user".into(),
            content: vec![
                ContentBlock::reasoning("private", Default::default()),
                ContentBlock::image(format!("data:image/png;base64,{id}")),
            ],
            metadata: Some(serde_json::Map::from_iter([
                ("viewImage".into(), json!([id])),
                ("sensitive".into(), json!("private")),
            ])),
            ..Default::default()
        });
    }
    let p = protocol::Prompt::new(&target, &request).unwrap();
    let text = p.value["system"].as_str().unwrap();
    assert!(text.contains("Host policy") && text.contains("64 tokens"));
    assert!(p.value["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains(&p.marker));
    assert_eq!(p.value["files"][0]["name"], "image-1.png");
    assert_eq!(
        p.value["messages"][0]["content"][2],
        json!({"type":"image","index":1})
    );
    assert_eq!(p.value["files"][1]["uri"], "data:image/png;base64,Yg==");
    assert!(!text.contains("private") && !text.contains("base64"));
    assert!(!p.value.to_string().contains("private"));
    request.messages[0].content = vec![ContentBlock::image("file:///outside")];
    assert!(protocol::Prompt::new(&target, &request).is_err());
}

#[test]
fn only_a_complete_current_frame_may_request_an_allowed_tool() {
    let (mut target, request) = fixture();
    let call = json!({"futureTool":"marker","name":"read","arguments":{"path":"file.txt"}});
    let events =
        protocol::decode(&target, &request, "marker", &response(&call.to_string())).unwrap();
    assert!(
        matches!(&events[..],[Event::ToolInputStart{id,..},Event::ToolInputEnd{id:end,name,arguments,..},Event::Finish{reason:FinishReason::ToolCalls,..}] if id==end && name=="read" && arguments["path"]=="file.txt")
    );
    for text in [
        format!("example: {call}"),
        call.to_string().replace("read", "shell"),
        call.to_string().replace("marker", "old"),
        format!("{call}{call}"),
    ] {
        let events = protocol::decode(&target, &request, "marker", &response(&text)).unwrap();
        assert!(!events
            .iter()
            .any(|e| matches!(e, Event::ToolInputStart { .. } | Event::ToolInputEnd { .. })));
    }
    assert!(matches!(
        protocol::decode(&target, &request, "marker", &response("<｜DSML｜ calls>"))
            .unwrap()
            .last(),
        Some(Event::Error { .. })
    ));
    target.generation.required_tool = Some("read".into());
    assert!(matches!(
        protocol::decode(&target, &request, "marker", &response("no"))
            .unwrap()
            .last(),
        Some(Event::Error { .. })
    ));
    target.generation.required_tool = Some("absent".into());
    assert!(protocol::Prompt::new(&target, &request).is_err());
}

#[test]
fn free_usage_reconciles_disjoint_buckets_without_inventing_credits() {
    let (target, request) = fixture();
    let events = protocol::decode(&target, &request, "m", &response("hello")).unwrap();
    let Some(Event::Finish {
        usage: Some(u),
        reason: FinishReason::Stop,
    }) = events.last()
    else {
        panic!()
    };
    assert_eq!(
        (u.prompt_tokens, u.completion_tokens, u.total_tokens),
        (485, 18, 503)
    );
    assert_eq!(
        (
            u.cache_read_tokens,
            u.cache_write_tokens,
            u.reasoning_tokens
        ),
        (Some(256), Some(6), Some(13))
    );
    let m = model(&row()).unwrap();
    let p = Pricing::new("", Some(&m));
    let record = p.record(u, p.parts(u));
    assert_eq!(record["providerCostUsd"], 0.0);
    assert_eq!(record["estimatedCostCny"], 0.0);
    assert!(record.get("creditCost").is_none());
    let mut invalid = response("hello");
    invalid["tokens"]["input"] = json!(i64::MAX);
    assert!(protocol::decode(&target, &request, "m", &invalid).is_err());
    invalid["tokens"]["input"] = json!(-5);
    assert!(protocol::decode(&target, &request, "m", &invalid).is_err());
}

#[test]
fn catalogue_tiers_count_the_cached_subset_and_respect_overrides() {
    let mut r = row();
    r["id"] = json!("tiered");
    r["cost"] = json!([{"input":1,"output":2,"cache":{"read":0.1,"write":1}},{"tier":{"type":"context","size":100000},"input":3,"output":4,"cache":{"read":1,"write":3}}]);
    let mut m = model(&r).unwrap();
    m.cost.output = 0.;
    m.custom_rates[1] = true;
    let p = Pricing::new("", Some(&m));
    let mut usage = Usage {
        prompt_tokens: 100000,
        completion_tokens: 500,
        cache_read_tokens: Some(90000),
        ..Default::default()
    };
    let short = p.parts(&usage);
    usage.prompt_tokens += 1;
    let long = p.parts(&usage);
    assert!((short[0] - 0.07).abs() < 1e-9);
    assert!((long[0] - 0.210021).abs() < 1e-9);
    assert_eq!(long[1], 0.);
    assert!((long[2] - 0.63).abs() < 1e-9);
}

#[test]
fn native_tool_wrappers_are_not_parsed_as_nested_actions() {
    let (mut target, mut request) = fixture();
    target.model_id = "opencode/demo-free".into();
    let nested = json!({"futureTool":"other","name":"read","arguments":{}}).to_string();
    let wrapped = json!({"answer":nested}).to_string();
    let events = protocol::decode(&target, &request, "current", &response(&wrapped)).unwrap();
    assert!(matches!(&events[1],Event::TextDelta{text,..} if text==&nested));
    request.tools.clear();
    let events = protocol::decode(&target, &request, "current", &response(&wrapped)).unwrap();
    assert!(matches!(&events[1],Event::TextDelta{text,..} if text==&wrapped));
}

#[test]
fn both_routes_preserve_only_the_host_instructions_and_transcript() {
    let (mut target, mut request) = fixture();
    request.tools.clear();
    target.generation.max_output_tokens = None;
    request.messages.push(AgentMessage {
        role: "user".into(),
        content: vec![ContentBlock::text("actual question")],
        ..Default::default()
    });
    for id in ["opencode/demo-free", "opencode-go/demo"] {
        target.model_id = id.into();
        for prompt in ["", "Host rules"] {
            request.system_prompt = prompt.into();
            let p = protocol::Prompt::new(&target, &request).unwrap();
            assert_eq!(
                p.value,
                json!({"system":prompt,"files":[],"messages":[{"role":"user","content":[{"type":"text","text":"actual question"}]}]})
            );
        }
    }
}
