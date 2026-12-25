use super::*;
use crate::test_support::agent::{
    get_state_payload, mock_agent, seed_thread, seed_workspace, MockAgentGuard, Reply, TestHome,
};

const CARD: &str = "Evidence.\n```futureos-choice\ntitle: 哪些？\nmode: 多选\ncontext: first\ncontext: second\noption: a | 甲 | small | fast\noption: b | 乙\noption: c | 丙\n```";

fn current(id: &str) -> Value {
    let mut state = get_state_payload(id, false);
    state["permissionLevel"] = json!("workspace");
    state["sandboxTier"] = json!("manual");
    state
}

fn source() -> Source {
    Source {
        database: "test-agent-database".into(),
        generation: "test-generation".into(),
    }
}

fn summary(id: &str) -> Value {
    json!({"id":id,"cwd":"/tmp","model":"future/test","sessionName":"Test","firstMessage":"private first message","queryCount":1,"isStreaming":false,"updatedAtMs":123})
}

fn last(text: &str) -> Value {
    json!({"id":"assistant-2","kind":"assistant","role":"assistant","runId":"r1","run":{"status":"completed"},"createdAtMs":123,
        "blocks":[{"kind":"reasoning","text":"never project this"},{"kind":"text","text":text}]})
}

fn tail(mock: &MockAgentGuard, row: Value) {
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[],"total":10,"nextOffset":10,"hasMore":false}),
    );
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[row],"total":10,"nextOffset":10,"hasMore":false}),
    );
}

#[test]
fn only_real_terminal_cards_and_renderer_option_rules() {
    for text in [
        format!("{CARD}\nmore prose"),
        format!("````markdown\n{CARD}\n````"),
        CARD.replace("futureos-choice", "another"),
        CARD.replace(
            "option: c | 丙",
            "option: c | 丙\noption: d|d\noption: e|e\noption: f|f\noption: g|g",
        ),
        CARD.replace("option: c | 丙", "option: a | duplicate")
            .replace("b |", "BAD |"),
        CARD.replace("small", &"x".repeat(9000)),
    ] {
        assert!(choice::parse(&text, "q".into()).is_none());
    }
    for text in [
        CARD.into(),
        CARD.replace("```", "~~~~")
            .replace("futureos-choice", "FutureOS_Choice"),
        CARD.replace("```futureos-choice", "<futureos-choice>")
            .replace("```", "</futureos-choice>\n```"),
        CARD.replace("```futureos-choice", "<futureos-choice>")
            .replace("```", ""),
        format!("{CARD}\n\n{}", CARD.replace("多选", "mUlTi-Select")),
    ] {
        let card = json!(choice::parse(&text, "q".into()).unwrap());
        assert_eq!(card["mode"], "multi");
        assert_eq!(card["context"], "first\nsecond");
        assert_eq!(card["options"][0]["note"], "small | fast");
        assert_eq!(card["options"][2]["id"], "c");
    }
}

#[test]
fn single_pick_has_a_readable_answer_even_without_supplement() {
    let single = CARD.replace("title: 哪些？\nmode: 多选\n", "");
    let answer = |ids: Value| {
        choice::parse(&single, "q".into())
            .unwrap()
            .answer(&json!({"questionId":"q","selectedIds":ids}), "")
    };
    assert_eq!(answer(json!(["b"])).unwrap().0, "[甲 → 乙]");
    for invalid in [
        json!([]),
        json!(["a", "b"]),
        json!(["A"]),
        json!([42]),
        json!("b"),
    ] {
        assert_eq!(answer(invalid).unwrap_err(), INVALID);
    }
    for invalid in [json!(["a", "a"]), json!(["b", "missing"])] {
        assert_eq!(
            choice::parse(CARD, "q".into())
                .unwrap()
                .answer(
                    &json!({"questionId":"q","selectedIds":invalid}),
                    "supplement"
                )
                .unwrap_err(),
            INVALID
        );
    }
}

