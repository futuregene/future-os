use super::*;

fn catalog(default: &str, names: &[&str]) -> Value {
    let models: Vec<_> = names.iter().map(|name| {
        let (provider,id)=name.split_once('/').unwrap();
        json!({"provider":provider,"id":id,"label":id,"supportsImages":false,"thinkingLevel":"default","contextWindow":65536,"isDefault":name==&default,"recommended":false})
    }).collect();
    json!({"models":models,"defaultModel":default,"isScoped":false})
}

async fn choose(c: &Case, model: &str, revision: i64) -> Value {
    send(&c.scope,json!({"op":"setChatModel","requestId":format!("lead-{revision}"),"revision":revision,"model":model})).await.unwrap()
}

#[tokio::test]
async fn review_lead_local_model_gets_only_the_checked_evidence() {
    let home = TestHome::new("review-local-lead");
    let c = Case::new("bundled", "delegate").await;
    let local = MockPlatform::start().await;
    let path = std::path::PathBuf::from(future_agent::models::user_models_path());
    assert!(path.starts_with(home.path()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let config = json!({"providers":{"omlx":{
        "baseUrl":format!("{}/api/v1",local.url()),"api":"openai-completions",
        "models":[{"id":"flash","name":"Flash","output":["text"],"contextWindow":65536,"maxTokens":4096}]
    }}});
    std::fs::write(path, config.to_string()).unwrap();
    c.mock.default_data(
        "list_models",
        catalog("future/test", &["future/test", "omlx/flash"]),
    );
    let view = choose(&c, "omlx/flash", 1).await;
    assert_eq!(view["reviewFollowsMain"], true);
    assert_eq!(view["reviewPolicy"]["model"], "omlx/flash");
    c.offer(ORDER);
    let verdict = json!({"choice":0,"confidence":0.99,"category":"implementation","reason":"Checks establish a baseline."});
    local.push_chat_stream(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":verdict.to_string()},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})
    ]);
    c.tick().await.unwrap();
    let requests = local.requests();
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_str(&requests[0].2).unwrap();
    assert_eq!(body["model"], "flash");
    assert!(body.get("tools").is_none());
    let messages = &body["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert!(messages[0].to_string().contains("Output only raw JSON"));
    assert!(messages.to_string().contains("Preserve order"));
    assert!(!messages.to_string().contains(&c.run));
    // Registry initialization may refresh model names. No evidence or
    // completion request may leave via the account's platform endpoint.
    for (method, path, body) in c.server.requests() {
        assert_eq!(method, "GET", "{path}");
        assert!(
            matches!(
                path.as_str(),
                "/client/v1/account/profile" | "/api/v1/models"
            ),
            "{path}"
        );
        assert!(body.is_empty());
    }
    assert_eq!(c.view()["briefReviews"][0]["status"], "queued");
    assert_eq!(c.view()["briefReviews"][0]["model"], "omlx/flash");
    choose(&c, "future/test", 2).await;
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn review_lead_missing_cli_does_not_send_to_another_model() {
    let _home = TestHome::new("review-no-cli");
    let c = Case::new("bundled", "delegate").await;
    let name = "opencode-cli/opencode-go/mini";
    c.mock.default_data(
        "list_models",
        catalog("future/test", &["future/test", name]),
    );
    let view = choose(&c, name, 1).await;
    assert_eq!(view["reviewPolicy"]["model"], name);
    c.mock
        .default_data("list_models", catalog("future/test", &["future/test"]));
    c.offer(ORDER);
    c.tick().await.unwrap();
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    assert_eq!(c.server.requests().len(), 1);
    assert_eq!(
        send(&c.scope, json!({"op":"snapshot"})).await.unwrap()["reviewPolicy"]["model"],
        ""
    );
    sign_out().await;
}

#[tokio::test]
async fn review_lead_tracks_computer_default_without_reassigning_an_old_vote() {
    let _home = TestHome::new("review-follow");
    let c = Case::new("bundled", "delegate").await;
    c.mock.default_data(
        "list_models",
        catalog("future/lead", &["future/test", "future/lead"]),
    );
    c.offer(ORDER);
    c.execution(0.99);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["model"], "future/lead");
    assert_eq!(c.view()["briefReviews"][0]["status"], "queued");
    c.mock.default_data(
        "list_models",
        catalog("future/test", &["future/test", "future/lead"]),
    );
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    assert_eq!(c.server.requests().len(), 2);
    sign_out().await;
}

// Run the real Codex transport against a deterministic stdio peer. Only this
// child test gets the fixture PATH; never discover a developer's own CLI.
#[cfg(unix)]
#[tokio::test]
async fn review_lead_cli_uses_an_ephemeral_thread_without_tools() {
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "FUTURE_TEST_COUNCIL_CLI_PEER";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("codex");
        std::fs::write(&bin,r#"#!/bin/sh
set -eu
read_msg() { IFS= read -r line; printf '%s\n' "$line" >> "$0.log"; }
read_msg
echo '{"id":1,"result":{}}'
read_msg
read_msg
echo '{"id":2,"result":{"requiresOpenaiAuth":false}}'
read_msg
echo '{"id":3,"result":{"isolatedDynamicTools":true,"model":"gpt-6.3-astra","thread":{"id":"t","ephemeral":true}}}'
read_msg
echo '{"id":4,"result":{}}'
read_msg
/bin/cat <<'JSON'
{"id":5,"result":{"turn":{"id":"u"}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","id":"m","text":"{\"choice\":0,\"confidence\":0.99,\"category\":\"implementation\",\"reason\":\"Checks establish a baseline.\"}"}}}
{"method":"turn/completed","params":{"threadId":"t","turnId":"u","turn":{"id":"u","status":"completed"}}}
JSON
read_msg
echo '{"id":6,"result":{"status":"unsubscribed"}}'
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let name = std::thread::current().name().unwrap().to_string();
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(CHILD, dir.path())
            .env("PATH", dir.path())
            .env("CODEX_HOME", dir.path())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(50), child)
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success() && bin.with_extension("log").exists(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let _home = TestHome::new("review-cli");
    let c = Case::new("bundled", "delegate").await;
    let model = "codex-cli/gpt-6.3-astra";
    c.mock.default_data(
        "list_models",
        catalog("future/test", &["future/test", model]),
    );
    assert_eq!(choose(&c, model, 1).await["reviewPolicy"]["model"], model);
    c.offer(ORDER);
    c.tick().await.unwrap();
    let log = std::fs::read_to_string(Path::new(&dir).join("codex.log")).unwrap();
    let frames: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let params = &frames
        .iter()
        .find(|v| v["method"] == "thread/start")
        .unwrap()["params"];
    assert_eq!(params["model"], "gpt-6.3-astra");
    assert_eq!(params["dynamicTools"], json!([]));
    assert_eq!(params["ephemeral"], true);
    assert_eq!(params["allowProviderModelFallback"], false);
    assert!(log.contains("Preserve order") && !log.contains(&c.run));
    let view = c.view();
    assert_eq!(view["briefReviews"][0]["model"], model);
    assert_eq!(view["briefReviews"][0]["status"], "queued", "{view}");
    assert_eq!(c.server.requests().len(), 1);
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}
