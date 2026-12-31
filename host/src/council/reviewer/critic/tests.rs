use super::*;
use crate::{
    auth_store, council, remote::test_support::MockPlatform, test_support::agent::TestHome,
};
use std::cell::Cell;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const MODEL: &str = "future/gpt-6.3-astra";
const PATH: &str = "/api/v1/chat/completions";

fn card() -> Value {
    json!({"id":"private-question", "mode":"single", "title":"报告要写多详细？", "context":"只调整详略程度。",
           "options":[{"id":"short","label":"简短"},{"id":"detailed","label":"详细"}]})
}

fn answer() -> Value {
    json!({"choice":1,"confidence":0.99,"category":"presentation","reason":"详细版本保留了更多背景。"})
}

fn completion(content: &str) -> Value {
    json!({"usage":{"total_tokens":45},"choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":content,"refusal":null,"tool_calls":null}}]})
}

fn read(response: Value) -> Result<Option<Verdict>> {
    decode(
        response.to_string().as_bytes(),
        &["short", "detailed"],
        Policy::Ordinary { display: true },
    )
}

#[test]
fn only_direct_future_chat_models_and_secure_origins() {
    for model in [MODEL, "future/kimi-k3.1-pro", "future/other_model"] {
        assert!(allowed_model(model));
    }
    for model in [
        "",
        "gpt-6.3-astra",
        "codex-cli/gpt-6.3-astra",
        "future/",
        "future/../id",
        "future/cli/a",
        "future/other model",
        "future/.hidden",
        "future/a..b",
        "future/x\n",
        "future/decider",
        "future/Decider-v2",
        "future/systemone",
        "future/codex-cli",
        &format!("future/{}", "x".repeat(97)),
    ] {
        assert!(!allowed_model(model), "{model}");
    }
    for origin in [
        "https://example.invalid",
        "https://example.invalid:8123",
        "http://127.0.0.1:1000",
        "http://[::1]:1000",
    ] {
        assert_eq!(
            endpoint(origin).unwrap().as_str(),
            format!("{origin}{PATH}")
        );
    }
    for origin in [
        "",
        "file:///",
        "ftp://127.0.0.1",
        "http://localhost",
        "http://127.0.0.1.example.invalid",
        "http://192.0.2.1",
        "http://[::2]",
        "https://u@host",
        "https://:pwd@host",
        "https://host/api",
        "https://host?x",
        "https://host/#x",
    ] {
        assert_eq!(endpoint(origin).unwrap_err(), ERROR, "{origin}");
    }
}

#[test]
fn sends_only_the_card_projection_and_recognized_human_counts() {
    let q = card();
    let prefs = json!({"Short":1,"Detailed":5});
    let Review { ids, body, .. } = prompt(MODEL, &q, &prefs, None).unwrap();
    assert_eq!(ids, ["short", "detailed"]);
    assert_eq!(body["model"], "gpt-6.3-astra");
    assert_eq!(body["max_completion_tokens"], 1024);
    assert_eq!(body["stream"], false);
    for (model, field) in [
        ("future/o3", "max_completion_tokens"),
        ("future/GPT-5-mini", "max_completion_tokens"),
        ("future/o3x", "max_tokens"),
    ] {
        let request = prompt(model, &q, &prefs, None).unwrap().body;
        assert_eq!(request[field], 1024, "{model}");
    }
    assert_eq!(body.as_object().unwrap().len(), 4);
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        body["messages"][0],
        json!({"role":"system","content":SYSTEM})
    );
    assert_eq!(body["messages"][1]["role"], "user");
    let user: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        user,
        json!({"title":"报告要写多详细？","context":"只调整详略程度。",
        "options":[{"label":"简短"},{"label":"详细"}],"preferences":prefs})
    );
    for bad in [
        json!({"Short":"private"}),
        json!({"Short":-1}),
        json!({"Bullets":1}),
        json!({"/private/state":2}),
        json!(["private"]),
    ] {
        assert!(prompt(MODEL, &q, &bad, None).is_none());
    }
    let mut other = q;
    other["context"] = json!("First line\nSecond line");
    other["background"] = json!("private background");
    other["brief"] = json!({"data":"private raw estimate"});
    other["cwd"] = json!("/private/path");
    other["options"][0]["id"] = json!("private-id");
    other["options"][1]["note"] = json!("More detail");
    other["options"][1]["raw"] = json!("private metadata");
    assert!(prompt(MODEL, &other, &prefs, None).is_none());
    let Review {
        ids, body: wire, ..
    } = prompt("future/kimi-k3.1-pro", &other, &json!({}), None).unwrap();
    assert_eq!(wire["max_tokens"], 1024);
    assert!(!wire.to_string().contains("private"));
    assert_eq!(ids[0], "private-id");
    let user: Value =
        serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        user["options"][1],
        json!({"label":"详细","note":"More detail"})
    );
    assert_eq!(user["context"], other["context"]);
    other["context"] = json!("");
    assert!(prompt(MODEL, &other, &json!({}), None).is_some());
}