#[tokio::test]
async fn real_wire_projection_and_answer_use_authoritative_labels_and_original_destination() {
    let _home = TestHome::new("council-answer");
    let mock = mock_agent();
    mock.push_typed_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.push_typed_data("get_state", current("s"));
    tail(&mock, last(CARD));
    let rows = sessions().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "waiting");
    assert_eq!(rows[0]["runId"], "r1");
    assert!(!rows[0].to_string().contains("never project"));
    assert!(!rows[0].to_string().contains("private first"));
    let input = json!({"op":"answer","sessionId":"s","questionId":rows[0]["question"]["id"],"selectedIds":["c","a"],"text":"仅验证", "title":"forged", "options":[{"id":"c","label":"forged"}]});
    mock.push_data("list_sessions", json!({"sessions":[summary("s")] }));
    tail(&mock, last(CARD));
    mock.push_data("get_state", current("s"));
    let run = run_key(&source(), "s", "req");
    mock.push_typed_data(
        "prompt",
        json!({"run_id":run,"accepted_state":"running","run_epoch":5}),
    );
    assert_eq!(
        submit("s", "req", "仅验证", Some(&input)).await.unwrap(),
        run
    );
    let requests = mock.requests_of("prompt");
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.session_id, "s");
    assert_eq!(sent.message, "[哪些？ → 丙、甲] 仅验证");
    let picked = sent.choice.as_ref().unwrap();
    assert_eq!(picked.mode, "multi");
    assert_eq!(picked.options.len(), 3);
    assert_eq!(picked.options[1].label, "乙");
    assert_eq!(picked.selected_ids, ["c", "a"]);
    assert_eq!(sent.client_request_id, run);
    assert_eq!(sent.requested_run_id, run);
    assert_eq!(sent.busy_policy, "enqueue_if_busy");
    assert!(sent.model_id.is_empty() && sent.model_context.is_empty());
    for forbidden in [
        "set_model",
        "set_permission_level",
        "set_sandbox_policy",
        "approval_decision",
        "new_session",
    ] {
        assert!(mock.requests_of(forbidden).is_empty(), "{forbidden}");
    }
    assert!(mock
        .requests_of("get_session_entries")
        .iter()
        .all(|r| r.limit == Some(1)));
}

