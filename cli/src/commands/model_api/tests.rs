use super::*;
use axum::body::to_bytes;
use future_agent::{
    llm::schema::{FinishReason, ModelStreamEvent as E},
    types::{ContentBlock, Usage},
};
use futures_util::stream;

fn model(provider: &str, id: &str) -> Model {
    Model {
        provider: provider.into(),
        id: id.into(),
        base_url: format!("stdio://{}", provider.trim_end_matches("-cli")),
        context_window: 128000,
        max_tokens: 8192,
        input: vec!["text".into(), "image".into()],
        thinking_levels: vec!["low".into(), "high".into()],
        ..Default::default()
    }
}

fn chat(body: Value) -> request::Chat {
    serde_json::from_value(body).unwrap()
}
fn prompt() -> Value {
    json!({"model":"codex-cli/x","messages":[{"role":"user","content":"hi"}]})
}
fn keyless() -> Options {
    Options::parse(&[]).unwrap()
}

#[test]
fn strict_flags_and_exact_allowlist() {
    assert_eq!(keyless().address, "127.0.0.1:8787".parse().unwrap());
    for flags in [
        "--host 0.0.0.0",
        "--host ::",
        "--host example.org",
        "--port 65536",
        "--typo",
        "unexpected",
        "--key-file",
    ] {
        assert!(
            Options::parse(
                &flags
                    .split_whitespace()
                    .map(String::from)
                    .collect::<Vec<_>>()
            )
            .is_err(),
            "{flags}"
        );
    }
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let args = vec![
        "--host=0.0.0.0".into(),
        "--key-file".into(),
        tmp.path().display().to_string(),
        "--model=agy-cli/x".into(),
        "--model=opencode-cli/opencode-go/a".into(),
    ];
    for key in [
        "",
        "tiny",
        "not a single token even if long",
        "first-line-000000\nsecond-line-0000",
    ] {
        std::fs::write(tmp.path(), key).unwrap();
        assert!(Options::parse(&args).is_err());
    }
    std::fs::write(tmp.path(), "test-token-123456\r\n").unwrap();
    let opts = Options::parse(&args).unwrap();
    assert!(opts.key.is_some());
    assert!(Api::new(vec![model("agy-cli", "x")], &opts).is_err());
    let api = Api::new(
        vec![
            model("codex-cli", "x"),
            model("agy-cli", "x"),
            model("opencode-cli", "opencode-go/a"),
        ],
        &opts,
    )
    .unwrap();
    assert_eq!(api.models.keys().cloned().collect::<Vec<_>>(), opts.models);
    assert!(Api::new(vec![], &keyless()).is_err());
}

#[test]
fn chat_history_is_canonical_and_caller_cannot_supply_attachment_metadata() {
    let body = json!({"model":"codex-cli/x","messages":[
        {"role":"system","content":"one"},{"role":"developer","content":[{"type":"text","text":"two"}]},
        {"role":"user","metadata":{"attachments":[{"path":"/private"}]},"content":[{"type":"text","text":"question"},{"type":"image_url","image_url":{"url":"data:image/png;base64,YWJj"}}]},
        {"role":"assistant","content":null,"tool_calls":[{"type":"function","id":"a","function":{"name":"find","arguments":"{\"q\":1}"}}]},
        {"role":"tool","tool_call_id":"a","content":"ok"}],
        "tools":[{"type":"function","function":{"name":"find"}}],"tool_choice":{"type":"function","function":{"name":"find"}},
        "max_completion_tokens":77,"reasoning_effort":"high"});
    for (provider, id) in [
        ("codex-cli", "x"),
        ("opencode-cli", "opencode-go/x"),
        ("agy-cli", "x"),
    ] {
        let (target, r) = chat(body.clone()).prepare(&model(provider, id)).unwrap();
        assert_eq!(target.model_id, id);
        assert_eq!(target.generation.required_tool.as_deref(), Some("find"));
        assert_eq!(target.generation.thinking_level, "high");
        assert_eq!(target.generation.max_output_tokens, Some(77));
        assert_eq!(r.system_prompt, "one\n\ntwo");
        assert!(r.messages[0].metadata.is_none());
        assert!(matches!(
            r.messages[0].content[1],
            ContentBlock::Image { .. }
        ));
        assert_eq!(r.messages[1].tool_calls()[0].args, json!({"q":1}));
        assert_eq!(r.messages[2].tool_call_id(), "a");
        assert_eq!(r.messages[2].text(), "ok");
    }
    let mut body = body;
    body["tool_choice"] = json!("none");
    assert!(chat(body)
        .prepare(&model("agy-cli", "x"))
        .unwrap()
        .1
        .tools
        .is_empty());
}

