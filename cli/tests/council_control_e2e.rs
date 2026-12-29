//! Two real Agent runs are blocked at the local model. A saved Council
//! receipt must not be mistaken for a cancellation or a second handoff.
#[path = "council_control_e2e/fixture.rs"]
mod fixture;

use std::time::Duration;

use fixture::{entry, MODEL};
use future_host::{agent_client, agent_commands, council::local};
use future_rpc::{decode, payloads::GetStatePayload};
use serde_json::{json, Value};
use tokio::time::{sleep, timeout};

const TASK: &str = "Draft the weekly summary";
const OTHER: &str = "Discuss the reading list";
const NOTE: &str = "Add an appendix";

#[tokio::test]
async fn council_controls_stop_only_the_bound_run() {
    fixture::run(
        "council_controls_stop_only_the_bound_run",
        &[],
        exercise,
        verify,
    )
    .await;
}

fn verify(calls: &[Value]) {
    assert_eq!(calls.len(), 2, "unexpected model calls: {calls:?}");
    for task in [TASK, OTHER] {
        let call = calls
            .iter()
            .find(|c| c["content"].to_string().contains(task))
            .unwrap();
        assert_eq!(call["model"], "council-test");
        assert!(!call["content"].to_string().contains(NOTE));
        if task == OTHER {
            assert_eq!(call["toolFree"], true, "lead sent tools: {call}");
        }
    }
}