#[tokio::test]
async fn stale_or_partial_history_and_competing_agent_turns_never_dispatch() {
    let _home = TestHome::new("council-stale");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")] }));
    mock.default_data("get_state", current("s"));
    tail(&mock, last(CARD));
    let rows = sessions().await.unwrap();
    let input = json!({"op":"answer","sessionId":"s","questionId":rows[0]["question"]["id"],"selectedIds":["b"],"text":""});
    let answer = || submit("s", "req", "", Some(&input));
    for (field, changed) in [
        ("id", json!("other")),
        ("runId", json!("r2")),
        ("role", json!("user")),
        ("kind", json!("tool")),
        ("run", json!({"status":"failed"})),
        ("run", Value::Null),
    ] {
        let mut row = last(CARD);
        row[field] = changed;
        tail(&mock, row);
        assert_eq!(answer().await.unwrap_err(), STALE, "{field}");
    }
    tail(&mock, last(&CARD.replace("Evidence.", "Revised evidence.")));
    assert_eq!(answer().await.unwrap_err(), STALE);
    for (field, changed) in [
        ("queuedCount", json!(1)),
        ("queryCount", json!(2)),
        ("pendingApprovals", json!([{"private":"details"}])),
        ("isCompacting", json!(true)),
        ("isStreaming", json!(true)),
        ("model", json!("other/model")),
        ("cwd", json!("changed")),
    ] {
        let mut s = current("s");
        s[field] = changed;
        mock.push_data("get_state", s);
        tail(&mock, last(CARD));
        assert_eq!(answer().await.unwrap_err(), STALE, "{field}");
    }
    mock.push_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"new","sessions":[{"sessionId":"s","status":"present"}]}));
    tail(&mock, last(CARD));
    assert_eq!(answer().await.unwrap_err(), STALE);
    mock.push_data("get_session_entries", json!({"entries":[],"total":10}));
    mock.push_data(
        "get_session_entries",
        json!({"entries":[last(CARD)],"total":11,"nextOffset":10,"hasMore":true}),
    );
    assert_eq!(answer().await.unwrap_err(), STALE);
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn archive_source_and_automation_exclusions_also_apply_to_direct_submit() {
    let home = TestHome::new("council-visibility");
    let mock = mock_agent();
    let workspace = seed_workspace(home.path(), "one");
    let archived = seed_thread(&workspace.id, Some("archived"));
    store::archive_thread(&archived.id).unwrap();
    let foreign = seed_thread(&workspace.id, Some("foreign"));
    store::record_thread_source(&foreign.id, "foreign", "other-db", "gen").unwrap();
    let mut task = summary("task");
    task["firstMessage"] = json!("── future_tasks_run_envelope_v1 ──");
    let mut bot = current("bot");
    bot["createdBy"] = json!("feishu");
    let mut goal = current("worker");
    goal["appendSystemPrompt"] =
        json!("You are an executor working under a deterministic control plane.\nGOAL: example");
    let mut approval = current("approval");
    approval["pendingApprovals"] = json!([{"secret":"do-not-send"}]);
    mock.default_data("list_sessions",json!({"sessions":[task,summary("bot"),summary("worker"),summary("archived"),summary("foreign"),summary("approval")]}));
    for s in [&bot, &goal, &approval] {
        mock.push_state_for_session(s["sessionId"].as_str().unwrap(), Reply::Data(s.to_string()));
    }
    let visible = sessions().await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["status"], "approval");
    assert!(visible[0].get("question").is_none());
    assert!(!visible[0].to_string().contains("do-not-send"));
    mock.push_data("get_state", bot);
    mock.push_data("get_state", goal);
    for id in ["archived", "foreign", "task", "bot", "worker", "missing"] {
        assert_eq!(
            submit(id, "req", "go", None).await.unwrap_err(),
            NOT_FOUND,
            "{id}"
        );
    }
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn lost_ack_only_reconciles_the_exact_run_and_never_replays_a_prompt() {
    let _home = TestHome::new("council-lookup");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_state", current("s"));
    mock.push(
        "prompt",
        Reply::Status(tonic::Code::Unavailable, "sensitive transport detail"),
    );
    assert_eq!(
        submit("s", "req", "ordinary message", None)
            .await
            .unwrap_err(),
        UNKNOWN
    );
    let run = mock.requests_of("prompt")[0].requested_run_id.clone();
    assert_ne!(run, run_key(&source(), "other", "req"));
    assert_ne!(run, run_key(&source(), "s", "other"));
    let mut outcome = current("s");
    outcome["requestedRun"] = json!({"runId":"other","status":"completed"});
    mock.push_run_state(&run, outcome.clone());
    assert_eq!(lookup("s", "req").await.unwrap(), None);
    outcome["requestedRun"] = json!({"runId":run,"status":"failed"});
    mock.push_run_state(&run, outcome);
    assert_eq!(
        lookup("s", "req").await.unwrap().as_deref(),
        Some(run.as_str())
    );
    let mut queued = current("s");
    queued["queuedRuns"] = json!([{"runId":run,"clientRequestId":"different","state":"queued","runSequence":4,"queuePosition":1,"acceptedAt":"now","displayText":"ordinary message"}]);
    mock.push_run_state(&run, queued.clone());
    assert_eq!(lookup("s", "req").await.unwrap(), None);
    queued["queuedRuns"][0]["clientRequestId"] = json!(run);
    mock.push_run_state(&run, queued);
    assert_eq!(lookup("s", "req").await.unwrap(), Some(run));
    assert_eq!(mock.requests_of("prompt").len(), 1);
}