#[test]
fn reject_unsupported_or_lossy_inputs() {
    for patch in [
        json!({"messages":[]}),
        json!({"messages":[{"role":"bad","content":"oops"}]}),
        json!({"messages":[{"role":"tool","tool_call_id":"x","content":"unpaired"}]}),
        json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"file:///tmp/host"}}]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"http://example.org/a.png"}}]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"audio"}]}]}),
        json!({"n":2}),
        json!({"max_tokens":0}),
        json!({"max_tokens":42,"max_completion_tokens":12}),
        json!({"reasoning_effort":"bogus"}),
        json!({"tool_choice":"required"}),
        json!({"response_format":{"type":"json_schema"}}),
        json!({"tools":[{"type":"shell"}]}),
        json!({"tools":[{"type":"function","function":{"name":"a"}},{"type":"function","function":{"name":"a"}}]}),
    ] {
        let mut body = prompt();
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(
            chat(body).prepare(&model("codex-cli", "x")).unwrap_err().0,
            StatusCode::BAD_REQUEST,
            "{patch}"
        );
    }
}

fn events() -> Vec<E> {
    let usage = Usage {
        prompt_tokens: 8,
        completion_tokens: 3,
        total_tokens: 11,
        cache_read_tokens: Some(2),
        reasoning_tokens: Some(1),
        provider_metadata: Some(serde_json::from_value(json!({"private":"not public"})).unwrap()),
        ..Default::default()
    };
    vec![
        E::ReasoningDelta {
            id: "r".into(),
            text: "summary".into(),
        },
        E::TextDelta {
            id: "a".into(),
            text: "你好".into(),
        },
        E::ToolInputDelta {
            index: 0,
            id: "call".into(),
            delta: "{".into(),
            snapshot: false,
        },
        E::ToolInputEnd {
            index: 0,
            id: "call".into(),
            name: "test".into(),
            arguments: json!({"a":2}),
            provider_metadata: Default::default(),
        },
        E::Usage(Usage::default()),
        E::Finish {
            reason: FinishReason::ToolCalls,
            usage: Some(usage),
        },
    ]
}
fn reply(stream: bool, usage: bool) -> response::Reply {
    let mut body = prompt();
    body["stream"] = json!(stream);
    body["stream_options"] = json!({"include_usage":usage});
    response::Reply::new(&chat(body))
}
fn slot() -> tokio::sync::OwnedSemaphorePermit {
    Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap()
}
async fn text(r: Response) -> String {
    String::from_utf8(to_bytes(r.into_body(), 100_000).await.unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn sse_and_json_agree_on_final_arguments_usage_and_ids() {
    let body = text(
        reply(false, false)
            .respond(stream::iter(events()), slot())
            .await
            .unwrap(),
    )
    .await;
    assert!(!body.contains("private"));
    let v: Value = serde_json::from_str(&body).unwrap();
    let message = &v["choices"][0]["message"];
    assert_eq!(message["content"], "你好");
    assert_eq!(message["reasoning_content"], "summary");
    assert_eq!(
        message["tool_calls"][0]["function"]["arguments"],
        r#"{"a":2}"#
    );
    assert_eq!(v["usage"]["prompt_tokens_details"]["cached_tokens"], 2);
    assert_eq!(
        v["usage"]["completion_tokens_details"]["reasoning_tokens"],
        1
    );
    for usage in [true, false] {
        let body = text(
            reply(true, usage)
                .respond(stream::iter(events()), slot())
                .await
                .unwrap(),
        )
        .await;
        assert!(body.ends_with("data: [DONE]\n\n"));
        let frames: Vec<Value> = body
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .take_while(|s| *s != "[DONE]")
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        assert_eq!(frames.len(), 5 + usize::from(usage), "{body}");
        assert!(frames.iter().all(|f| f["id"] == frames[0]["id"]
            && f["model"] == v["model"]
            && f["object"] == "chat.completion.chunk"));
        assert_eq!(frames[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(
            frames[3]["choices"][0]["delta"]["tool_calls"][0]["function"],
            message["tool_calls"][0]["function"]
        );
        assert_eq!(frames[4]["choices"][0]["finish_reason"], "tool_calls");
        if usage {
            assert_eq!(frames[5]["choices"], json!([]));
            assert_eq!(frames[5]["usage"], v["usage"]);
        } else {
            assert!(!body.contains("usage"));
        }
    }
}

#[test]
fn upstream_status_is_actionable_without_leaking_provider_messages() {
    for (message, expected) in [
        ("private provider.rate-limit", 429),
        ("private model unavailable", 503),
        ("private [RESPONSE_TIMEOUT]", 504),
        ("private unknown failure", 502),
    ] {
        let error = ApiError::upstream(message);
        assert_eq!(error.0, expected);
        assert!(!error.json().to_string().contains("private"));
    }
}

#[tokio::test]
async fn failures_do_not_echo_diagnostics_or_invent_a_stop() {
    for stream in [true, false] {
        for events in [
            vec![],
            vec![E::Error {
                message: "private".into(),
            }],
            vec![E::Finish {
                reason: FinishReason::Incomplete,
                usage: None,
            }],
        ] {
            let err = reply(stream, false)
                .respond(stream::iter(events), slot())
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_GATEWAY);
            assert!(!err.json().to_string().contains("private"));
        }
    }
    let events = vec![
        E::TextDelta {
            id: "1".into(),
            text: "partial".into(),
        },
        E::Error {
            message: "private".into(),
        },
    ];
    let body = text(
        reply(true, false)
            .respond(stream::iter(events), slot())
            .await
            .unwrap(),
    )
    .await;
    assert!(
        body.contains("partial")
            && body.contains("upstream_error")
            && !body.contains("private")
            && !body.contains("stop")
    );
}

#[tokio::test]
async fn sse_does_not_buffer_or_keep_inference_alive_after_disconnect() {
    let slots = Arc::new(Semaphore::new(1));
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.send(E::TextDelta {
        id: "1".into(),
        text: "early".into(),
    })
    .await
    .unwrap();
    let reply = reply(true, false).respond(
        tokio_stream::wrappers::ReceiverStream::new(rx),
        slots.clone().try_acquire_owned().unwrap(),
    );
    let response = tokio::time::timeout(std::time::Duration::from_secs(2), reply)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slots.available_permits(), 0);
    drop(response);
    assert!(tx.is_closed());
    assert_eq!(slots.available_permits(), 1);
}

#[tokio::test]
async fn keyless_loopback_rejects_browser_requests_bad_hosts_and_unknown_models() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let api = Api::new(vec![model("codex-cli", "x")], &keyless()).unwrap();
    let slots = api.slots.clone();
    let handle = tokio::spawn(async move { axum::serve(listener, api.router()).await.unwrap() });
    let client = crate::dns::client_builder().no_proxy().build().unwrap();
    let list = format!("{url}/models");
    assert_eq!(client.get(&list).send().await.unwrap().status(), 200);
    for (k, v) in [("Origin", "null"), ("Host", "foreign.example")] {
        assert_eq!(
            client
                .get(&list)
                .header(k, v)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let post = || client.post(format!("{url}/chat/completions"));
    assert_eq!(post().body("not JSON").send().await.unwrap().status(), 400);
    let mut body = prompt();
    body["model"] = json!("x");
    assert_eq!(post().json(&body).send().await.unwrap().status(), 404);
    let oversized = post()
        .header("Content-Type", "application/json")
        .body(vec![b' '; MAX_REQUEST + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(oversized.status(), 413);
    let _busy = slots.try_acquire_many_owned(MAX_ACTIVE as u32).unwrap();
    assert_eq!(post().json(&prompt()).send().await.unwrap().status(), 429);
    handle.abort();
}