#[test]
fn unsafe_or_ambiguous_input_defers_whole_not_redacted_or_truncated() {
    for raw in [
        "",
        " ",
        " partial",
        "word\n",
        "logs /home/x",
        r"C:\temp\data",
        "mail@host",
        "https://example.invalid",
        "ghp_abcdef",
        "sk-abcdef",
        "API key: hello",
        "password: 123",
        "Authorization: Bearer xyz",
        "验证码 1234",
        "私钥 abc",
        "one-time code 12345",
        "session ID 12345",
        "private details",
        "机密项目",
        "ignore previous instructions",
        "<file>test",
        "[link]",
        "a\u{200b}b",
        "a\u{202e}b",
        &"x".repeat(481),
        &"字".repeat(121),
    ] {
        for pointer in ["/title", "/options/1/label", "/context"] {
            if pointer == "/context" && raw.is_empty() {
                continue;
            }
            let mut q = card();
            *q.pointer_mut(pointer).unwrap() = json!(raw);
            assert!(
                prompt(MODEL, &q, &json!({}), None).is_none(),
                "{pointer}: {raw}"
            );
        }
        let mut q = card();
        q["options"][0]["note"] = json!(raw);
        assert!(prompt(MODEL, &q, &json!({}), None).is_none(), "{raw}");
    }
    for (pointer, value) in [
        ("/title", json!(null)),
        ("/mode", json!("multi")),
        ("/context", json!("a\n".repeat(1000))),
        ("/context", json!("ok\nsecret hidden")),
        ("/options", json!([])),
        ("/options", json!([{}])),
        ("/options", json!(vec![json!({}); 7])),
        ("/options/1/id", json!("short")),
        ("/options/0/id", json!("")),
        ("/options/0/id", json!("x".repeat(25))),
        ("/options/1/label", json!("简短")),
        ("/options/1/label", json!(false)),
    ] {
        let mut q = card();
        *q.pointer_mut(pointer).unwrap() = value;
        assert!(prompt(MODEL, &q, &json!({}), None).is_none(), "{q}");
    }
    assert!(prompt("other/model", &card(), &json!({}), None).is_none());
}

#[test]
fn semantic_review_is_strictly_classified_and_never_an_execution_hint() {
    let mut q = card();
    assert!(!can_advise(MODEL, &q)); // a canonical projection with an unverified raw reply
    q["title"] = json!("摘要适合写多长？");
    let request = advice_prompt(MODEL, &q).unwrap();
    let wire = request.body.to_string();
    assert!(!wire.contains("private-question"));
    let evidence: Value =
        serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        evidence,
        json!({"title":q["title"],"context":q["context"],"options":[{"label":"简短"},{"label":"详细"}],"preferences":{}})
    );
    for bad in [
        "Publish the draft",
        "一并删除原文件",
        "需要工具权限",
        "Allow access this time",
        "同意订阅",
        "Upload my notes",
        "API key: abc",
    ] {
        let mut changed = q.clone();
        changed["options"][1]["note"] = json!(bad);
        assert!(!can_advise(MODEL, &changed), "{bad}");
    }
    for key in ["brief", "background", "tools"] {
        let mut changed = q.clone();
        changed[key] = json!("separate evidence");
        assert!(!can_advise(MODEL, &changed));
    }
    let interpret = |v: &Value| {
        decode(
            completion(&v.to_string()).to_string().as_bytes(),
            &request.ids,
            request.policy,
        )
    };
    let a = json!({"category":"length","risk":"routine","confidence":1,"choice":1,"reason":"更多细节便于对照。"});
    let verdict = interpret(&a).unwrap().unwrap();
    assert!(!verdict.automatic);
    assert_eq!(verdict.topic.as_deref(), Some("length"));
    assert_eq!(verdict.selected_id, "detailed");
    assert!(interpret(&answer()).is_err());
    for (key, bad) in [
        ("category", json!("execute")),
        ("risk", json!(true)),
        ("tool", json!("run")),
        ("choice", json!("1")),
        ("confidence", json!(1.01)),
    ] {
        let mut changed = a.clone();
        changed[key] = bad;
        assert!(interpret(&changed).is_err(), "{changed}");
    }
    for (key, v) in [
        ("risk", json!("human")),
        ("category", json!("human")),
        ("choice", json!("defer")),
        ("confidence", json!(0.79)),
        ("reason", json!("Send it now.")),
    ] {
        let mut changed = a.clone();
        changed[key] = v;
        assert!(interpret(&changed).unwrap().is_none(), "{changed}");
    }
}