#[tokio::test]
async fn existing_session_must_be_safe_and_the_prompt_ack_must_be_exact() {
    let _home = TestHome::new("council-guards");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_state", current("s"));
    for (field, changed) in [
        ("permissionLevel", json!("all")),
        ("sandboxTier", json!("off")),
        ("sandboxTier", Value::Null),
    ] {
        let mut open = current("s");
        open[field] = changed;
        mock.push_data("get_state", open);
        assert_eq!(
            submit("s", "unsafe", "hello", None).await.unwrap_err(),
            "COUNCIL_PERMISSION"
        );
    }
    let mut fresh = current("s");
    fresh["createdBy"] = json!("council");
    fresh["queryCount"] = json!(0);
    fresh["sourceMeta"] = json!({"initialCwd":"/tmp", "initialModel":"different/model"});
    mock.push_data("get_state", fresh);
    assert_eq!(
        submit("s", "changed", "hello", None).await.unwrap_err(),
        STALE
    );
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("set_permission_level").is_empty());
    assert!(mock.requests_of("set_sandbox_policy").is_empty());
    mock.push_data(
        "prompt",
        json!({"run_id":"other", "run_epoch":0,"accepted_state":"existing"}),
    );
    assert_eq!(
        submit("s", "lost", "hello", None).await.unwrap_err(),
        UNKNOWN
    );
    mock.push(
        "prompt",
        Reply::RejectCode("queue_full", "sensitive detail".into()),
    );
    assert_eq!(
        submit("s", "full", "hello", None).await.unwrap_err(),
        "COUNCIL_REJECTED"
    );
    let expected = run_key(&source(), "s", "queued");
    mock.push_data(
        "prompt",
        json!({"run_id":expected,"run_epoch":0,"accepted_state":"queued"}),
    );
    assert_eq!(
        submit("s", "queued", "hello", None).await.unwrap(),
        expected
    );
    let messages = mock.requests_of("prompt");
    assert_eq!(messages.len(), 3);
    assert!(messages
        .iter()
        .all(|p| p.message == "hello" && p.choice.is_none()));
}

#[tokio::test]
async fn session_scan_is_bounded_and_a_bad_row_cannot_hide_live_work() {
    let _home = TestHome::new("council-limit");
    let mock = mock_agent();
    let mut rows = (0..SESSION_LIMIT + 5)
        .map(|n| summary(&format!("s{n}")))
        .collect::<Vec<_>>();
    let mut live = summary("running");
    live["isStreaming"] = json!(true);
    live["updatedAtMs"] = json!(1);
    rows.push(live);
    mock.push_data("list_sessions", json!({"sessions":rows}));
    let mut active = current("running");
    active["activeRun"] = json!({"runId":"active", "state":"running", "runSequence":7});
    mock.push_state_for_session("running", Reply::Data(active.to_string()));
    mock.reject_default("get_state", "bad row");
    let rows = sessions().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["runId"], "active");
    assert_eq!(rows[0]["status"], "running");
    assert_eq!(mock.requests_of("get_state").len(), SESSION_LIMIT);
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn new_session_is_fresh_exactly_modelled_and_bounded_before_any_prompt() {
    let home = TestHome::new("council-create");
    let mock = mock_agent();
    let cwd = home.path().to_str().unwrap();
    mock.default_data("list_models",json!({"models":[{"provider":"p","id":"p/model","label":"one","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":true,"recommended":false}],"defaultModel":"p/p/model","isScoped":false}));
    assert_eq!(
        create(cwd, "work", Some("p/model")).await.unwrap_err(),
        MODEL
    );
    assert!(mock.requests_of("new_session").is_empty());
    mock.push_data("new_session", json!({"sessionId":"fresh"}));
    let (entered, wait) = tokio::sync::oneshot::channel();
    let (answer, data) = tokio::sync::oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(create(cwd, "work", Some("p/p/model")), async {
        tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        let c = &mock.requests_of("new_session")[0];
        assert!(c.session_id.is_empty() && c.parent_session.is_empty() && !c.ephemeral);
        assert_eq!(c.model_id, "p/p/model");
        assert_eq!(c.name, "work");
        assert_eq!(c.cwd, cwd);
        let mut s = current("fresh");
        s["queryCount"] = json!(0);
        s["createdBy"] = json!("council");
        s["sourceMeta"] = serde_json::from_str(&c.source_meta).unwrap();
        s["permissionLevel"] = json!("all");
        s["sandboxTier"] = Value::Null;
        s["model"] = json!(c.model_id);
        s["cwd"] = json!(cwd);
        answer.send(s).unwrap();
    });
    assert_eq!(result.unwrap(), "fresh");
    assert_eq!(
        mock.requests_of("set_permission_level")[0].level,
        "workspace"
    );
    assert_eq!(
        mock.requests_of("set_sandbox_policy")[0]
            .sandbox_policy
            .as_ref()
            .unwrap()
            .tier,
        "manual"
    );
    mock.push_data("new_session", json!({"sessionId":"preexisting"}));
    mock.push_data("get_state", current("preexisting"));
    assert_eq!(create(cwd, "work", None).await.unwrap_err(), STALE);
    assert_eq!(mock.requests_of("set_permission_level").len(), 1);
    assert!(mock.requests_of("prompt").is_empty());
}
