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
    decode(response.to_string().as_bytes(), &["short", "detailed"])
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
    let (ids, body) = prompt(MODEL, &q, &prefs).unwrap();
    assert_eq!(ids, ["short", "detailed"]);
    assert_eq!(body["model"], "gpt-6.3-astra");
    assert_eq!(body["max_completion_tokens"], 1024);
    assert_eq!(body["stream"], false);
    for (model, field) in [
        ("future/o3", "max_completion_tokens"),
        ("future/GPT-5-mini", "max_completion_tokens"),
        ("future/o3x", "max_tokens"),
    ] {
        let (_, request) = prompt(model, &q, &prefs).unwrap();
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
        assert!(prompt(MODEL, &q, &bad).is_none());
    }
    let mut other = q;
    other["context"] = json!("First line\nSecond line");
    other["background"] = json!("private background");
    other["brief"] = json!({"data":"private raw estimate"});
    other["cwd"] = json!("/private/path");
    other["options"][0]["id"] = json!("private-id");
    other["options"][1]["note"] = json!("More detail");
    other["options"][1]["raw"] = json!("private metadata");
    assert!(prompt(MODEL, &other, &prefs).is_none());
    let (ids, wire) = prompt("future/kimi-k3.1-pro", &other, &json!({})).unwrap();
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
    assert!(prompt(MODEL, &other, &json!({})).is_some());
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
            assert!(prompt(MODEL, &q, &json!({})).is_none(), "{pointer}: {raw}");
        }
        let mut q = card();
        q["options"][0]["note"] = json!(raw);
        assert!(prompt(MODEL, &q, &json!({})).is_none(), "{raw}");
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
        assert!(prompt(MODEL, &q, &json!({})).is_none(), "{q}");
    }
    assert!(prompt("other/model", &card(), &json!({})).is_none());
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
    assert_eq!(decode(b"not json", &[]).unwrap_err(), ERROR);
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
async fn single_post_guarded_before_and_after_even_on_failure() {
    let server = MockPlatform::start().await;
    let q = card();
    let (ids, body) = prompt(MODEL, &q, &json!({})).unwrap();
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
        transmit(server.url(), "mock-key", &body, &ids, || async {
            Err("off".into())
        })
        .await
        .unwrap_err(),
        "off"
    );
    assert!(server.requests().is_empty());
    server.push(PATH, 200, completion(&answer().to_string()));
    assert_eq!(
        transmit(server.url(), "mock-key", &body, &ids, guard)
            .await
            .unwrap_err(),
        "stopped"
    );
    assert_eq!(checks.get(), 2);
    server.push(PATH, 200, completion(&answer().to_string()));
    let pick = transmit(server.url(), "mock-key", &body, &ids, guard)
        .await
        .unwrap()
        .unwrap();
    assert!(pick.automatic);
    assert_eq!(pick.selected_id, "detailed");
    for status in [401, 429, 503, 200] {
        server.push(PATH, status, json!({"private":"x".repeat(MAX_REPLY)}));
        assert_eq!(
            transmit(server.url(), "mock-key", &body, &ids, guard)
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
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), body);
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
    let body = json!({});
    let send = || transmit(&origin, "mock-key", &body, &[], enabled);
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