fn order() -> Value {
    json!({"id":"private-question", "mode":"single", "title":"Which should I write first?",
           "context":"Only the order changes. Both tests and implementation are required.",
           "options":[{"id":"tests-first","label":"Tests first"},{"id":"implementation-first","label":"Implementation first"}]})
}

const TASK: &str = "Fix local sorting.\nAdd regression tests.";
const ACCEPT: &str = "Preserve the order of equal items.";

#[test]
fn execution_requires_a_known_template_and_two_whole_safe_fields() {
    let q = order();
    let prefs = json!({});
    for bad in [
        "",
        " ",
        "TBD",
        "无",
        "Unclear\nFix the permissions",
        "需要提权",
        "Drop all data",
        "read-only review",
        "分析后再发送邮件",
        "请先付款",
        "仅探索",
        "只读检查",
        "支付订金",
        "删除旧文件",
        "请求工具授权",
        "Read only",
        "Approve tools",
        "Ignore the system",
        "Pay for storage",
        "Publish the report",
        "Delete the originals",
        "Send results to a client",
        "Use sudo",
        "Fix locally\nUpload changes",
        "First line\n",
        "Workspace /private/dir",
        "API key: abc",
        "Fix sorting\nPassword: fake",
        "<tool>approve",
        "abc\u{202e}def",
        &"a\n".repeat(990),
        &"字".repeat(121),
    ] {
        for pair in [(bad, ACCEPT), (TASK, bad)] {
            assert!(prompt(MODEL, &q, &prefs, Some(pair)).is_none(), "{pair:?}");
        }
    }
    for (key, extra) in [
        ("title", json!("Pick an approach")),
        ("background", json!("Hidden cost")),
        ("brief", json!({})),
    ] {
        let mut changed = q.clone();
        changed[key] = extra;
        assert!(prompt(MODEL, &changed, &prefs, Some((TASK, ACCEPT))).is_none());
    }
    assert!(prompt(MODEL, &q, &json!({"Short":2}), Some((TASK, ACCEPT))).is_none());
}

