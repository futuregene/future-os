use super::*;
use crate::test_support::agent::{
    get_state_payload, mock_agent, seed_thread, seed_workspace, MockAgentGuard, Reply, TestHome,
};
use future_agent::rpc::council::ANSWER_V1;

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
        revision: Some(7),
    }
}

fn present(id: &str) -> Value {
    json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":id,"status":"present","revision":7}]})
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

#[tokio::test]
async fn damaged_choice_cannot_be_silently_converted_to_a_finished_worker() {
    let _home = TestHome::new("council-damaged-choice");
    let mock = mock_agent();
    let mut state = current("s");
    state["createdBy"] = "council".into();
    mock.default_data("get_session_presence", present("s"));
    mock.push_typed_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.push_typed_data("get_state", state);
    let damaged = "Choose a format.\n```futureos-choice\ntitle: Which?\noption: digital | Digital\noption: digital_print | Both\n```";
    assert!(crate::council::requires_answer(damaged));
    tail(&mock, last(damaged));
    let rows = sessions().await.unwrap();
    assert_eq!(rows[0]["status"], "waiting");
    assert!(rows[0]["question"].is_null() && rows[0]["submitStamp"].is_null());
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
    mock.default_data("get_session_presence", present("s"));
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
    assert_eq!(sent.busy_policy, ANSWER_V2);
    assert_eq!(sent.entry_id, input["questionId"]);
    assert!(mock
        .requests_of("get_session_presence")
        .iter()
        .all(|p| p.mode == ANSWER_V1));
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
    mock.default_data("get_session_presence", present("s"));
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
        ("permissionLevel", json!("none")),
        ("sandboxTier", json!("sandbox")),
        ("agentInstanceId", json!("other")),
    ] {
        let mut s = current("s");
        s[field] = changed;
        mock.push_data("get_state", s);
        tail(&mock, last(CARD));
        assert_eq!(answer().await.unwrap_err(), STALE, "{field}");
    }
    mock.push_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"new","sessions":[{"sessionId":"s","status":"present","revision":7}]}));
    tail(&mock, last(CARD));
    assert_eq!(answer().await.unwrap_err(), STALE);
    let mut changed = present("s");
    changed["sessions"][0]["revision"] = json!(8);
    mock.push_data("get_session_presence", changed);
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
async fn filing_counts_archived_but_source_and_automation_exclusions_also_apply_to_direct_submit() {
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
    let archived_current = current("archived");
    mock.default_data("list_sessions",json!({"sessions":[task,summary("bot"),summary("worker"),summary("archived"),summary("foreign"),summary("approval")]}));
    for s in [&bot, &goal, &approval, &archived_current] {
        mock.push_state_for_session(s["sessionId"].as_str().unwrap(), Reply::Data(s.to_string()));
    }
    let visible = sessions().await.unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().any(|s| s["id"] == "archived"));
    let approval = visible.iter().find(|s| s["id"] == "approval").unwrap();
    assert_eq!(approval["status"], "approval");
    assert!(approval.get("question").is_none());
    assert!(!approval.to_string().contains("do-not-send"));
    mock.push_data("get_state", bot);
    mock.push_data("get_state", goal);
    for id in ["archived", "foreign", "task", "bot", "worker", "missing"] {
        mock.default_data("get_session_presence", present(id));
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
    mock.default_data("get_session_presence", present("s"));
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
    assert_eq!(lookup("s", "req").await.unwrap(), None);
    assert_eq!(mock.requests_of("prompt").len(), 1);
}

#[tokio::test]
async fn existing_session_must_be_safe_and_the_prompt_ack_must_be_exact() {
    let _home = TestHome::new("council-guards");
    let mock = mock_agent();
    mock.default_data("get_session_presence", present("s"));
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
    for count in [0, 1] {
        fresh["queryCount"] = json!(count);
        mock.push_data("get_state", fresh.clone());
        assert_eq!(
            submit("s", "changed", "hello", None).await.unwrap_err(),
            STALE
        );
    }
    for field in ["isStreaming", "isCompacting", "queuedCount"] {
        let mut busy = current("s");
        busy[field] = if field == "queuedCount" {
            json!(1)
        } else {
            json!(true)
        };
        mock.push_data("get_state", busy);
        assert_eq!(
            submit("s", "busy", "hello", None).await.unwrap_err(),
            "COUNCIL_BUSY"
        );
    }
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
        submit("s", "queued", "hello", None).await.unwrap_err(),
        UNKNOWN
    );
    let messages = mock.requests_of("prompt");
    assert_eq!(messages.len(), 3);
    assert!(messages.iter().all(|p| p.message == "hello"
        && p.choice.is_none()
        && p.busy_policy == SUBMIT_V2
        && !p.entry_id.is_empty()));
}

