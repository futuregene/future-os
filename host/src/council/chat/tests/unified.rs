use super::*;
use crate::test_support::agent::{get_state_payload, Reply};
use tokio::sync::oneshot;

#[tokio::test]
async fn same_send_answers_or_starts_once_and_keeps_real_worker_and_quote_boundaries() {
    exercise_handoff(false).await;
}

#[tokio::test]
async fn multi_milestone_work_creates_and_reuses_one_project_on_replay() {
    exercise_handoff(true).await;
}

#[tokio::test]
async fn temporary_question_calls_clock_and_only_publishes_final_text() {
    let _home = TestHome::new("chat-temporary");
    let (server, mock, who) = start().await;
    answer(
        &server,
        r#"{"start":{"instruction":"Check local time","mode":"quick","project":0}}"#,
    );
    server.push_chat_stream(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"clock","type":"function","function":{"name":"local_time","arguments":"{}"}}]},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})]);
    server.push_chat_stream(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"Clock checked."},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})]);
    let view=call(&who,json!({"op":"chat","requestId":"time","revision":1,"text":"Check local time","automatic":true})).await.unwrap();
    let messages = settled(&who, field(&view["receipt"], "entryId").unwrap()).await;
    let requests = posts(&server);
    assert_eq!(requests.len(), 3, "{messages:?}");
    assert!(
        requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool"
                && m["tool_call_id"] == "clock"
                && m["content"]
                    .as_str()
                    .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())),
        "{}",
        requests[2]["messages"]
    );
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["text"], "Clock checked.");
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn clear_fences_a_pending_turn_and_next_question_starts_fresh() {
    let _home = TestHome::new("chat-reset");
    let (_server, _mock, who) = start().await;
    let input = |key: &str| json!({"op":"chat","requestId":key,"revision":1,"text":key});
    let (_, old) = send(&who, input("old")).await.unwrap();
    let chat = call(&who, json!({"op":"chatHistory"})).await.unwrap();
    let clear = json!({"op":"clearChat","requestId":"clear","through":chat["chat"]["through"]});
    let cleared = call(&who, clear).await.unwrap();
    assert_eq!(cleared["chat"]["messages"], json!([]));
    assert!(old.unwrap().check(&open(&who.path).unwrap()).is_err());
    let (_, fresh) = send(&who, input("fresh")).await.unwrap();
    assert_eq!(fresh.unwrap().input["recent"], json!([]));
    sign_out().await;
}

async fn exercise_handoff(ongoing: bool) {
    let _home = TestHome::new("chat-unified");
    let (server, mock, who) = start().await;
    let reply = call(
        &who,
        json!({"op":"setChatModel","revision":1,"model":"future/lead","requestId":"lead"}),
    )
    .await
    .unwrap();
    assert_eq!(reply["chat"]["automatic"], true);
    let input = |id: &str, text: &str| json!({"op":"chat","text":text,"revision":2,"automatic":true,"requestId":id});
    answer(
        &server,
        r#"{"text":"Keep the legend. A private alternative."}"#,
    );
    let first = call(&who, input("ask", "How should we format it? Discuss only."))
        .await
        .unwrap();
    let rows = settled(&who, field(&first["receipt"], "entryId").unwrap()).await;
    assert_eq!(rows[1]["text"], "Keep the legend. A private alternative.");
    assert!(mock.requests_of("new_session").is_empty());
    let mut task = input(
        "work",
        if ongoing {
            "Build a news aggregator in phases: deduplicate feeds, add a dashboard and maintain it. Do not deploy."
        } else {
            "Compare 30 Hacker News stories with their sources, group by theme and prepare a single digest. Do not publish it."
        },
    );
    task["quotes"] = json!([{"id":rows[1]["id"],"revision":1,"excerpt":"Keep the legend."}]);
    answer(
        &server,
        if ongoing {
            r#"{"start":{"instruction":"Build a news aggregator","project":0,"mode":"project","model":"future/worker"}}"#
        } else {
            r#"{"start":{"instruction":"Compare 30 Hacker News stories","project":0,"mode":"once"}}"#
        },
    );
    let view = start_worker(
        &who,
        &mock,
        task.clone(),
        if ongoing {
            "future/worker"
        } else {
            "future/lead"
        },
    )
    .await;
    let id = field(&view["receipt"], "entryId").unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    assert!(prompt.message.starts_with(task["text"].as_str().unwrap()));
    assert!(
        prompt.message.contains("Keep the legend.")
            && !prompt.message.contains("private alternative")
    );
    let messages = settled(&who, id).await;
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert_eq!(messages[2]["state"], "sent");
    assert!(messages[2].get("cards").is_none());
    assert_eq!(prompt.message.contains("One-time delivery"), !ongoing);
    assert_eq!(prompt.message.contains("Project background"), ongoing);
    assert!(prompt.message.contains("```html"));
    assert_eq!(messages[2]["quotes"], task["quotes"]);
    let again = call(&who, task.clone()).await.unwrap();
    assert_eq!(again["receipt"], view["receipt"]);
    let membership = ledger::membership(&open(&who.path).unwrap()).unwrap();
    let projects = items(&membership, "projects").unwrap();
    assert_eq!(projects.len(), usize::from(ongoing));
    if ongoing {
        assert!(in_project(&projects[0], "fresh").unwrap());
    }
    assert_eq!(mock.requests_of("prompt").len(), 1);
    assert_eq!(mock.requests_of("new_session").len(), 1);
    assert_eq!(posts(&server).len(), 2);
    assert!(posts(&server)
        .iter()
        .all(|p| p["model"] == "lead" && p.get("tools").is_none()));
    task.as_object_mut().unwrap().remove("automatic");
    assert_eq!(call(&who, task).await.unwrap_err(), CONFLICT);
    sign_out().await;
}