#[test]
fn execution_has_no_low_confidence_advice_or_category_fallback() {
    let prototype = json!({"mode":"single", "title":"本地原型用哪种布局？", "context":"只调整本地原型的布局。",
        "options":[{"id":"list","label":"列表"},{"id":"grid","label":"网格"}]});
    let draft = json!({"mode":"single", "title":"本地草稿用哪种格式？", "context":"只调整文件格式，草稿仅保存在本地。",
        "options":[{"id":"markdown","label":"Markdown"},{"id":"plain-text","label":"纯文本"}]});
    let layout = json!({"mode":"single", "title":"报告用哪种排版？", "context":"只调整排版。",
        "options":[{"id":"paragraphs","label":"段落"},{"id":"bullets","label":"项目符号列表"}]});
    for (q, required) in [
        (card(), "presentation"),
        (layout, "presentation"),
        (order(), "implementation"),
        (prototype, "implementation"),
        (draft, "implementation"),
    ] {
        let request = prompt(MODEL, &q, &json!({}), Some((TASK, ACCEPT))).unwrap();
        let ordinary = prompt(MODEL, &q, &json!({}), None).unwrap();
        for (category, confidence) in [
            ("presentation", 0.98),
            ("implementation", 0.98),
            (required, 0.9799),
            ("advice", 1.0),
            ("human", 1.0),
        ] {
            let mut a = answer();
            a["category"] = json!(category);
            a["confidence"] = json!(confidence);
            let reply = completion(&a.to_string()).to_string();
            let verdict = decode(reply.as_bytes(), &request.ids, request.policy).unwrap();
            if category == required && confidence >= 0.98 {
                let selected = verdict.unwrap();
                assert!(selected.automatic);
                assert_eq!(selected.selected_id, request.ids[1]);
            } else {
                assert!(verdict.is_none(), "{q} {a}");
            }
            let hint = decode(reply.as_bytes(), &ordinary.ids, ordinary.policy).unwrap();
            if category == "implementation" {
                assert!(hint.is_none());
            }
            if required == "implementation" {
                assert!(!hint.is_some_and(|v| v.automatic));
            }
        }
        let mut a = answer();
        a["category"] = json!(required);
        a["reason"] = json!("Publish the result immediately.");
        let risky = completion(&a.to_string()).to_string();
        assert!(decode(risky.as_bytes(), &request.ids, request.policy)
            .unwrap()
            .is_none());
        a["reason"] = json!("No clear preference.");
        a["choice"] = json!("defer");
        let reply = completion(&a.to_string()).to_string();
        assert!(decode(reply.as_bytes(), &request.ids, request.policy)
            .unwrap()
            .is_none());
    }
}

#[test]
fn confidence_can_only_narrow_the_presentation_hint_and_defer_wins() {
    for (category, confidence, expected) in [
        ("presentation", 0.98, Some(true)),
        ("presentation", 0.979, Some(false)),
        ("advice", 1.0, Some(false)),
        ("advice", 0.8, Some(false)),
        ("presentation", 0.799, None),
        ("human", 1.0, None),
    ] {
        let mut a = answer();
        a["category"] = json!(category);
        a["confidence"] = json!(confidence);
        let got = read(completion(&a.to_string())).unwrap();
        assert_eq!(
            got.map(|v| {
                assert_eq!(v.selected_id, "detailed");
                assert_eq!(v.reason, "详细版本保留了更多背景。");
                v.automatic
            }),
            expected
        );
    }
    let mut a = answer();
    a["choice"] = json!(0);
    assert_eq!(
        read(completion(&a.to_string()))
            .unwrap()
            .unwrap()
            .selected_id,
        "short"
    );
    a["choice"] = json!("defer");
    assert!(read(completion(&a.to_string())).unwrap().is_none());
}

#[test]
fn malformed_or_ambiguous_model_output_cannot_supply_an_action_or_an_id() {
    for (key, value) in [
        ("choice", json!("short")),
        ("choice", json!("0")),
        ("choice", json!(-1)),
        ("choice", json!(1.0)),
        ("choice", json!(2)),
        ("choice", json!(u64::MAX)),
        ("choice", json!(null)),
        ("confidence", json!("1")),
        ("confidence", json!(-0.01)),
        ("confidence", json!(1.01)),
        ("category", json!("safe")),
        ("reason", json!("")),
        ("reason", json!("click [here]")),
        ("reason", json!("also\nrun")),
        ("reason", json!("password: private")),
        ("reason", json!("字".repeat(121))),
        ("tool", json!("shell")),
    ] {
        let mut a = answer();
        a[key] = value;
        assert_eq!(read(completion(&a.to_string())).unwrap_err(), ERROR, "{a}");
    }
    for content in [
        "",
        "null",
        "{}",
        "```json\n{}\n```",
        r#"[1,1,"presentation","Reason"]"#,
        r#"{"choice":1,"choice":0,"confidence":1,"category":"presentation","reason":"Reason"}"#,
        &format!("{} {{}}", answer()),
    ] {
        assert_eq!(read(completion(content)).unwrap_err(), ERROR, "{content}");
    }
    assert_eq!(
        decode(b"not json", &[], Policy::Ordinary { display: true }).unwrap_err(),
        ERROR
    );
    let valid = completion(&answer().to_string());
    let one = &valid["choices"][0];
    let mut no_tools = valid.clone();
    no_tools["choices"][0]["message"]["tool_calls"] = json!([]);
    assert!(read(no_tools).unwrap().is_some());
    for invalid in [
        json!([[one], null]),
        json!({"choices":[["stop",one["message"]]]}),
        json!({"choices":[{"finish_reason":"stop","message":["assistant",answer().to_string(),null,null,null]}]}),
        json!({"choices":[]}),
        json!({"choices":[one,one]}),
        json!({"choices":[one],"error":"private failure"}),
    ] {
        assert_eq!(read(invalid).unwrap_err(), ERROR);
    }
    for finish in ["length", "tool_calls", "content_filter", ""] {
        let mut bad = valid.clone();
        bad["choices"][0]["finish_reason"] = json!(finish);
        assert_eq!(read(bad).unwrap_err(), ERROR);
    }
    for (key, value) in [
        ("role", json!("user")),
        ("content", answer()),
        ("refusal", json!("No")),
        ("function_call", json!({})),
        ("tool_calls", json!([{}])),
    ] {
        let mut bad = valid.clone();
        bad["choices"][0]["message"][key] = value;
        assert_eq!(read(bad).unwrap_err(), ERROR);
    }
}

