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
use future_host::{agent_client, agent_commands, council::local};
use future_rpc::decode;
use serde_json::{json, Value};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};

const MODEL: &str = "fixture/council-test";
const TASK: &str = "Choose a format for the offline report";
const CARD: &str = r#"Two formats are available.

```futureos-estimate
{"version":1,"source":"Local quote","quantity":"Copies","unit":"USD","levels":[100,300,600],"rows":[{"id":"long","fixed":600,"each":3},{"id":"short","fixed":120,"each":5}]}
```

```futureos-choice
title: Report format?
mode: single
context: Choose one format.
option: short | Brief
option: long | Detailed
```"#;
const DONE: &str = "The detailed report is ready.";
const HOST_CHILD: &str = "FUTURE_COUNCIL_E2E_HOST";

type Calls = Arc<Mutex<Vec<Value>>>;

fn fixtures(calls: Calls) -> Router {
    Router::new()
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
                let mut calls = calls.lock().unwrap();
                let user = body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "user")
                    .unwrap();
                calls.push(json!({"model":body["model"], "content":user["content"]}));
                let text = if calls.len() == 1 { CARD } else { DONE };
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
// with an allowlist, never the runner's credentials, IPC or proxy overrides.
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
    #[cfg(windows)]
    cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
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

#[tokio::test]
async fn council_dispatch_and_answer_once() {
    if let Ok(base) = std::env::var(HOST_CHILD) {
        assert!(base.starts_with("http://127.0.0.1:"));
        assert_eq!(
            future_host::future_platform::checked_platform_url().unwrap(),
            base
        );
        return exercise_council().await;
    }
    let home = tempfile::Builder::new().prefix("c").tempdir().unwrap();
    let listener = loopback().await;
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Calls::default();
    let app = fixtures(calls.clone());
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
        .args(["--exact", "council_dispatch_and_answer_once", "--nocapture"])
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
    assert_eq!(calls.len(), 2, "model calls: {calls:?}");
    assert!(!calls[1]["content"]
        .to_string()
        .contains("futureos-estimate"));
    assert!(calls.iter().all(|c| c["model"] == "council-test"));
    assert!(calls[0]["content"].to_string().contains(TASK));
    let reply = calls[1]["content"].to_string();
    assert!(
        reply.contains("Detailed") && !reply.contains("Brief"),
        "{calls:?}"
    );
}