pub(super) async fn start_worker(
    who: &Account,
    mock: &MockAgentGuard,
    task: Value,
    expected_model: &str,
) -> Value {
    mock.default_data(
        "set_sandbox_policy",
        json!({"tier":"off","effectiveMode":"off","reviewer":"user","sandboxAvailable":false}),
    );
    mock.push_data("new_session", json!({"sessionId":"fresh"}));
    let (entered, wait) = oneshot::channel();
    let (respond, data) = oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (entered, started) = oneshot::channel();
    let (accept, data) = oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let view = call(who, task).await.unwrap();
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap()
        .unwrap();
    let command = &mock.requests_of("new_session")[0];
    assert_eq!(command.model_id, expected_model);
    let mut state = get_state_payload("fresh", false);
    state["queryCount"] = 0.into();
    state["createdBy"] = "council".into();
    state["model"] = json!(command.model_id);
    state["sourceMeta"] = serde_json::from_str(&command.source_meta).unwrap();
    state["cwd"] = json!(command.cwd);
    state["permissionLevel"] = "all".into();
    state["sandboxTier"] = "off".into();
    mock.default_data("get_state", state.clone());
    mock.default_data("list_sessions",json!({"sessions":[{"id":"fresh","cwd":command.cwd,"model":command.model_id,"queryCount":0,"isStreaming":false,"updatedAtMs":123}]}));
    mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"fresh","status":"present","revision":7}]}));
    respond.send(state).unwrap();
    tokio::time::timeout(Duration::from_secs(15), started)
        .await
        .unwrap()
        .unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    accept
        .send(json!({"run_id":prompt.requested_run_id,"accepted_state":"running","run_epoch":1}))
        .unwrap();
    view
}

#[tokio::test]
async fn explicit_discussion_cannot_start_even_if_model_returns_an_action_and_ambiguous_names_ask()
{
    let _home = TestHome::new("chat-not-action");
    let (server, mock, who) = start().await;
    for (i, text) in [
        "修改首页，先别改，只讨论",
        "Just discuss the poster",
        "Don’t edit this cover",
    ]
    .iter()
    .enumerate()
    {
        answer(
            &server,
            &json!({"start":{"instruction":text,"project":0}}).to_string(),
        );
        let v=call(&who,json!({"op":"chat","revision":1,"text":text,"requestId":format!("talk{i}"),"automatic":true})).await.unwrap();
        let id = field(&v["receipt"], "entryId").unwrap();
        let rows = settled(&who, id).await;
        assert_eq!(
            rows.iter().find(|r| r["id"] == id).unwrap()["state"],
            "failed"
        );
    }
    for name in ["Atlas", "Forest"] {
        call(&who,json!({"op":"saveProject","name":name,"brief":"","description":"","goal":"","paused":false,"requestId":name})).await.unwrap();
    }
    answer(
        &server,
        r#"{"start":{"instruction":"Make a cover","project":1}}"#,
    );
    let v=call(&who,json!({"op":"chat","revision":1,"text":"Make a cover for Atlas or Forest","requestId":"which","automatic":true})).await.unwrap();
    let id = field(&v["receipt"], "entryId").unwrap();
    let rows = settled(&who, id).await;
    assert!(rows
        .iter()
        .any(|r| r["replyTo"] == id && r["text"].as_str().unwrap().contains("Which project")));
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn old_clients_stay_conversational_and_ambiguous_or_changed_targets_never_dispatch() {
    let _home = TestHome::new("chat-unified-scope");
    let (server, mock, who) = start().await;
    let mut input =
        json!({"op":"chat","text":"Make an Atlas poster","revision":1,"requestId":"old"});
    answer(
        &server,
        r#"{"start":{"instruction":"Make an Atlas poster","project":0}}"#,
    );
    let old = call(&who, input.clone()).await.unwrap();
    assert_eq!(
        settled(&who, field(&old["receipt"], "entryId").unwrap()).await[0]["state"],
        "failed"
    );
    input["requestId"] = "new".into();
    input["automatic"] = json!("true");
    assert_eq!(call(&who, input.clone()).await.unwrap_err(), INVALID);
    input["automatic"] = true.into();
    let board=call(&who,json!({"op":"saveProject","name":"Atlas","brief":"","description":"","goal":"","paused":false,"requestId":"atlas"})).await.unwrap();
    let (_, turn) = send(&who, input).await.unwrap();
    let mut turn = turn.unwrap();
    turn.input["cards"] = Value::Array(context::cards(Some(&board), None));
    let origin = Handoff::new(std::sync::Arc::new(turn), 1, bot::Mode::Once, None);
    let mut db = open(&who.path).unwrap();
    let mut req = origin.request().unwrap();
    mutate(&mut db, |tx| origin.resolve(tx, &mut req)).unwrap();
    assert_eq!(req["projectId"], board["projects"][0]["id"]);
    assert!(
        req.get("sessionId").is_none()
            && req["model"] == "future/worker"
            && req.get("cwd").is_none()
    );
    db.execute("UPDATE council_projects SET revision=revision+1", [])
        .unwrap();
    assert!(mutate(&mut db, |tx| origin.resolve(tx, &mut req)).is_err());
    db.execute_batch(
        "INSERT INTO council_projects VALUES('duplicate',1,'Atlas','','','','decisions',0)",
    )
    .unwrap();
    assert!(mutate(&mut db, |tx| origin.resolve(tx, &mut req)).is_err());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}