#[tokio::test]
async fn session_scan_is_bounded_and_a_bad_row_cannot_hide_live_work() {
    let _home = TestHome::new("council-limit");
    let mock = mock_agent();
    let mut rows = (0..catalog::BATCH + 5)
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
    assert_eq!(mock.requests_of("get_state").len(), catalog::BATCH + 1);
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn only_a_fresh_identified_worker_gets_full_access_before_its_first_prompt() {
    let home = TestHome::new("council-create");
    let mock = mock_agent();
    mock.default_data(
        "set_sandbox_policy",
        json!({"tier":"off","effectiveMode":"off","reviewer":"user","sandboxAvailable":false}),
    );
    let cwd = home.path().to_str().unwrap();
    mock.default_data("list_models",json!({"models":[{"provider":"p","id":"p/model","label":"one","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":true,"recommended":false}],"defaultModel":"p/p/model","isScoped":false}));
    assert_eq!(
        create(cwd, "work", Some("p/model"), false)
            .await
            .unwrap_err(),
        MODEL
    );
    assert!(mock.requests_of("new_session").is_empty());
    mock.push_data("new_session", json!({"sessionId":"fresh"}));
    let (entered, wait) = tokio::sync::oneshot::channel();
    let (answer, data) = tokio::sync::oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(create(cwd, "work", Some("p/p/model"), false), async {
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
    assert!(mock.requests_of("set_permission_level").is_empty());
    let marker: Value =
        serde_json::from_str(&mock.requests_of("new_session")[0].source_meta).unwrap();
    assert_eq!(marker["fullAccess"], true);
    assert_eq!(marker["autoSandbox"], false);
    assert_eq!(
        mock.requests_of("set_sandbox_policy")[0]
            .sandbox_policy
            .as_ref()
            .unwrap()
            .tier,
        "off"
    );
    mock.push_data("new_session", json!({"sessionId":"preexisting"}));
    mock.push_data("get_state", current("preexisting"));
    assert_eq!(
        create(cwd, "work", Some("p/p/model"), false)
            .await
            .unwrap_err(),
        STALE
    );
    assert!(mock.requests_of("set_permission_level").is_empty());
    assert_eq!(mock.requests_of("set_sandbox_policy").len(), 1);
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn default_comes_from_the_agent_and_explicit_selection_survives_default_changes() {
    let home = TestHome::new("council-model-lock");
    let mock = mock_agent();
    let cwd = home.path().to_str().unwrap();
    let row = |provider: &str| json!({"provider":provider,"id":"model","label":"one","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":false,"recommended":false});
    let catalog = |default: &str| json!({"models":[row("p"),row("q"),row("codex-cli")],"defaultModel":default,"isScoped":false});
    assert_eq!(create(cwd, "work", None, false).await.unwrap_err(), MODEL);
    assert!(mock.requests_of("list_models").is_empty());
    mock.push_data("list_models", catalog("missing/model"));
    assert_eq!(default_model().await.unwrap_err(), MODEL);
    mock.push_typed_data("list_models", catalog("q/model"));
    let selected = default_model().await.unwrap();
    assert_eq!(selected, "q/model");
    mock.default_data("list_models", catalog("p/model"));
    assert_eq!(
        create(cwd, "work", Some("codex-cli/model"), true)
            .await
            .unwrap_err(),
        "COUNCIL_PERMISSION"
    );
    assert!(mock.requests_of("new_session").is_empty());
    mock.push_data("new_session", json!({"sessionId":"fresh"}));
    let (entered, wait) = tokio::sync::oneshot::channel();
    let (answer, data) = tokio::sync::oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(create(cwd, "work", Some(&selected), true), async {
        tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        let c = &mock.requests_of("new_session")[0];
        assert_eq!(c.model_id, selected);
        let mut s = current("fresh");
        s["queryCount"] = json!(0);
        s["createdBy"] = json!("council");
        s["sourceMeta"] = serde_json::from_str(&c.source_meta).unwrap();
        s["model"] = json!(c.model_id);
        s["cwd"] = json!(cwd);
        answer.send(s).unwrap();
    });
    assert_eq!(result.unwrap(), "fresh");
    assert_eq!(mock.requests_of("set_permission_level")[0].level, "none");
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn tool_free_turns_require_explicit_agent_support_and_never_reconfigure_chat() {
    let _home = TestHome::new("council-read-only");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    mock.default_data("get_state", current("s"));
    let mut cli = current("s");
    cli["model"] = json!("codex-cli/test");
    mock.push_data("get_state", cli);
    assert_eq!(
        submit_checked("s", "cli", "hi", None, None, true, |_| async {
            Ok(Batch::default())
        })
        .await
        .unwrap_err(),
        "COUNCIL_PERMISSION"
    );
    assert!(mock.requests_of("prompt").is_empty());
    mock.push(
        "prompt",
        Reply::RejectCode("invalid_busy_policy", "legacy".into()),
    );
    assert_eq!(
        submit_checked("s", "guarded", "hi", None, None, true, |_| async {
            Ok(Batch::default())
        })
        .await
        .unwrap_err(),
        UNAVAILABLE
    );
    tail(&mock, last(CARD));
    let q = sessions().await.unwrap()[0]["question"]["id"].clone();
    let input = json!({"op":"answer","sessionId":"s","questionId":q,"selectedIds":["a"],"text":""});
    tail(&mock, last(CARD));
    let run = run_key(&source(), "s", "answer");
    mock.push_data(
        "prompt",
        json!({"run_id":run,"run_epoch":1,"accepted_state":"running"}),
    );
    assert_eq!(
        submit_checked(
            "s",
            "answer",
            "",
            Some(&input),
            None,
            true,
            |(parent, _, _, _)| async move {
                assert_eq!(parent.as_deref(), Some("r1"));
                Ok(Batch::default())
            }
        )
        .await
        .unwrap(),
        run
    );
    let mut restricted = current("s");
    restricted["permissionLevel"] = json!("none");
    mock.push_data("get_state", restricted);
    let next = run_key(&source(), "s", "follow-up");
    mock.push_data(
        "prompt",
        json!({"run_id":next,"run_epoch":2,"accepted_state":"running"}),
    );
    assert_eq!(submit("s", "follow-up", "more", None).await.unwrap(), next);
    let prompts = mock.requests_of("prompt");
    assert_eq!(prompts.len(), 3);
    assert!(prompts.iter().all(|p| p.busy_policy == READ_ONLY_V2));
    assert_eq!(prompts[1].entry_id, q);
    assert!(prompts[1].choice.is_some());
    for command in [
        "set_permission_level",
        "set_tools",
        "disable_tools",
        "set_model",
    ] {
        assert!(mock.requests_of(command).is_empty(), "{command}");
    }
}

#[tokio::test]
async fn no_unconditional_fallback_on_legacy_agent_or_admission_refusal() {
    let _home = TestHome::new("council-version");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_state", current("s"));
    // A peer without revision support is read-only, even if the reply is a card.
    tail(&mock, last(CARD));
    assert!(sessions().await.unwrap()[0].get("question").is_none());
    assert_eq!(
        submit("s", "legacy", "go", None).await.unwrap_err(),
        UNAVAILABLE
    );
    assert!(mock.requests_of("prompt").is_empty());
    mock.default_data("get_session_presence", present("s"));
    tail(&mock, last(CARD));
    let q = sessions().await.unwrap()[0]["question"]["id"].clone();
    let input = json!({"op":"answer","sessionId":"s","questionId":q,"selectedIds":["a"],"text":""});
    for (code, expected) in [
        ("invalid_busy_policy", UNAVAILABLE),
        ("council_stale", STALE),
    ] {
        tail(&mock, last(CARD));
        mock.push("prompt", Reply::RejectCode(code, "not public".into()));
        assert_eq!(
            submit("s", code, "", Some(&input)).await.unwrap_err(),
            expected
        );
    }
    tail(&mock, last(CARD));
    mock.push_data(
        "prompt",
        json!({"run_id":run_key(&source(),"s","queued"), "run_epoch":0,"accepted_state":"queued"}),
    );
    assert_eq!(
        submit("s", "queued", "", Some(&input)).await.unwrap_err(),
        UNKNOWN
    );
    let sent = mock.requests_of("prompt");
    assert_eq!(sent.len(), 3);
    assert!(sent
        .iter()
        .all(|p| p.busy_policy == ANSWER_V2 && p.entry_id == q));
}

#[tokio::test]
async fn active_and_tracked_sessions_have_independent_bounded_pages() {
    let _home = TestHome::new("council-paged");
    let mock = mock_agent();
    let mut rows = Vec::new();
    let mut tracked = Vec::new();
    for n in 0..(catalog::BATCH * 2 + 1) {
        let id = format!("active-{n}");
        let mut live = summary(&id);
        live["isStreaming"] = json!(true);
        rows.push(live);
        let id = format!("old-{n}");
        let mut old = summary(&id);
        old["updatedAtMs"] = json!(1);
        rows.push(old);
        tracked.push(id);
    }
    for row in &rows {
        let id = row["id"].as_str().unwrap();
        let mut state = current(id);
        if row["isStreaming"] == true {
            state["isStreaming"] = json!(true);
        } else {
            state["pendingApprovals"] = json!([{}]);
        }
        mock.push_state_for_session(id, Reply::Data(state.to_string()));
    }
    // Even a tracked active row beyond the first tracked page must use the
    // active budget. Otherwise older idle project work can hide a live run.
    tracked.push("active-0".into());
    mock.default_data("list_sessions", json!({"sessions":rows}));
    let first = sessions_for(&tracked).await.unwrap();
    assert!(first.iter().any(|s| s["id"] == "active-0"));
    assert_eq!(first.len(), catalog::BATCH * 4);
    assert!(first
        .iter()
        .any(|s| s["id"] == "active-40" && s["status"] == "running"));
    assert!(first
        .iter()
        .any(|s| s["id"] == "old-40" && s["status"] == "approval"));
    let second = sessions_page(&tracked, 1).await.unwrap();
    assert_eq!(second.len(), 2);
    assert_eq!(second[0]["id"], "old-64");
    assert_eq!(second[1]["id"], "active-64");
    assert!(mock
        .requests_of("get_session_presence")
        .iter()
        .all(|p| p.session_ids.len() <= catalog::BATCH));
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[test]
fn only_terminal_options_survive_earlier_tags_and_malformed_rows() {
    let old =
        "<futureos-choice>\ntitle: Earlier\noption: a | Old\noption: d | Other\n</futureos-choice>";
    let text = format!("{old}\n\n{CARD}").replace(
        "option: c | 丙",
        "option: a | Wrong\noption: BAD | Invalid\noption: c | 丙\noption: d | ",
    );
    let card = choice::parse(&text, "q".into()).unwrap();
    let (message, sent) = card
        .answer(&json!({"questionId":"q","selectedIds":["a","c"]}), "")
        .unwrap();
    assert_eq!(message, "[哪些？ → 甲、丙]");
    assert_eq!(sent.options.len(), 3);
    assert_eq!(sent.options[1].label, "乙");
}

#[test]
fn ambiguous_estimates_keep_the_native_answer_available() {
    let estimate = "```futureos-estimate\n{\"version\":1,\"source\":\"quote\",\"quantity\":\"units\",\"unit\":\"USD\",\"levels\":[1,2],\"rows\":[{\"id\":\"a\",\"fixed\":1,\"each\":2},{\"id\":\"b\",\"fixed\":2,\"each\":1}]}\n```";
    let question = "```futureos-choice\ntitle: Plan?\noption: a | A\noption: b | B\n```";
    let parse = |prefix: &str| choice::parse(&format!("{prefix}\n{question}"), "q".into()).unwrap();
    assert_eq!(json!(parse(estimate))["brief"]["kind"], "estimate-v1");
    for prefix in [
        format!("{estimate}\n{estimate}"),
        estimate.replace("\n{", &format!("\n{}{{", " ".repeat(2048))),
    ] {
        let card = parse(&prefix);
        assert!(json!(card).get("brief").is_none());
        assert_eq!(
            card.answer(&json!({"questionId":"q","selectedIds":["b"]}), "")
                .unwrap()
                .0,
            "[Plan? → B]"
        );
    }
}

#[tokio::test]
async fn discovery_requires_complete_unambiguous_presence_from_one_generation() {
    let _home = TestHome::new("council-presence");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    let row = present("s")["sessions"][0].clone();
    for rows in [
        json!([]),
        json!([row, row]),
        json!([{"sessionId":"other","status":"present"}]),
        json!([{"sessionId":"s","status":"restoring"}]),
    ] {
        let mut reply = present("s");
        reply["sessions"] = rows;
        mock.push_data("get_session_presence", reply);
        assert_eq!(discover(&[], 0).await.unwrap_err(), UNAVAILABLE);
    }
    let ids = (0..=catalog::BATCH)
        .map(|n| format!("tracked-{n}"))
        .collect::<Vec<_>>();
    let rows = ids.iter().map(|id| summary(id)).collect::<Vec<_>>();
    mock.push_data("list_sessions", json!({"sessions":rows}));
    let mut first = present(&ids[0]);
    first["sessions"] = ids[..catalog::BATCH]
        .iter()
        .map(|id| json!({"sessionId":id,"status":"present","revision":7}))
        .collect();
    let mut restored = present(&ids[catalog::BATCH]);
    restored["restoreGeneration"] = json!("restored");
    mock.push_data("get_session_presence", first);
    mock.push_data("get_session_presence", restored);
    assert_eq!(discover(&ids, 0).await.unwrap_err(), STALE);
    assert!(mock.requests_of("get_state").is_empty());
}

#[tokio::test]
async fn discovery_distinguishes_absence_disappearance_and_failed_reads() {
    let _home = TestHome::new("council-discovery");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    for status in ["missing", "deleted", "import_failed"] {
        let mut response = present("s");
        response["sessions"][0]["status"] = json!(status);
        mock.push_data("get_session_presence", response);
        assert_eq!(discover(&[], 0).await.unwrap(), (vec![], true));
    }
    assert!(mock.requests_of("get_state").is_empty());
    // A deletion between presence and state is not a transport outage.
    mock.push(
        "get_state",
        Reply::RejectCode(
            future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
            "gone".into(),
        ),
    );
    assert!(sessions().await.unwrap().is_empty());
    mock.push_data("get_state", current("other"));
    assert_eq!(sessions().await.unwrap_err(), STALE);
    mock.push(
        "get_state",
        Reply::Status(tonic::Code::Unavailable, "private"),
    );
    assert_eq!(sessions().await.unwrap_err(), UNAVAILABLE);
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn workspace_archive_and_pending_deletion_override_a_live_agent_mirror() {
    let home = TestHome::new("council-mirror");
    let mock = mock_agent();
    let workspace = seed_workspace(home.path(), "project");
    let thread = seed_thread(&workspace.id, Some("s"));
    let source = source();
    store::record_thread_source(&thread.id, "s", &source.database, &source.generation).unwrap();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    let mut waiting = current("s");
    waiting["queuedCount"] = json!(1);
    mock.default_data("get_state", waiting);
    assert_eq!(sessions().await.unwrap()[0]["status"], "waiting");
    store::archive_workspace(&workspace.id, &[]).unwrap();
    let archived = sessions().await.unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0]["id"], "s");
    assert_eq!(
        submit("s", "archived", "go", None).await.unwrap_err(),
        NOT_FOUND
    );
    store::restore_workspace(&workspace.id).unwrap();
    assert_eq!(sessions().await.unwrap()[0]["id"], "s");
    store::delete_thread(&thread.id).unwrap();
    assert!(store::is_agent_session_tombstoned("s").unwrap());
    assert!(sessions().await.unwrap().is_empty());
    assert_eq!(
        submit("s", "deleted", "go", None).await.unwrap_err(),
        NOT_FOUND
    );
    assert_eq!(mock.requests_of("get_state").len(), 3);
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn interrupted_and_unjournaled_sessions_never_reuse_a_previous_decision() {
    let _home = TestHome::new("council-journal");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    let mut interrupted = current("s");
    interrupted["interruptedRun"] = json!({"runId":"lost","state":"interrupted","runSequence":2});
    mock.push_typed_data("get_state", interrupted);
    let rows = sessions().await.unwrap();
    assert_eq!(rows[0]["runId"], "lost");
    assert_eq!(rows[0]["status"], "failed");
    assert!(rows[0].get("question").is_none());
    let mut broken = current("s");
    broken["eventJournalError"] = json!("private storage path");
    mock.default_data("get_state", broken);
    let (rows, partial) = discover(&[], 0).await.unwrap();
    assert!(partial);
    assert_eq!(rows[0]["status"], "unknown");
    assert!(!rows[0].to_string().contains("private storage"));
    assert_eq!(
        submit("s", "blocked", "go", None).await.unwrap_err(),
        UNAVAILABLE
    );
    assert!(mock.requests_of("get_session_entries").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn empty_incomplete_and_nonterminal_tails_are_not_answerable() {
    let _home = TestHome::new("council-tails");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    mock.default_data("get_state", current("s"));
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
    let (empty, partial) = discover(&[], 0).await.unwrap();
    assert!(!partial);
    assert_eq!(empty[0]["status"], "idle");
    assert_eq!(mock.requests_of("get_session_entries").len(), 1);
    mock.push(
        "get_session_entries",
        Reply::Reject("history unavailable".into()),
    );
    let (unreadable, partial) = discover(&[], 0).await.unwrap();
    assert!(partial);
    assert_eq!(unreadable[0]["status"], "unknown");
    assert!(unreadable[0].get("question").is_none());
    for (kind, status) in [("session_info", "idle"), ("user", "unknown")] {
        tail(
            &mock,
            json!({"id":"e","kind":kind,"role":"user","createdAtMs":123,"blocks":[{"kind":"text","text":CARD}]}),
        );
        let (rows, partial) = discover(&[], 0).await.unwrap();
        assert_eq!(rows[0]["status"], status);
        assert_eq!(partial, status == "unknown");
        assert!(rows[0].get("summary").is_none());
        assert!(rows[0].get("question").is_none());
    }
    for status in ["failed", "interrupted", "cancelled"] {
        let mut row = last(CARD);
        row["run"]["status"] = json!(status);
        tail(&mock, row);
        let rows = sessions().await.unwrap();
        assert_eq!(rows[0]["status"], "failed");
        assert_eq!(rows[0]["runId"], "r1");
        assert!(rows[0].get("question").is_none());
    }
    // A queued prompt withdrawn before it ran is a settled session, not one
    // whose state is unknown (which would mark the whole catalogue partial).
    tail(
        &mock,
        json!({"id":"e","kind":"user","role":"user","runId":"r1","run":{"status":"withdrawn"},"createdAtMs":123,"blocks":[{"kind":"text","text":"queued"}]}),
    );
    let (rows, partial) = discover(&[], 0).await.unwrap();
    assert_eq!(rows[0]["status"], "idle");
    assert!(!partial);
    assert!(rows[0].get("question").is_none());
    for field in ["id", "runId"] {
        let mut row = last(CARD);
        row[field] = json!("invalid\nkey");
        tail(&mock, row);
        let rows = sessions().await.unwrap();
        assert_eq!(rows[0]["status"], "completed");
        assert!(rows[0].get("question").is_none(), "{field}");
    }
}

#[tokio::test]
async fn a_trailing_compaction_bookmark_does_not_hide_the_session_state() {
    let _home = TestHome::new("council-compaction-tail");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    mock.default_data("get_state", current("s"));
    // Probe, then the compaction bookmark at the tail, then the failed turn
    // above it. The bookmark itself has no run outcome.
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[],"total":10,"nextOffset":10,"hasMore":false}),
    );
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[{"id":"cp","kind":"compaction","role":"system","createdAtMs":123,"blocks":[]}],"total":10,"nextOffset":10,"hasMore":false}),
    );
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[{"id":"u","kind":"user","role":"user","runId":"r1","run":{"status":"failed"},"createdAtMs":122,"blocks":[{"kind":"text","text":"question"}]}],"total":10,"nextOffset":9,"hasMore":true}),
    );
    let (rows, partial) = discover(&[], 0).await.unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["runId"], "r1");
    assert!(!partial);
    // A history made of a lone bookmark is still a readable, idle session.
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[],"total":1,"nextOffset":1,"hasMore":false}),
    );
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[{"id":"cp","kind":"compaction","role":"system","createdAtMs":123,"blocks":[]}],"total":1,"nextOffset":1,"hasMore":false}),
    );
    let (rows, partial) = discover(&[], 0).await.unwrap();
    assert_eq!(rows[0]["status"], "idle");
    assert!(!partial);
}

