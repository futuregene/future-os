use super::*;
use crate::agent::Pricing;
use crate::llm::schema::FinishReason;
use crate::types::{AgentMessage, ContentBlock, FunctionDef, ToolDef, Usage};
use serde_json::json;

#[test]
fn spare_is_exclusive_runtime_local_and_revoked_on_reset() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    };
    let owner = runtime();
    let other = runtime();
    let _guard = owner.enter();
    let mut pool = Pool {
        epoch: 7,
        idle: VecDeque::new(),
        spare: None,
    };
    let mut first = pool.reserve(7).unwrap();
    assert!(pool.reserve(7).is_none());
    assert!(pool.claim(6).is_none());
    {
        let _other = other.enter();
        assert!(pool.claim(7).is_none());
    }
    let claim = pool.claim(7).unwrap();
    assert!(pool.claim(7).is_none());
    let (tx, _rx) = oneshot::channel();
    assert!(claim.send(tx).is_ok());
    assert!(first.try_recv().is_ok());
    drop(pool.reserve(7).unwrap()); // a failed warmup must not block the next
    let mut waiting = pool.reserve(7).unwrap();
    pool.reset();
    assert!(matches!(
        waiting.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(pool.reserve(7).is_none());
    assert!(pool.reserve(8).is_some());
}

#[tokio::test]
async fn only_the_same_run_can_claim_a_live_transport() {
    let mut pool = Pool {
        epoch: 7,
        idle: VecDeque::new(),
        spare: None,
    };
    let first = Run::new("chat");
    let next = Run::new("chat");
    let other = Run::new("other");
    let mut waiting = pool.reserve_worker(&first, 7, true).unwrap();
    assert!(pool.clean_slot().is_none());
    assert!(pool.checkout(&next).is_none());
    assert!(pool.checkout(&other).is_none());
    let sender = pool.checkout(&first).unwrap();
    assert!(pool.checkout(&first).is_none());
    let (tx, _rx) = oneshot::channel();
    assert!(sender.send(tx).is_ok());
    assert!(waiting.try_recv().is_ok());

    // Ending the run signals cleanup even with no next model call. A
    // cleaned process can stay parked across runs of the same conversation.
    let mut waiting = pool.reserve_worker(&first, 7, true).unwrap();
    let mut idle = pool.reserve_worker(&other, 7, false).unwrap();
    assert_eq!(pool.clean_slot(), Some(1));
    assert!(
        pool.reserve(7).is_none(),
        "a clean child makes prewarming redundant"
    );
    pool.retire(first.id);
    assert!(matches!(
        waiting.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    pool.retire(other.id);
    assert!(pool.checkout(&next).is_none());
    assert!(pool.checkout(&Run::new("other")).is_some());
    assert!(matches!(
        idle.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));

    let mut waiting = pool.reserve_worker(&first, 7, true).unwrap();
    pool.reset();
    assert!(matches!(
        waiting.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(pool.reserve_worker(&first, 7, true).is_none());
    assert!(pool.reserve_worker(&Run::new(""), 8, true).is_none());
}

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
    json!({"finish":"stop","calls":[],"text":text,"tokens":{"input":223,"output":5,"reasoning":13,"cache":{"read":256,"write":6}},"cost":0.0})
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
    assert!(model(&r).is_none(), "public opencode/ models are rejected");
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
fn status_keeps_raw_capabilities_distinct_from_output_reserve() {
    let mut r = row();
    r["limit"] = json!({"context":400000,"input":272000,"output":128000});
    let mut m = model(&r).unwrap();
    let mut registry = crate::models::Registry::from_models_and_auth(vec![], "{}");
    let mut status = Status::checked("ready", None);
    status.install(
        crate::models::CliAdapter::OpenCode,
        &mut registry,
        vec![m.clone()],
    );
    let meta = &status.payload(&registry)["models"][0];
    assert_eq!(meta["inputLimit"], 272000);
    assert_eq!(meta["outputLimit"], 128000);
    assert_eq!(meta["outputReserve"], 65536);
    m.max_tokens = 1024;
    let t = ResolvedModelTarget::from_model(
        &m,
        String::new(),
        None,
        Some(crate::models::effective_max_tokens(&m)),
    )
    .unwrap();
    assert_eq!(t.capabilities.max_output_tokens, 128000);
    assert_eq!(t.generation.max_output_tokens, Some(1024));
    m.declared_output_limit = Some(512);
    assert_eq!(crate::models::effective_max_tokens(&m), 512);
}

#[test]
fn transient_prompt_projects_ordered_images_not_reasoning_or_private_metadata() {
    let (mut target, mut request) = fixture();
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
    assert!(text.contains("Host policy"));
    assert_eq!(p.value["options"], json!({"maxTokens": 64}));
    assert!(!text.contains("Reply budget"));
    target.generation.max_output_tokens = Some(crate::models::MAX_OUTPUT_TOKENS);
    assert_eq!(
        protocol::Prompt::new(&target, &request).unwrap().value["options"]["maxTokens"],
        json!(crate::models::MAX_OUTPUT_TOKENS)
    );
    target.generation.max_output_tokens = None;
    assert!(protocol::Prompt::new(&target, &request)
        .unwrap()
        .value
        .get("options")
        .is_none());
    assert_eq!(p.tools["fos_read"]["description"], "read file");
    assert!(!p.value.to_string().contains("futureTool"));
    assert_eq!(p.value["files"][0]["name"], "image-1.png");
    assert_eq!(
        p.value["messages"][1]["content"][0],
        json!({"type":"image","index":1})
    );
    assert_eq!(p.value["files"][1]["uri"], "data:image/png;base64,Yg==");
    assert!(!text.contains("private") && !text.contains("base64"));
    assert!(!p.value.to_string().contains("private"));
    request.messages[0].content = vec![ContentBlock::image("file:///outside")];
    assert!(protocol::Prompt::new(&target, &request).is_err());
}

#[test]
fn only_confirmed_native_tool_batches_are_actionable() {
    let (mut target, request) = fixture();
    let mut data = response("");
    data["finish"] = json!("tool-calls");
    let call = json!({"type":"tool","name":"fos_read","id":"call1","executed":false,"state":{"status":"completed","input":{"path":"a"},"content":[{"type":"text","text":"pending-futureos"}]}});
    data["calls"] = json!([call]);
    let events = protocol::finish(&target, &request, &data).unwrap();
    assert!(is_tool_batch(&events));
    assert!(!is_tool_batch(&events[..2]));
    assert!(
        matches!(events.as_slice(),[Event::ToolInputStart{id,..},Event::ToolInputEnd{id:end,name,arguments,..},Event::Finish{reason:FinishReason::ToolCalls,..}] if id==end && name=="read" && arguments["path"]=="a")
    );
    for (key, value) in [
        ("id", json!("call1")),
        ("executed", json!(true)),
        ("state", json!({})),
        ("name", json!("shell")),
    ] {
        let mut bad = call.clone();
        bad["id"] = json!("call2");
        bad[key] = value;
        data["calls"] = json!([call, bad]);
        let rejected = protocol::finish(&target, &request, &data).unwrap();
        assert!(!is_tool_batch(&rejected));
        assert!(matches!(
            rejected.as_slice(),
            [Event::Usage(_), Event::Error { .. }]
        ));
    }
    target.generation.required_tool = Some("read".into());
    assert!(matches!(
        protocol::finish(&target, &request, &response("none"))
            .unwrap()
            .last(),
        Some(Event::Error { .. })
    ));
    target.generation.required_tool = Some("absent".into());
    assert!(protocol::Prompt::new(&target, &request).is_err());
}

#[test]
fn history_uses_native_calls_and_tool_results_without_prompt_wrapping() {
    let (target, mut request) = fixture();
    request.messages = vec![
        AgentMessage {
            role: "assistant".into(),
            content: vec![ContentBlock::tool_call(
                "cid",
                "read",
                json!({"path":"a"}),
                Default::default(),
            )],
            ..Default::default()
        },
        AgentMessage {
            role: "tool".into(),
            content: vec![ContentBlock::tool_result("cid", "actual data", false)],
            ..Default::default()
        },
    ];
    let p = protocol::Prompt::new(&target, &request).unwrap();
    let m = &p.value["messages"];
    assert_eq!(m[0]["content"][0]["type"], "tool-call");
    assert_eq!(m[1]["role"], "tool");
    assert_eq!(m[1]["content"][0]["name"], "fos_read");
    assert_eq!(m[1]["content"][0]["result"]["value"], "actual data");
    request.messages.remove(0);
    assert!(protocol::Prompt::new(&target, &request).is_err());
}

#[test]
fn free_usage_reconciles_disjoint_buckets_without_inventing_credits() {
    let (target, request) = fixture();
    let events = protocol::finish(&target, &request, &response("hello")).unwrap();
    assert!(!is_tool_batch(&events));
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
    let mut split = crate::models::CostSplit::default();
    p.record_session(&mut split, u, p.parts(u));
    assert_eq!(split.reported().open_code_cost_usd, Some(0.));
    assert_eq!(split.reported().open_code_partial, Some(false));
    let other = Pricing::new("codex-cli/test", None);
    other.record_session(&mut split, &Usage::default(), [0.; 4]);
    assert_eq!(split.reported().open_code_partial, Some(false));
    p.record_session(&mut split, &Usage::default(), [0.; 4]);
    assert_eq!(split.reported().open_code_partial, Some(true));
    assert_eq!(record["estimatedCostCny"], 0.0);
    assert!(record.get("creditCost").is_none());
    let mut invalid = response("hello");
    invalid["tokens"]["input"] = json!(i64::MAX);
    assert!(protocol::finish(&target, &request, &invalid).is_err());
    invalid["tokens"]["input"] = json!(-5);
    assert!(protocol::finish(&target, &request, &invalid).is_err());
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
fn text_is_never_dispatched_as_a_tool() {
    let (target, request) = fixture();
    let raw = r#"{"futureTool":"old","name":"read","arguments":{}}"#;
    let data = response(raw);
    assert!(matches!(
        protocol::finish(&target, &request, &data)
            .unwrap()
            .as_slice(),
        [Event::Finish {
            reason: FinishReason::Stop,
            ..
        }]
    ));
    assert!(events::Stream::default().finish(&data, true).is_err());
    assert!(
        matches!(events::Stream::default().finish(&data,false).unwrap().as_slice(),[Event::TextStart{..},Event::TextDelta{text,..},Event::TextEnd{..}] if text==raw)
    );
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
    for id in ["opencode-go/demo"] {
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

#[test]
fn sse_publishes_only_the_expected_session_and_reconciles_a_missing_suffix() {
    let mut stream = events::Stream::default();
    let model = json!({"providerID":"opencode-go","id":"demo","variant":"low"});
    let start = json!({"type":"session.step.started","data":{"model":model,"sessionID":"s","assistantMessageID":"msg"}});
    let delta = |kind: &str, id: &str, text: &str| json!({"type":kind,"id":id,"data":{"assistantMessageID":"msg","sessionID":"s","delta":text}});
    let reasoning = delta("session.reasoning.delta", "1", "preview");
    let piece = delta("session.text.delta", "2", "你好");
    assert!(stream.push(&piece, "s", &model, false).unwrap().is_empty());
    assert!(stream.push(&start, "s", &model, false).unwrap().is_empty());
    assert!(stream
        .push(&piece, "other", &model, false)
        .unwrap()
        .is_empty());
    assert!(
        matches!(stream.push(&reasoning,"s",&model,false).unwrap().as_slice(),[Event::ReasoningStart{..},Event::ReasoningDelta{text,..}] if text=="preview")
    );
    assert!(
        matches!(stream.push(&piece,"s",&model,false).unwrap().as_slice(),[Event::TextStart{..},Event::TextDelta{text,..}] if text=="你好")
    );
    assert!(stream.push(&piece, "s", &model, false).unwrap().is_empty());
    assert!(stream
        .push(
            &delta("session.tool.input.delta", "3", "private arguments"),
            "s",
            &model,
            false
        )
        .unwrap()
        .is_empty());
    let full = json!({"id":"msg","text":"你好！","reasoning":"preview"});
    assert!(
        matches!(stream.finish(&full,false).unwrap().as_slice(), [Event::ReasoningEnd{..},Event::TextDelta{text,..},Event::TextEnd{..}] if text=="！")
    );
    assert!(stream.finish(&json!({"id":"wrong"}), false).is_err());
    assert!(stream
        .finish(
            &json!({"id":"msg","reasoning":"preview","text":"mismatch"}),
            false
        )
        .is_err());
    assert!(stream
        .push(&start, "s", &json!({"id":"other"}), false)
        .is_err());
}

#[test]
fn suspected_tool_text_is_not_exposed_as_partial_output() {
    for text in [
        "<｜DSML｜ calls>",
        "```json\n{\"futureTool\":\"id\"}",
        "{\"name\":\"fos_read\",\"arguments\":{}}",
    ] {
        let mut stream = events::Stream::default();
        let model = json!({"providerID":"opencode","id":"demo"});
        stream.push(&json!({"type":"session.step.started","data":{"sessionID":"s","assistantMessageID":"msg","model":model}}),"s",&model,true).unwrap();
        for (i, c) in text.chars().enumerate() {
            let piece = json!({"type":"session.text.delta","id":i.to_string(),"data":{"sessionID":"s","assistantMessageID":"msg","delta":c.to_string()}});
            assert!(stream.push(&piece, "s", &model, true).unwrap().is_empty());
        }
        assert!(stream
            .finish(&json!({"id":"msg","text":text}), true)
            .is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cold_discovery_rechecks_an_initially_public_only_list() {
    use std::os::unix::fs::PermissionsExt;
    // Every child changes directory to HOME. Keep it alive across both snapshots.
    if crate::test_support::reexec_env_test() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("opencode");
    std::fs::write(&cli,r##"#!/bin/sh
if [ "$1" = --fixture-ready ]; then exit 0; fi
if [ "$1" = models ]; then
  echo opencode/public
  if [ -e "$0.warm" ]; then echo opencode-go/sub; fi
  : > "$0.warm"
else
  echo '{"data":[{"providerID":"opencode","id":"public","type":"chat","enabled":true,"limit":{"context":65536}},{"providerID":"opencode-go","id":"sub","type":"chat","enabled":true,"limit":{"context":65536}},{"providerID":"opencode-go","id":"not-listed","type":"chat","enabled":true,"limit":{"context":65536}}]}'
fi
"##).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The cold state is the catalogue, not the OS loading a newly written
    // executable. Verify readiness without consuming the public-only snapshot.
    assert!(std::process::Command::new(&cli)
        .arg("--fixture-ready")
        .status()
        .unwrap()
        .success());
    assert!(!cli.with_extension("warm").exists());
    let rows = catalog(&cli).await.unwrap();
    assert_eq!(
        rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["opencode-go/sub"]
    );
}

#[test]
fn public_free_models_are_never_imported() {
    let row = row();
    let mut public = row.clone();
    public["providerID"] = json!("opencode");
    public["id"] = json!("deepseek-v4.1-flash-free");
    assert!(model(&public).is_none());
    assert_eq!(model(&row).unwrap().id, "opencode-go/demo-free");
}

#[test]
fn tool_maps_have_a_stable_wire_prefix_without_reordering_arrays() {
    let (target, mut request) = fixture();
    let mut second = request.tools[0].clone();
    second.function.name = "edit".to_string();
    request.tools.push(second);
    request.tools[0].function.parameters =
        json!({"type":"object","properties":{"z":{},"a":{}},"required":["z","a"]});
    let first = protocol::Prompt::new(&target, &request).unwrap();
    request.tools[0].function.parameters =
        json!({"required":["z","a"],"properties":{"a":{},"z":{}},"type":"object"});
    request.tools.reverse();
    let second = protocol::Prompt::new(&target, &request).unwrap();
    assert_eq!(
        serde_json::to_vec(&first.tools).unwrap(),
        serde_json::to_vec(&second.tools).unwrap()
    );
    assert_eq!(
        second.tools["fos_read"]["input"]["required"],
        json!(["z", "a"])
    );
}

#[test]
fn discovery_distinguishes_login_from_visibility_of_a_public_catalog() {
    let fixture = |connections: Value| json!({"data":[{"id":"unrelated","connections":[{"type":"credential"}]},{"id":"opencode","connections":connections},{"id":"opencode-go","connections":[]}]});
    assert_eq!(connected(&fixture(json!([]))), Some(false));
    assert_eq!(
        connected(&fixture(
            json!([{"type":"credential","status":{"status":"needs_auth"}}])
        )),
        Some(false)
    );
    assert_eq!(
        connected(&fixture(json!([{"type":"credential"}]))),
        Some(true)
    );
    assert_eq!(connected(&fixture(json!([{"type":"env"}]))), Some(true));
    assert_eq!(connected(&json!({})), None);
    assert_eq!(connected(&fixture(json!([{"type":"future-method"}]))), None);
    let go = Model {
        id: "opencode-go/demo".into(),
        ..Default::default()
    };
    let (state, rows) = checked_catalog(None, vec![go.clone()], Some(false));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "opencode-go/demo");
    assert_eq!(state.state, "ready");
    assert_eq!(
        checked_catalog(None, vec![], Some(false)).0.state,
        "login_required"
    );
    let (status, stale) = checked_catalog(None, vec![go.clone()], None);
    assert_eq!(status.state, "failed");
    assert!(stale.is_empty());
    assert_eq!(
        checked_catalog(None, vec![go.clone()], Some(true)).0.state,
        "ready"
    );
    assert_eq!(
        checked_catalog(None, vec![], Some(true)).0.state,
        "no_models"
    );
    assert_eq!(checked_catalog(None, vec![], None).0.state, "failed");
}