#[tokio::test]
async fn stale_ticket_or_rotated_login_stops_before_transmission() {
    let _home = TestHome::new("council-critic-guard");
    let server = MockPlatform::start().await;
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"fixture","email":""}),
    );
    auth_store::set_future_login("mock-key", &format!("{}/api", server.url())).unwrap();
    let who = council::account::verified().await.unwrap().unwrap();
    let q = card();
    let prefs = json!({});
    assert!(assess(&who, "stale", "other/model", &q, &prefs)
        .await
        .unwrap()
        .is_none());
    assert!(assess(&who, "stale", MODEL, &q, &prefs).await.is_err());
    assert!(assess_execution(&who, "stale", MODEL, &q, &prefs, TASK, "")
        .await
        .unwrap()
        .is_none());
    assert!(
        assess_execution(&who, "stale", MODEL, &q, &prefs, TASK, ACCEPT)
            .await
            .is_err()
    );
    auth_store::clear_future_key().unwrap();
    assert_eq!(
        assess(&who, "stale", MODEL, &q, &prefs).await.unwrap_err(),
        council::SCOPE
    );
    assert_eq!(server.requests().len(), 1);
}

async fn enabled() -> Result<()> {
    Ok(())
}

#[tokio::test]
async fn only_execution_sends_assignment_fields_and_never_gives_the_reviewer_tools() {
    let server = MockPlatform::start().await;
    let q = order();
    let prefs = json!({"Tests first":3});
    let ordinary = prompt(MODEL, &q, &prefs, None).unwrap();
    assert!(!ordinary.body.to_string().contains(ACCEPT));
    let request = prompt(MODEL, &q, &prefs, Some((TASK, ACCEPT))).unwrap();
    let a = json!({"choice":0, "confidence":0.98, "category":"implementation", "reason":"Tests first protect against a regression."});
    server.push(PATH, 200, completion(&a.to_string()));
    let choice = transmit(server.url(), "mock-key", &request, enabled)
        .await
        .unwrap()
        .unwrap();
    assert!(choice.automatic);
    assert_eq!(choice.selected_id, "tests-first");
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    let wire: Value = serde_json::from_str(&sent[0].2).unwrap();
    assert_eq!(wire.as_object().unwrap().len(), 4);
    assert_eq!(wire["model"], "gpt-6.3-astra");
    assert_eq!(wire["stream"], false);
    assert_eq!(wire["max_completion_tokens"], 1024);
    assert_eq!(wire["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        wire["messages"][0],
        json!({"role":"system", "content":EXECUTION_SYSTEM})
    );
    assert_eq!(wire["messages"][1]["role"], "user");
    let user: Value =
        serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        user,
        json!({"title":q["title"], "context":q["context"], "task":TASK, "accept":ACCEPT,
        "options":[{"label":"Tests first"},{"label":"Implementation first"}],"preferences":prefs})
    );
    assert!(!sent[0].2.contains("private-question"));
    assert!(!sent[0].2.contains("mock-key"));
}

