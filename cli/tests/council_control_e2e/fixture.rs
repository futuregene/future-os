//! Exercise the public Council boundary with a real, private Agent. Only the
//! account and the model are HTTP fixtures; neither the RPCs nor the ledger are mocked.
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    routing::{get, post},
    Json, Router,
};
use future_host::{agent_client, council::local};
use serde_json::{json, Value};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};

pub const MODEL: &str = "fixture/council-test";
const HOST_CHILD: &str = "FUTURE_COUNCIL_E2E_HOST";

type Calls = Arc<Mutex<Vec<Value>>>;

fn fixtures(calls: Calls, replies: &'static [&'static str]) -> Router {
    let observed = calls.clone();
    Router::new()
        .route(
            "/fixture/count",
            get(move || async move { Json(observed.lock().unwrap().len()) }),
        )
        .route(
            "/client/v1/account/profile",
            get(|| async {
                Json(json!({"user_id":"test-user", "email":"fixture@example.invalid"}))
            }),
        )
        .route(
            "/client/v1/skills",
            get(|| async { Json(json!({"skills":[]})) }),
        )
        .route("/api/v1/models", get(|| async { Json(json!({"data":[]})) }))
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                let user = body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "user")
                    .unwrap();
                let index = {
                    let mut calls = calls.lock().unwrap();
                    calls.push(json!({
                        "model":body["model"], "content":user["content"],
                        "toolFree":body["tools"].is_null() || body["tools"] == json!([])
                    }));
                    calls.len() - 1
                };
                // No scripted answer: keep this exact request in flight past the
                // host deadline. Only an actual Agent stop can end the turn.
                let text = match replies.get(index).or_else(|| replies.last()) {
                    Some(&text) if !text.is_empty() => text,
                    _ => {
                        sleep(Duration::from_secs(65)).await;
                        "Fixture response timed out"
                    }
                };
                let delta =
                    json!({"choices":[{"index":0,"delta":{"role":"assistant","content":text}}]});
                let stop = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n"),
                )
            }),
        )
}

fn configure(home: &Path, base: &str) {
    let dir = home.join(".future/agent");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, data: Value| std::fs::write(dir.join(name), data.to_string()).unwrap();
    write(
        "auth.json",
        json!({"future":{"type":"api_key","key":"fixture-only","base_url":format!("{base}/api")}}),
    );
    write(
        "models.json",
        json!({"providers":{"fixture":{
            "api":"openai-completions", "apiKey":"fixture-only", "baseUrl":format!("{base}/v1"),
            "models":[{"id":"council-test","limit":{"context":64000,"output":4096}}]
        }}}),
    );
    write("settings.json", json!({"defaultModel":MODEL, "maxTurns":2}));
}

// Run the host in a separate copy of this test binary. Both children start
// with an allowlist: their own data root and the platform variables a normal
// shell or sandbox probe needs, never the runner's credentials, IPC or proxy
// overrides.
fn isolated(exe: &Path, home: &Path, address: &str) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .current_dir(home)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("FUTURE_HOME", home.join(".future"))
        .env("TMPDIR", home)
        .env("TMP", home)
        .env("TEMP", home)
        .env("FUTURE_AGENT_GRPC_ADDR", address)
        .env("RUST_LOG", "warn")
        .env("NO_PROXY", "127.0.0.1")
        .env("RUST_MIN_STACK", "8388608");
    // The Windows sandbox probe starts cmd/PowerShell from PATH, and Linux
    // discovers bwrap there. Without these a normal host reports the sandbox
    // unavailable and Council refuses tool-using dispatch.
    for key in [
        "PATH",
        "PATHEXT",
        "ComSpec",
        "SystemRoot",
        "SystemDrive",
        "windir",
        "PSModulePath",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd
}

async fn loopback() -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    if listener.local_addr().unwrap().port() == 50051 {
        // Keep the excluded port bound while choosing another one.
        return TcpListener::bind("127.0.0.1:0").await.unwrap();
    }
    listener
}

pub async fn run(
    name: &str,
    replies: &'static [&'static str],
    exercise: impl std::ops::AsyncFnOnce(&str),
    verify: fn(&[Value]),
) {
    if let Ok(base) = std::env::var(HOST_CHILD) {
        assert!(base.starts_with("http://127.0.0.1:"));
        assert_eq!(
            future_host::future_platform::checked_platform_url().unwrap(),
            base
        );
        let scope = enable().await;
        return exercise(&scope).await;
    }
    let home = tempfile::Builder::new().prefix("c").tempdir().unwrap();
    let listener = loopback().await;
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Calls::default();
    let app = fixtures(calls.clone(), replies);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    configure(home.path(), &base);
    let address = loopback().await.local_addr().unwrap().to_string();
    let mut agent = isolated(
        Path::new(env!("CARGO_BIN_EXE_future")),
        home.path(),
        &address,
    )
    .args(["agent", "--grpc-addr", &address])
    .spawn()
    .unwrap();
    let mut host = isolated(&std::env::current_exe().unwrap(), home.path(), &address)
        .env(HOST_CHILD, base)
        .stdout(Stdio::null())
        .args(["--exact", name, "--nocapture"])
        .spawn()
        .unwrap();
    let result = timeout(Duration::from_secs(60), host.wait()).await;
    if result.is_err() {
        timeout(Duration::from_secs(5), host.kill())
            .await
            .unwrap()
            .unwrap();
    }
    timeout(Duration::from_secs(5), agent.kill())
        .await
        .unwrap()
        .unwrap();
    server.abort();
    home.close()
        .expect("remove isolated home after reaping children");
    let calls = calls.lock().unwrap();
    assert!(
        result.expect("Council host timed out").unwrap().success(),
        "model calls: {calls:?}"
    );
    verify(&calls);
}

async fn enable() -> String {
    let handle = tokio::runtime::Handle::current();
    future_host::runtime::set(handle.clone());
    agent_client::install_channel_runtime(handle);
    future_host::store::initialize_app_store().unwrap();
    // Explicit TCP clients don't normally verify the data root. Do so before
    // sending any business RPC, even if another process won the bind race.
    let ready = timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(Some(info)) = agent_client::get_agent_readiness().await {
                break info;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("isolated Agent readiness");
    let root = future_rpc::connection::data_root_id(&future_host::future_home_root()).unwrap();
    assert_eq!(ready.data_root_id, root);
    let status = local(json!({"op":"status"})).await.unwrap();
    assert_eq!(status["signedIn"], true);
    assert_eq!(status["enabled"], false);
    let scope = status["scopeId"].as_str().unwrap();
    assert!(!scope.is_empty());
    let enabled =
        local(json!({"op":"enable", "scopeId":scope, "requestId":"enable", "enabled":true}))
            .await
            .unwrap();
    assert_eq!(enabled["receipt"]["status"], "saved");
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["agentAvailable"], true);
    assert_eq!(enabled["sessions"], json!([]));
    assert!(
        enabled["models"]
            .as_array()
            .unwrap()
            .contains(&json!(MODEL)),
        "{enabled}"
    );

    scope.to_owned()
}

pub fn entry<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id)
        .unwrap()
}