#[test]
fn redundant_tag_closer_and_quoted_fragment_cannot_inflate_the_final_choice() {
    // The Agent tolerates a stray fence after a closing tag. With another
    // bare fence opening a quoted example, a reader can mistake the example's
    // unfinished tilde block for the actual card. Never offer a merged list.
    let text = "<futureos-choice>\noption: old | Old\noption: new | New\n</futureos-choice>\n```\n\nExample:\n```\n~~~futureos-choice\noption: a | Alpha\noption: b | Beta\noption: c | Gamma\noption: d | Delta\noption: e | Epsilon\n```\n\nDecide now:\n~~~futureos-choice\noption: yes | Yes\noption: no | No\n~~~";
    for text in [text.to_owned(), text.replace("option: e | Epsilon\n", "")] {
        assert!(future_agent::prompt::reply_offers_choice(&text));
        let card = choice::parse(&text, "q".into()).expect("project the real final question");
        let (_, answer) = card
            .answer(&json!({"questionId":"q","selectedIds":["yes"]}), "")
            .unwrap();
        assert_eq!(
            answer
                .options
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["yes", "no"]
        );
    }
}

#[tokio::test]
async fn invalid_targets_and_mismatched_answer_envelopes_fail_before_discovery() {
    let home = TestHome::new("council-inputs");
    let mock = mock_agent();
    assert_eq!(lookup("s", " ").await.unwrap_err(), INVALID);
    assert_eq!(lookup("bad\nid", "request").await.unwrap_err(), INVALID);
    assert_eq!(
        create("relative", "work", Some("p/m"), false)
            .await
            .unwrap_err(),
        INVALID
    );
    assert_eq!(
        create(home.path().to_str().unwrap(), "work", Some(" p/m"), false)
            .await
            .unwrap_err(),
        INVALID
    );
    for text in [" \t", "broken\0input", &"x".repeat(256 * 1024 + 1)] {
        assert_eq!(
            submit("s", "request", text, None).await.unwrap_err(),
            INVALID
        );
    }
    for (field, value) in [
        ("op", "submit"),
        ("sessionId", "other"),
        ("requestId", "replay"),
        ("text", "different"),
    ] {
        let mut input = json!({"op":"answer","sessionId":"s","requestId":"request","text":"note","questionId":"q","selectedIds":["a"]});
        input[field] = json!(value);
        assert_eq!(
            submit("s", "request", "note", Some(&input))
                .await
                .unwrap_err(),
            INVALID,
            "{field}"
        );
    }
    for op in [
        "list_models",
        "list_sessions",
        "get_session_presence",
        "new_session",
        "prompt",
    ] {
        assert!(mock.requests_of(op).is_empty(), "{op}");
    }
}