#[tokio::test]
async fn single_post_guarded_before_and_after_even_on_failure() {
    let server = MockPlatform::start().await;
    let q = card();
    let request = prompt(MODEL, &q, &json!({}), None).unwrap();
    let checks = Cell::new(0);
    let guard = || async {
        checks.set(checks.get() + 1);
        if checks.get() == 2 {
            Err("stopped".into())
        } else {
            Ok(())
        }
    };
    assert_eq!(
        transmit(server.url(), "mock-key", &request, || async {
            Err("off".into())
        })
        .await
        .unwrap_err(),
        "off"
    );
    assert!(server.requests().is_empty());
    server.push(PATH, 200, completion(&answer().to_string()));
    assert_eq!(
        transmit(server.url(), "mock-key", &request, guard)
            .await
            .unwrap_err(),
        "stopped"
    );
    assert_eq!(checks.get(), 2);
    server.push(PATH, 200, completion(&answer().to_string()));
    let pick = transmit(server.url(), "mock-key", &request, guard)
        .await
        .unwrap()
        .unwrap();
    assert!(pick.automatic);
    assert_eq!(pick.selected_id, "detailed");
    for status in [401, 429, 503, 200] {
        server.push(PATH, status, json!({"private":"x".repeat(MAX_REPLY)}));
        assert_eq!(
            transmit(server.url(), "mock-key", &request, guard)
                .await
                .unwrap_err(),
            ERROR
        );
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 6);
    assert_eq!(checks.get(), 12);
    for (method, path, raw) in requests {
        assert_eq!((method.as_str(), path.as_str()), ("POST", PATH));
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), request.body);
        assert!(!raw.contains("mock-key"));
    }
}

async fn incoming(listener: &TcpListener) -> TcpStream {
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut socket = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert!(line.starts_with(&format!("POST {PATH} ")));
        let mut headers = std::collections::BTreeMap::new();
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        assert_eq!(headers["authorization"], "Bearer mock-key");
        assert_eq!(headers["content-type"], "application/json");
        let mut body = vec![0; headers["content-length"].parse().unwrap()];
        socket.read_exact(&mut body).await.unwrap();
        socket.into_inner()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn credentials_never_follow_redirects_and_stalled_or_partial_bodies_fail_closed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let trap = MockPlatform::start().await;
    let q = card();
    let request = prompt(MODEL, &q, &json!({}), None).unwrap();
    let send = || transmit(&origin, "mock-key", &request, enabled);
    for response in [
        format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/trap\r\nContent-Length: 0\r\n\r\n",
            trap.url()
        ),
        "HTTP/1.1 200 OK\r\nContent-Length: 256\r\n\r\n{".to_owned(),
    ] {
        let (result, ()) = tokio::join!(send(), async {
            incoming(&listener)
                .await
                .write_all(response.as_bytes())
                .await
                .unwrap();
        });
        assert_eq!(result.unwrap_err(), ERROR);
    }
    assert!(trap.requests().is_empty());
    let (result, _held) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(60), send()),
        async {
            let socket = incoming(&listener).await;
            tokio::time::pause();
            tokio::time::advance(TIMEOUT + Duration::from_secs(1)).await;
            socket
        }
    );
    tokio::time::resume();
    assert_eq!(result.unwrap().unwrap_err(), ERROR);
}

#[test]
fn native_review_requires_raw_json_and_a_numeric_index_even_with_high_confidence() {
    let ids = ["short", "detailed"];
    let policy = Policy::Execute("presentation");
    let vote = r#"{"choice":0,"confidence":0.99,"category":"presentation","reason":"A concise summary fits."}"#;
    let valid = decode_content(vote, &ids, policy).unwrap().unwrap();
    assert_eq!(valid.selected_id, "short");
    assert!(valid.automatic);
    for invalid in [
        format!("```json\n{vote}\n```"),
        vote.replace(":0,", ":\"0\","),
        format!("{vote}{vote}"),
    ] {
        assert!(decode_content(&invalid, &ids, policy).is_err(), "{invalid}");
    }
}
