//! Real binary, loopback, discovery subprocesses, and the same OpenAI Chat
//! transport used by a FutureOS custom provider. No network account required.
#![cfg(unix)]

use future_agent::{
    llm::schema::{FinishReason, ModelRequest, ModelStreamEvent, ResolvedModelTarget},
    models::Model,
    AgentMessage, LLMClient, LLMProvider,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

const KEY: &str = "local-test-token-123";
const ID: &str = "codex-cli/test";

fn executable(root: &Path, name: &str, script: &str) {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn prepare(root: &Path) {
    let dir = root.join(".future/agent");
    fs::create_dir_all(&dir).unwrap();
    fs::write(root.join("key"), KEY).unwrap();
    fs::write(
        dir.join("settings.json"),
        json!({
            "codexAdapterEnabled":true,"codexAdapterModels":["test"],
            "opencodeAdapterEnabled":true,"agyAdapterEnabled":true
        })
        .to_string(),
    )
    .unwrap();
    fs::write(dir.join("models.json"),json!({"providers":{
        "cli-local":{"api":"openai-completions","baseUrl":"http://127.0.0.1:1/v1","apiKey":"private","models":[{"id":ID}]},
        "agy-cli":{"models":[{"id":"not-discovered"}]}
    }}).to_string()).unwrap();
    executable(
        root,
        "opencode",
        r#"
case "$*" in
  --version) echo '2.6.7';;
  models) echo 'opencode-go/test';;
  'api GET /api/integration') echo '{"data":[{"id":"opencode-go","connections":[{"type":"credential"}]}]}';;
  'api GET /api/model') echo '{"data":[{"type":"chat","providerID":"opencode-go","id":"test","enabled":true,"limit":{"context":64000,"output":4096}}]}';;
  *) exit 1;;
esac"#,
    );
    executable(
        root,
        "agy",
        r#"
case "$*" in
  --version) echo '1.6.4';;
  models) printf 'test-high\tTest (High)\n';;
  'login --status') echo 'Logged in';;
  'usage --json') echo '{}';;
  *) exit 1;;
esac"#,
    );
    executable(
        root,
        "codex",
        r#"
[ "$1" = app-server ]
i=0
while IFS= read -r frame; do
  case "$frame" in
    *'"method":"initialized"'*) continue;;
    *'"method":"initialize"'*) result='{}';;
    *'"method":"account/read"'*) result='{"requiresOpenaiAuth":false}';;
    *'"method":"model/list"'*) result='{"data":[{"model":"test"},{"model":"not-selected"}]}';;
    *'"method":"thread/start"'*)
      case "$frame" in *'"isolatedDynamicTools":true'*) ;; *) exit 1;; esac
      result='{"isolatedDynamicTools":true,"model":"test","thread":{"id":"t","ephemeral":true}}';;
    *'"method":"thread/inject_items"'*)
      case "$frame" in *'Compatibility check'*|*'hello'*) ;; *) exit 1;; esac
      result='{}';;
    *'"method":"turn/start"'*) result='{"turn":{"id":"u"}}';;
    *'"method":"thread/unsubscribe"'*) result='{"status":"unsubscribed"}';;
    *) exit 1;;
  esac
  i=$((i+1))
  printf '{"id":%s,"result":%s}\n' "$i" "$result"
  case "$frame" in *'"method":"turn/start"'*)
    echo '{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"u","itemId":"i","delta":"hello back"}}'
    echo '{"method":"rawResponse/completed","params":{"threadId":"t","turnId":"u","usage":{"inputTokens":5,"outputTokens":2,"totalTokens":7}}}'
    echo '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}' ;;
  esac
done"#,
    );
}

#[tokio::test]
async fn cli_serves_only_live_selected_models_and_futureos_can_use_them() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    prepare(home);
    let mut server = Command::new(env!("CARGO_BIN_EXE_future"))
        .env_clear()
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("FUTURE_HOME", home.join(".future"))
        .env("PATH", home)
        .current_dir(home)
        .args(["models", "serve", "--port", "0", "--key-file", "key"])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let base = timeout(Duration::from_secs(45), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            assert!(!line.contains(KEY));
            if let Some(url) = line
                .split_ascii_whitespace()
                .find(|s| s.starts_with("http://127.0.0.1:"))
            {
                return url.to_owned();
            }
        }
        panic!("no server address")
    })
    .await
    .unwrap();
    let http = future_agent::http::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let list = format!("{base}/models");
    let post = format!("{base}/chat/completions");
    for req in [
        http.get(&list),
        http.post(&post).bearer_auth("wrong").body("invalid"),
    ] {
        assert_eq!(req.send().await.unwrap().status(), 401);
    }
    let catalog: Value = http
        .get(&list)
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(catalog["object"], "list");
    let ids: Vec<_> = catalog["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["agy-cli/test", ID, "opencode-cli/opencode-go/test"]);
    assert!(!catalog.to_string().contains("private"));
    let body: Value = http
        .post(&post)
        .bearer_auth(KEY)
        .json(&json!({"model":ID,"messages":[{"role":"user","content":"hello"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"], "hello back",
        "{body}"
    );
    assert_eq!(body["usage"]["total_tokens"], 7);
    let local = Model {
        provider: "cli-local".into(),
        id: ID.into(),
        api: "openai-completions".into(),
        base_url: base,
        ..Default::default()
    };
    let target = ResolvedModelTarget::from_model(&local, KEY.into(), None, Some(256)).unwrap();
    let events = timeout(Duration::from_secs(30), async {
        LLMClient::from_target(target)
            .stream_model(ModelRequest {
                model: format!("cli-local/{ID}"),
                system_prompt: "Be concise".into(),
                messages: vec![AgentMessage::new_user("user", json!("hello"))],
                tools: vec![],
            })
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await
    })
    .await
    .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e,ModelStreamEvent::TextDelta{text,..} if text=="hello back")),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            ModelStreamEvent::Finish {
                reason: FinishReason::Stop,
                ..
            }
        )),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,ModelStreamEvent::Usage(u) if u.total_tokens==7)),
        "{events:?}"
    );
    server.kill().await.unwrap();
}