async fn terminal(session: &str, run: &str, expected: &str) {
    let mut client = agent_client::connect_agent().await.unwrap();
    for _ in 0..100 {
        let cmd = agent_commands::get_run_state_command(session.into(), run.into());
        let reply = client.execute_command(cmd).await.unwrap().into_inner();
        let state = decode::decode_get_state(&reply).unwrap();
        if let Some(outcome) = state.requested_run {
            assert_eq!(outcome["runId"], run);
            assert_eq!(outcome["status"], "completed", "Agent terminal: {outcome}");
            if !state.is_streaming && state.active_run.is_none() {
                let cmd = agent_commands::get_session_entries_page_command(session.into(), 0, 20);
                let page = client.execute_command(cmd).await.unwrap().into_inner();
                let rows = decode::decode_session_entries_page(&page).unwrap().entries;
                let entry = rows.last().unwrap();
                assert_eq!(
                    entry.run_id.as_deref(),
                    Some(run),
                    "Agent entries: {rows:?}"
                );
                assert_eq!(entry.role, "assistant");
                let text: String = entry
                    .blocks
                    .iter()
                    .filter(|b| b.kind == "text")
                    .filter_map(|b| b.text.as_deref())
                    .collect();
                assert_eq!(text, expected, "Agent entry: {entry:?}");
                return;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("Agent did not finish {run}");
}

async fn exercise_council() {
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

    let task = json!({"op":"submit", "scopeId":scope, "requestId":"dispatch", "model":MODEL,
        "text":TASK, "intent":"delegate", "accept":"One report", "phase":"plan"});
    let submitted = local(task.clone()).await.unwrap();
    let first = &submitted["receipt"];
    assert_eq!(first["requestId"], "dispatch");
    assert_eq!(first["status"], "accepted", "{submitted}");
    let sid = first["sessionId"].as_str().unwrap();
    let run = first["runId"].as_str().unwrap();
    terminal(sid, run, CARD).await;
    let replay = local(task).await.unwrap();
    assert_eq!(replay["receipt"], *first);
    let snapshot = json!({"op":"snapshot", "scopeId":scope});
    let view = local(snapshot.clone()).await.unwrap();
    assert_eq!(view["sessions"].as_array().unwrap().len(), 1, "{view}");
    let session = &view["sessions"][0];
    assert_eq!(session["id"], sid);
    assert_eq!(session["runId"], run, "{session}");
    assert_eq!(
        session["status"], "waiting",
        "Agent returned {CARD:?}; Council: {session}"
    );
    let q = &session["question"];
    assert_eq!(q["title"], "Report format?");
    assert_eq!(q["mode"], "single");
    assert_eq!(q["context"], "Choose one format.");
    assert_eq!(q["background"], "Two formats are available.");
    assert_eq!(q["phase"], "plan");
    assert_eq!(q["kind"], "decision");
    assert!(!q["background"]
        .as_str()
        .unwrap()
        .contains("futureos-estimate"));
    assert_eq!(q["brief"]["series"][0]["totals"], json!([620, 1620, 3120]));
    assert_eq!(q["brief"]["series"][1]["totals"], json!([900, 1500, 2400]));
    assert_eq!(
        q["options"],
        json!([{"id":"short","label":"Brief"},{"id":"long","label":"Detailed"}])
    );
    assert!(!q["id"].as_str().unwrap().is_empty());
    let pid = view["projects"][0]["id"].as_str().unwrap();
    let work_id = first["entryId"].as_str().unwrap();
    let original = entry(&view, work_id);
    let advice = local(json!({"op":"suggest","scopeId":scope,"phase":"plan","text":"Compare again", "intent":"explore",
        "references":[{"id":work_id,"title":original["title"]}]})).await.unwrap();
    assert_eq!(advice["suggestion"]["projectId"], pid);
    assert!(
        advice["suggestion"]["sessionId"].is_null(),
        "do not preselect a conversation waiting for a decision"
    );
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 60_000;
    let reminder = json!({"op":"snooze","scopeId":scope,"sessionId":sid,"questionId":q["id"],"requestId":"later","untilMs":until});
    let later = local(reminder.clone()).await.unwrap();
    assert_eq!(later["attention"][0]["questionId"], q["id"]);
    assert_eq!(later["sessions"][0]["question"], *q);
    let participation=local(json!({"op":"phaseParticipation","scopeId":scope,"projectId":pid,"requestId":"preference","phase":"plan","participation":"lead","revision":0})).await.unwrap();
    assert_eq!(
        participation["phasePreferences"][0]["participation"],
        "lead"
    );
    let answer = json!({"op":"answer", "scopeId":scope, "requestId":"answer", "sessionId":sid,
        "questionId":q["id"], "selectedIds":["long"], "text":""});
    let answered = local(answer.clone()).await.unwrap();
    let second = &answered["receipt"];
    assert_eq!(second["requestId"], "answer");
    assert_eq!(second["status"], "accepted", "{answered}");
    assert_eq!(second["sessionId"], sid);
    let next = second["runId"].as_str().unwrap();
    assert_ne!(next, run);
    terminal(sid, next, DONE).await;
    assert_eq!(local(answer.clone()).await.unwrap()["receipt"], *second);
    // A second client may generate its own id for the identical answer.
    let mut other = answer.clone();
    other["requestId"] = json!("other-client");
    let mut expected = second.clone();
    expected["requestId"] = other["requestId"].clone();
    assert_eq!(local(other).await.unwrap()["receipt"], expected);
    let mut changed = answer;
    changed["selectedIds"] = json!(["short"]);
    assert_eq!(
        local(changed).await.unwrap_err().to_string(),
        "COUNCIL_CONFLICT"
    );
    let final_view = local(snapshot).await.unwrap();
    assert_eq!(final_view["sessions"].as_array().unwrap().len(), 1);
    let last = &final_view["sessions"][0];
    assert_eq!(last["id"], sid);
    assert_eq!(last["runId"], next);
    assert_eq!(last["status"], "completed");
    assert_eq!(last["summary"], DONE);
    assert!(last.get("question").is_none(), "{last}");
    let mut stale = reminder;
    stale["requestId"] = "late-phone".into();
    assert_eq!(local(stale).await.unwrap_err().to_string(), "COUNCIL_STALE");
    let original = entry(&final_view, work_id);
    assert_eq!(original["runId"], run);
    assert_eq!(
        original["status"], "accepted",
        "neither an Agent reply nor a choice verifies a build"
    );
    let followup_id = second["entryId"]
        .as_str()
        .expect("answer continues the same contract");
    let continuation = entry(&final_view, followup_id);
    assert_eq!(continuation["sourceId"], work_id);
    assert_eq!(continuation["runId"], next);
    assert_eq!(continuation["accept"], original["accept"]);
    let work_id = followup_id;
    let artifact = continuation["artifacts"][0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing proof: {continuation}"));
    let preview = local(json!({"op":"preview","scopeId":scope,"artifactId":artifact,"id":work_id,"revision":continuation["revision"]})).await.unwrap();
    assert_eq!(preview["entries"].as_array().unwrap().len(), 1);
    assert_eq!(preview["entries"][0]["id"], work_id);
    assert_eq!(preview["sessions"], json!([]));
    assert_eq!(preview["projects"], json!([]));
    assert_eq!(preview["preview"]["content"], DONE);
    assert_eq!(preview["preview"]["runId"], next);
    let digest = &preview["preview"]["digest"];
    assert_eq!(digest.as_str().unwrap().len(), 64);
    let delivered=local(json!({"op":"resolveWork","scopeId":scope,"requestId":"delivery","id":work_id,"revision":continuation["revision"],"buildId":"report-v1","outcome":"delivered","evidence":"Report available for review","artifactId":artifact,"artifactDigest":digest})).await.unwrap();
    let report = entry(&delivered, work_id);
    assert_eq!(report["status"], "delivered");
    let invalid = json!({"op":"resolveWork","scopeId":scope,"requestId":"wrong-build","id":work_id,"revision":report["revision"],"buildId":"report-v2","outcome":"verified","evidence":"Different version"});
    assert_eq!(
        local(invalid).await.unwrap_err().to_string(),
        "COUNCIL_CONFLICT"
    );
    let feedback=local(json!({"op":"feedback","scopeId":scope,"requestId":"feedback","sourceId":work_id,"revision":report["revision"],"buildId":"report-v1","text":"Add a contents page"})).await.unwrap();
    assert_eq!(entry(&feedback, work_id)["status"], "delivered");
    assert_eq!(
        entry(&feedback, feedback["receipt"]["entryId"].as_str().unwrap())["sourceId"],
        work_id
    );
    let closed = local(json!({"op":"enable","scopeId":scope,"requestId":"off","enabled":false}))
        .await
        .unwrap();
    assert_eq!(closed["projects"], json!([]));
    assert_eq!(
        local(json!({"op":"snapshot","scopeId":scope}))
            .await
            .unwrap_err()
            .to_string(),
        "COUNCIL_DISABLED"
    );
}

fn entry<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id)
        .unwrap()
}