#[tokio::test]
async fn moved_workspace_and_final_scope_revocation_stop_dispatch() {
    let _home = TestHome::new("council-revalidate");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    let mut state = current("s");
    state["createdBy"] = json!("council");
    state["sourceMeta"] = json!({"initialModel":state["model"], "initialCwd":state["cwd"]});
    let mut moved = state.clone();
    moved["cwd"] = json!("/other");
    mock.push_data("get_state", moved);
    assert_eq!(submit("s", "moved", "go", None).await.unwrap_err(), STALE);
    mock.default_data("get_state", state);
    tail(&mock, last(CARD));
    let q = sessions().await.unwrap()[0]["question"]["id"].clone();
    let answer =
        json!({"op":"answer","sessionId":"s","text":"","questionId":q,"selectedIds":["a"]});
    tail(&mock, last(CARD));
    let result = submit_checked(
        "s",
        "revoked",
        "",
        Some(&answer),
        None,
        true,
        |(parent, _, _, _)| async move {
            assert_eq!(parent.as_deref(), Some("r1"));
            Err("COUNCIL_CONFLICT".into())
        },
    )
    .await;
    assert_eq!(result.unwrap_err(), "COUNCIL_CONFLICT");
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn unclassified_admission_failure_and_deleted_source_do_not_trigger_a_retry() {
    let _home = TestHome::new("council-ambiguous");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summary("s")]}));
    mock.default_data("get_session_presence", present("s"));
    mock.default_data("get_state", current("s"));
    mock.push(
        "prompt",
        Reply::RejectCode("scheduler_error", "private detail".into()),
    );
    assert_eq!(submit("s", "req", "go", None).await.unwrap_err(), UNKNOWN);
    let mut deleted = present("s");
    deleted["sessions"][0]["status"] = json!("deleted");
    mock.push_data("get_session_presence", deleted);
    assert_eq!(lookup("s", "req").await.unwrap_err(), NOT_FOUND);
    assert_eq!(mock.requests_of("get_state").len(), 1);
    assert_eq!(mock.requests_of("prompt").len(), 1);
}