// Wait for the HTTP requests, not a guessed delay after prompt admission.
async fn wait_for_model(required: usize) {
    let base = future_host::future_platform::checked_platform_url().unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    timeout(Duration::from_secs(10), async {
        loop {
            let count = client
                .get(format!("{base}/fixture/count"))
                .send()
                .await
                .unwrap()
                .json::<usize>()
                .await
                .unwrap();
            if count >= required {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("model requests in flight");
}

async fn run_state(receipt: &Value) -> GetStatePayload {
    let mut agent = agent_client::connect_agent().await.unwrap();
    let command = agent_commands::get_run_state_command(
        receipt["sessionId"].as_str().unwrap().into(),
        receipt["runId"].as_str().unwrap().into(),
    );
    let response = agent.execute_command(command).await.unwrap().into_inner();
    let state = decode::decode_get_state(&response).unwrap();
    assert_eq!(state.session_id.as_deref(), receipt["sessionId"].as_str());
    state
}

async fn running(receipt: &Value) {
    let state = run_state(receipt).await;
    assert_eq!(
        state.active_run.unwrap().run_id,
        receipt["runId"].as_str().unwrap()
    );
}

async fn cancelled(receipt: &Value) {
    timeout(Duration::from_secs(10), async {
        loop {
            let state = run_state(receipt).await;
            if let (false, None, Some(outcome)) =
                (state.is_streaming, state.active_run, state.requested_run)
            {
                assert_eq!(outcome["runId"], receipt["runId"]);
                assert_eq!(outcome["status"], "cancelled", "Agent terminal: {outcome}");
                assert!(state.queued_runs.is_empty());
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Agent did not confirm cancellation");
}

fn command(scope: &str, work: &Value, action: &str) -> Value {
    json!({"op":"controlWork", "scopeId":scope, "requestId":action, "action":action,
        "id":work["id"], "revision":work["revision"], "version":work["control"]["version"],
        "sessionId":work["sessionId"], "runId":work["runId"], "projectId":work["projectId"]})
}

async fn saved(request: &Value) -> Value {
    let view = local(request.clone())
        .await
        .unwrap_or_else(|e| panic!("{request}: {e}"));
    assert_eq!(view["receipt"]["requestId"], request["requestId"]);
    assert_eq!(view["receipt"]["status"], "saved", "{view}");
    view
}

async fn exercise(scope: &str) {
    let task = json!({"op":"submit", "scopeId":scope, "requestId":"weekly", "model":MODEL,
        "text":TASK, "intent":"delegate", "accept":"One page", "phase":"plan"});
    let first = local(task.clone()).await.unwrap();
    let receipt = &first["receipt"];
    assert_eq!(receipt["status"], "accepted", "{first}");
    let other = local(json!({"op":"submit", "scopeId":scope, "requestId":"reading", "model":MODEL,
        "text":OTHER, "intent":"delegate", "involvement":"lead", "accept":"Three books", "phase":"plan"})).await.unwrap();
    let bystander = &other["receipt"];
    assert_eq!(bystander["status"], "accepted", "{other}");
    assert_ne!(bystander["sessionId"], receipt["sessionId"]);
    assert_ne!(bystander["runId"], receipt["runId"]);
    wait_for_model(2).await;
    running(receipt).await;
    running(bystander).await;

    let view = local(task).await.unwrap();
    assert_eq!(view["receipt"], *receipt);
    assert_eq!(view["workControl"], true);
    let other_id = bystander["entryId"].as_str().unwrap();
    let lead = &entry(&view, other_id)["control"];
    assert_eq!(lead["mode"], "lead");
    assert_eq!(lead["readOnly"], true);
    let id = receipt["entryId"].as_str().unwrap();
    let work = entry(&view, id);
    assert_eq!(work["sessionId"], receipt["sessionId"]);
    assert_eq!(work["runId"], receipt["runId"]);
    assert_eq!(work["text"], TASK);
    assert_eq!(work["accept"], "One page");
    assert_eq!(work["control"]["mode"], "delegate");
    assert_eq!(work["control"]["active"], true);
    assert_eq!(work["control"]["phase"], "plan");

    // A real run ID in another conversation is not authority to stop either run.
    let mut wrong = command(scope, work, "stop");
    wrong["requestId"] = "mixed-target".into();
    wrong["runId"] = bystander["runId"].clone();
    local(wrong).await.unwrap_err();
    let changed = saved(&command(scope, work, "decisions")).await;
    let current = entry(&changed, id);
    assert_eq!(current["control"]["mode"], "decisions");
    assert_ne!(current["control"]["version"], work["control"]["version"]);
    let mut stale = command(scope, current, "stop");
    stale["requestId"] = "late-phone".into();
    stale["version"] = work["control"]["version"].clone();
    let refused = local(stale).await.unwrap_err().to_string();
    assert!(
        matches!(refused.as_str(), "COUNCIL_STALE" | "COUNCIL_CONFLICT"),
        "{refused}"
    );

    let pause = command(scope, current, "pause");
    let paused = saved(&pause).await;
    assert_eq!(entry(&paused, id)["control"]["paused"], true);
    let replay = saved(&pause).await;
    assert_eq!(replay["receipt"], paused["receipt"]);
    let after_replay = &entry(&replay, id)["control"];
    assert_eq!(*after_replay, entry(&paused, id)["control"]);
    assert!(after_replay["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "paused"));
    let mut reused = pause;
    reused["action"] = "stop".into();
    assert_eq!(
        local(reused).await.unwrap_err().to_string(),
        "COUNCIL_CONFLICT"
    );
    running(receipt).await;
    running(bystander).await;
    let resumed = saved(&command(scope, entry(&paused, id), "resume")).await;
    assert_eq!(entry(&resumed, id)["control"]["paused"], false);
    let mut supplement = command(scope, entry(&resumed, id), "supplement");
    supplement["text"] = NOTE.into();
    let queued = saved(&supplement).await;
    let pending = &entry(&queued, id)["control"]["pending"];
    assert_eq!(pending["kind"], "supplement");
    assert_eq!(pending["state"], "waiting");
    assert_eq!(pending["text"], NOTE);
    let cleared = saved(&command(scope, entry(&queued, id), "cancelPending")).await;
    assert!(entry(&cleared, id)["control"]["pending"].is_null());
    running(receipt).await;

    let stop = command(scope, entry(&cleared, id), "stop");
    let saved_stop = saved(&stop).await;
    assert_eq!(entry(&saved_stop, id)["control"]["paused"], true);
    cancelled(receipt).await;
    assert_eq!(saved(&stop).await["receipt"], saved_stop["receipt"]);
    running(bystander).await;

    // Council reconciles terminal evidence on a bounded polling interval.
    // Read a fresh snapshot, independent of the mutation acknowledgements.
    let mut final_view = Value::Null;
    let terminal = timeout(Duration::from_secs(18), async {
        loop {
            final_view = local(json!({"op":"snapshot", "scopeId":scope}))
                .await
                .unwrap();
            let control = &entry(&final_view, id)["control"];
            if control["stop"] == "ended"
                && control["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["kind"] == "ended")
            {
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }
    })
    .await;
    assert!(
        terminal.is_ok(),
        "Missing Council terminal for {id}: {final_view}"
    );
    let control = &entry(&final_view, id)["control"];
    assert_eq!(control["paused"], true);
    assert_eq!(control["active"], false);
    assert!(control["pending"].is_null());
    let events = control["events"].as_array().unwrap();
    let times: Vec<_> = events.iter().map(|e| e["atMs"].as_i64().unwrap()).collect();
    assert!(times.is_sorted() && times[0] > 0, "{events:?}");
    for kind in [
        "submitted",
        "accepted",
        "decisions",
        "resumed",
        "supplement",
        "cancelPending",
        "stop",
        "ended",
    ] {
        assert_eq!(
            events.iter().filter(|e| e["kind"] == kind).count(),
            1,
            "{kind}: {events:?}"
        );
    }
    assert!(!events.iter().any(|e| matches!(
        e["kind"].as_str(),
        Some("forwarded" | "verified" | "delivered")
    )));
    let other = entry(&final_view, other_id);
    assert_eq!(other["control"]["paused"], false);
    assert!(other["control"]["stop"].is_null());
    running(bystander).await;
    let mut finish = command(scope, other, "stop");
    finish["requestId"] = "finish-reading".into();
    saved(&finish).await;
    cancelled(bystander).await;
}

#[tokio::test]
async fn council_redirect_forwards_once_after_exact_terminal() {
    fixture::run(
        "council_redirect_forwards_once_after_exact_terminal",
        &["", "Revised draft"],
        redirect,
        |calls| {
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert!(calls[1]["content"].to_string().contains(NOTE));
            assert_eq!(calls[1]["toolFree"], true);
        },
    )
    .await;
}

async fn redirect(scope: &str) {
    let first=local(json!({"op":"submit","scopeId":scope,"requestId":"work","model":MODEL,"text":TASK,"intent":"explore","accept":"One page","phase":"plan"})).await.unwrap();
    let receipt = &first["receipt"];
    let id = receipt["entryId"].as_str().unwrap();
    wait_for_model(1).await;
    future_host::tasks::start_headless();
    let mut change = command(scope, entry(&first, id), "redirect");
    change["text"] = NOTE.into();
    let result = saved(&change).await;
    cancelled(receipt).await;
    assert_eq!(saved(&change).await["receipt"], result["receipt"]);
    let mut last = Value::Null;
    let sent = timeout(Duration::from_secs(18), async {
        loop {
            sleep(Duration::from_millis(250)).await;
            if let Ok(next) = local(json!({"op":"snapshot","scopeId":scope})).await {
                last = next;
            }
            if last["entries"].is_array()
                && entry(&last, id)["control"]["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["kind"] == "forwarded")
            {
                break;
            }
        }
    })
    .await;
    assert!(sent.is_ok(), "Expected exactly one confirmed relay: {last}");
    let next = last["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["text"] == NOTE)
        .unwrap();
    assert_eq!(next["sessionId"], receipt["sessionId"]);
    assert_ne!(next["runId"], receipt["runId"]);
    assert_eq!(next["control"]["readOnly"], true);
    assert_eq!(next["accept"], "One page");
    wait_for_model(2).await;
}