#[tokio::test]
async fn creation_respects_disabled_tools_and_cards_but_opens_new_execution_workers() {
    let home = TestHome::new("council-create-policy");
    let mock = mock_agent();
    let cwd = home.path().to_str().unwrap();
    store::update_app_settings(store::UpdateAppSettingsInput {
        choice_cards: Some(false),
        ..Default::default()
    })
    .unwrap();
    mock.default_data("list_models", json!({"models":[{"provider":"p","id":"model","label":"one","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":true,"recommended":false}],"defaultModel":"p/model","isScoped":false}));
    mock.default_data(
        "set_sandbox_policy",
        json!({"tier":"off","effectiveMode":"off","reviewer":"user","sandboxAvailable":false}),
    );
    for (level, read_only) in [
        ("workspace", false),
        ("none", false),
        ("none", true),
        ("unsupported", false),
    ] {
        let id = format!("fresh-{level}-{read_only}");
        mock.push_data("new_session", json!({"sessionId":id}));
        let (entered, wait) = tokio::sync::oneshot::channel();
        let (answer, data) = tokio::sync::oneshot::channel();
        mock.push("get_state", Reply::Deferred { entered, data });
        let (result, ()) = tokio::join!(create(cwd, "work", Some("p/model"), read_only), async {
            tokio::time::timeout(std::time::Duration::from_secs(5), wait)
                .await
                .unwrap()
                .unwrap();
            let command = mock.requests_of("new_session").pop().unwrap();
            let mut state = current(&id);
            state["createdBy"] = json!("council");
            state["queryCount"] = json!(0);
            state["sourceMeta"] = serde_json::from_str(&command.source_meta).unwrap();
            state["permissionLevel"] = json!(level);
            state["model"] = json!(command.model_id);
            state["cwd"] = json!(cwd);
            answer.send(state).unwrap();
        });
        if level == "unsupported" {
            assert_eq!(result.unwrap_err(), "COUNCIL_PERMISSION");
        } else {
            assert_eq!(result.unwrap(), id);
        }
    }
    let policies = mock.requests_of("set_sandbox_policy");
    assert_eq!(policies.len(), 3);
    for p in policies {
        let policy = p.sandbox_policy.unwrap();
        assert_eq!(
            policy.tier,
            if p.session_id.contains("workspace") {
                "off"
            } else {
                "sandbox"
            }
        );
        assert_eq!(policy.reviewer, "user");
    }
    let levels = mock.requests_of("set_permission_level");
    assert_eq!(levels.len(), 1);
    assert_eq!(levels[0].session_id, "fresh-workspace-false");
    assert_eq!(levels[0].level, "all");
    for op in ["set_choice_cards", "prompt"] {
        assert!(mock.requests_of(op).is_empty(), "{op}");
    }
}

#[tokio::test]
async fn wrong_or_unconfirmed_full_access_mode_is_not_treated_as_initialized() {
    let _home = TestHome::new("council-sandbox-fallback");
    let mock = mock_agent();
    let mut agent = client().await.unwrap();
    for (key, value) in [
        ("effectiveMode", json!("auto")),
        ("tier", json!("manual")),
        ("reviewer", json!("model")),
        ("effectiveMode", Value::Null),
    ] {
        let mut effective =
            json!({"tier":"off","effectiveMode":"off","reviewer":"user","sandboxAvailable":false});
        effective[key] = value;
        mock.push_data("set_sandbox_policy", effective);
        assert_eq!(
            initialize_sandbox(&mut agent, "s", true).await.unwrap_err(),
            "COUNCIL_PERMISSION"
        );
    }
    mock.reject_default("set_sandbox_policy", "unavailable");
    assert_eq!(
        initialize_sandbox(&mut agent, "s", true).await.unwrap_err(),
        "COUNCIL_PERMISSION"
    );
    assert!(mock.requests_of("prompt").is_empty());
}
