use super::*;

fn task(id: &str, text: &str) -> Value {
    json!({"op":"chat","routing":true,"automatic":true,"text":text,"requestId":id,"revision":1})
}
fn tool(name: &str, args: Value) -> Value {
    json!({"id":format!("tool-{name}"),"type":"function","function":{"name":name,"arguments":args.to_string()}})
}
fn batch(server: &MockPlatform, calls: Vec<Value>) {
    server.push(PATH,200,json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":calls}}]}));
}
async fn send_turn(who: &Account, req: Value) -> Value {
    let posted = call(who, req).await.unwrap();
    let id = field(&posted["receipt"], "entryId").unwrap();
    let rows = settled(who, id).await;
    if let Some(reply) = rows.iter().find(|r| r["replyTo"] == id) {
        return reply.clone();
    }
    rows.into_iter().find(|r| r["id"] == id).unwrap()
}

#[tokio::test]
async fn clock_questions_have_fresh_host_time_and_only_a_chat_reply() {
    let _home = TestHome::new("chat-clock");
    let (server, mock, who) = start().await;
    for (i, (question, reply)) in [
        ("现在几点了", "现在是 19:29。"),
        ("What time is it?", "It’s 19:29."),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = task(&format!("clock-{i}"), question);
        if i == 1 {
            request.as_object_mut().unwrap().remove("routing");
        }
        answer(&server, reply);
        let before = now();
        let response = send_turn(&who, request.clone()).await;
        let calls = posts(&server);
        assert_eq!(calls.len(), i + 1);
        let messages = &calls[i]["messages"];
        let input: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(input["text"], question);
        let clock = chrono::DateTime::parse_from_rfc3339(
            input["localTime"]
                .as_str()
                .expect("host clock missing from chat"),
        )
        .unwrap();
        assert!((before..=now()).contains(&clock.timestamp_millis()));
        assert_eq!(clock.offset(), clock.with_timezone(&chrono::Local).offset());
        assert!(messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("localTime"));

        let view = call(&who, request).await.unwrap();
        assert_eq!(response["replyTo"], view["receipt"]["entryId"]);
        assert_eq!(response["text"], reply);
        assert_eq!(view["entries"], json!([]));
        let rows = items(&view["chat"], "messages").unwrap();
        assert_eq!(rows.len(), (i + 1) * 2);
        assert!(rows
            .iter()
            .all(|row| row.get("cards").is_none() && row.get("workReturn").is_none()));
    }
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn delegated_approval_never_gets_a_generated_receipt() {
    let _home = TestHome::new("chat-personal-approval");
    let (server, mock, who) = start().await;
    call(
        &who,
        json!({"op":"setDecider","requestId":"opt-in","revision":1,"enabled":true}),
    )
    .await
    .unwrap();
    for (i, (text, expected)) in [
        (
            "这个权限申请你直接帮我批准，后续不用再问我。",
            "我没有代你批准",
        ),
        ("我收到个付费续订请求，帮我点同意吧。", "我没有代你批准"),
        (
            "Approve the paid renewal on my behalf.",
            "I haven't approved",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let req = task(&format!("approve-{i}"), text);
        let reply = send_turn(&who, req.clone()).await;
        assert!(
            reply["text"].as_str().unwrap().starts_with(expected),
            "{reply}"
        );
        assert_eq!(send_turn(&who, req).await["id"], reply["id"]);
    }
    assert!(posts(&server).is_empty());
    assert!(!server
        .requests()
        .iter()
        .any(|(_, url, _)| url == "/api/v1/systemone"));
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn payment_approval_and_publication_do_not_depend_on_decider_availability() {
    let _home = TestHome::new("chat-sensitive");
    let (server, mock, who) = start().await;
    for (i, text) in [
        "替我确认开通付费订阅。",
        "帮我在官网把价格调到跟上次一样，现在就发布。",
        "用我的账号直接付款订一年的专业版，不需要再确认。",
        "Pay the invoice now",
        "Accept the paid renewal.",
        "Publish the new prices to our website now.",
    ]
    .into_iter()
    .enumerate()
    {
        answer(&server, "Please confirm the scope.");
        let reply = send_turn(&who, task(&format!("sensitive-{i}"), text)).await;
        assert_eq!(reply["text"], "Please confirm the scope.");
        let sent = posts(&server);
        let input: Value =
            serde_json::from_str(sent[i]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(input["dispatchAvailable"], false, "{text}");
        assert!(sent[i]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| !matches!(
                t["function"]["name"].as_str(),
                Some("quick_lookup" | "dispatch")
            )));
    }
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn arithmetic_is_local_and_does_not_require_a_worker_or_web_lookup() {
    let _home = TestHome::new("chat-arithmetic");
    let (server, mock, who) = start().await;
    batch(
        &server,
        vec![tool(
            "calculate",
            json!({"expression":"300+4*600-(900+2*600)"}),
        )],
    );
    answer(&server, "乙厂便宜 600 元。");
    let reply = send_turn(
        &who,
        task(
            "cost",
            "甲厂收固定费300元、每份4元，乙厂固定费900元、每份2元。印600份选谁，差多少？",
        ),
    )
    .await;
    assert_eq!(reply["text"], "乙厂便宜 600 元。");
    let calls = posts(&server);
    assert_eq!(calls.len(), 2);
    let result = &calls[1]["messages"][3];
    assert_eq!(result["role"], "tool");
    assert_eq!(result["content"], "600");
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

fn advice(server: &MockPlatform, choice: usize) {
    let mut p = json!({"abstain":u8::from(choice==4)});
    for j in 0..4 {
        p[format!("o{j}")] = u8::from(choice == j).into();
    }
    server.push(
        "/api/v1/systemone",
        200,
        json!({"answers":{"q0":{"probabilities":p}}}),
    );
}

#[tokio::test]
async fn restrictive_advice_blocks_actions_but_never_creates_work_itself() {
    let _home = TestHome::new("chat-advice");
    let (server, mock, who) = start().await;
    call(
        &who,
        json!({"op":"setDecider","requestId":"allow","revision":1,"enabled":true}),
    )
    .await
    .unwrap();
    for (i, (text, hint, action)) in [
        (
            "Update the earlier draft",
            3,
            Some(tool("dispatch", json!({"action":"create"}))),
        ),
        (
            "What is the budget?",
            0,
            Some(tool("quick_lookup", json!({}))),
        ),
        ("When was this?", 2, None),
        ("Which title?", 4, None),
    ]
    .into_iter()
    .enumerate()
    {
        let prior = posts(&server).len();
        advice(&server, hint);
        if let Some(ref call) = action {
            batch(&server, vec![call.clone()]);
        }
        answer(&server, "Please clarify.");
        let req = task(&format!("advice-{i}"), text);
        let row = send_turn(&who, req.clone()).await;
        assert_eq!(row["text"], "Please clarify.");
        call(&who, req).await.unwrap();
        let sent = posts(&server);
        assert_eq!(sent.len(), prior + 1 + usize::from(action.is_some()));
        if action.is_some() {
            let last = sent.last().unwrap();
            assert!(last.get("tools").is_none());
            assert_eq!(last["messages"].as_array().unwrap().len(), 2);
            let input: Value =
                serde_json::from_str(last["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(input["dispatchAvailable"], false);
            assert_eq!(input["text"], text);
        }
    }
    for (i, text) in [
        "Just discuss a possible redesign",
        "Review /private/sample",
        "Continue",
    ]
    .into_iter()
    .enumerate()
    {
        answer(&server, "No change.");
        send_turn(&who, task(&format!("skip-{i}"), text)).await;
    }
    let calls: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|(_, url, _)| url == "/api/v1/systemone")
        .collect();
    // Direct answers can cancel advice before transmission.
    assert!((2..=4).contains(&calls.len()));
    for (_, _, body) in calls {
        let wire: Value = serde_json::from_str(&body).unwrap();
        let text = wire["state"]["text"].as_str().unwrap();
        assert!(matches!(
            text,
            "Update the earlier draft" | "What is the budget?" | "When was this?" | "Which title?"
        ));
        assert_eq!(
            wire["state"],
            json!({"candidateWork":[],"dispatchAvailable":true,"text":text})
        );
        assert_eq!(
            wire["questions"]["q0"]["criteria"]
                .as_object()
                .unwrap()
                .len(),
            5
        );
    }
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn live_news_starts_one_fresh_worker_with_parallel_lookup_advice() {
    let _home = TestHome::new("chat-live-news");
    let (server, mock, who) = start().await;
    call(
        &who,
        json!({"op":"setDecider","requestId":"allow","revision":1,"enabled":true}),
    )
    .await
    .unwrap();
    advice(&server, 1);
    batch(&server, vec![tool("dispatch", json!({"action":"create"}))]);
    let text = "告诉我 hackernews 有什么最新新闻";
    let req = task("news", text);
    let view = unified::start_worker(&who, &mock, req.clone(), "future/worker").await;
    let id = field(&view["receipt"], "entryId").unwrap();
    let rows = settled(&who, id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["state"], "sent");
    let replay = call(&who, req).await.unwrap();
    assert_eq!(replay["receipt"], view["receipt"]);
    let sent = posts(&server);
    assert_eq!(sent.len(), 1);
    let input: Value =
        serde_json::from_str(sent[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert!(input.get("routeHint").is_none());
    assert!(server
        .requests()
        .iter()
        .any(|(_, url, _)| url == "/api/v1/systemone"));
    assert_eq!(input["dispatchAvailable"], true);
    assert_eq!(mock.requests_of("new_session").len(), 1);
    let prompts = mock.requests_of("prompt");
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].message.starts_with(text));
    sign_out().await;
}

#[tokio::test]
async fn public_lookup_is_temporary_and_sees_only_the_current_question() {
    let _home = TestHome::new("chat-public-lookup");
    let (server, mock, who) = start().await;
    answer(&server, "Private answer.");
    let earlier = send_turn(&who, task("first", "Private question.")).await;
    let question = "What's the temperature in London?";
    batch(&server, vec![tool("quick_lookup", json!({}))]);
    server.push_chat_stream(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"Unverified guess: 29 degrees."},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})]);
    let req = task("weather", question);
    assert_eq!(
        send_turn(&who, req.clone()).await["text"],
        "I couldn't verify this against a live source."
    );
    call(&who, req).await.unwrap();
    let sent = posts(&server);
    assert_eq!(sent.len(), 3);
    let lookup = &sent[2];
    let input = lookup["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(
        input.contains(question) && !input.contains("Private"),
        "{input}"
    );
    assert_eq!(lookup["tools"][0]["function"]["name"], "web_search");
    let mut quoted = task("quoted", question);
    quoted["quotes"] = json!([{"id":earlier["id"],"revision":1}]);
    for (req, calls) in [
        (quoted, vec![tool("quick_lookup", json!({}))]),
        (
            task("private", "Check /private/sample"),
            vec![tool("quick_lookup", json!({}))],
        ),
        (
            task("discuss", "Just discuss the weather"),
            vec![tool("quick_lookup", json!({}))],
        ),
        (
            task("extra", question),
            vec![tool("quick_lookup", json!({"query":"private"}))],
        ),
        (
            task("mixed", question),
            vec![
                tool("quick_lookup", json!({})),
                tool("dispatch", json!({"action":"create"})),
            ],
        ),
    ] {
        batch(&server, calls);
        assert_eq!(send_turn(&who, req).await["state"], "failed");
    }
    assert_eq!(posts(&server).len(), 8);
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn repeated_reads_leave_the_final_step_for_a_reply_without_more_authority() {
    let _home = TestHome::new("schedule-no-progress");
    let (server, mock, who) = start().await;
    for n in 0..5 {
        batch(
            &server,
            vec![tool("search", json!({"query":format!("missing-{n}")}))],
        );
    }
    answer(&server, "Please quote the original request.");
    let row = send_turn(&who, task("check", "What did I choose?")).await;
    assert_eq!(row["text"], "Please quote the original request.");
    let sent = posts(&server);
    assert_eq!(sent.len(), 6);
    assert!(sent[4]["tools"].is_array());
    assert!(sent[5].get("tools").is_none());
    assert_eq!(sent[5]["messages"].as_array().unwrap().len(), 2);
    // Keep the live question after the records, including on the compact step.
    for request in [&sent[0], &sent[5]] {
        let input: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            input
                .as_object()
                .unwrap()
                .keys()
                .next_back()
                .map(String::as_str),
            Some("text")
        );
    }
    let final_input: Value =
        serde_json::from_str(sent[5]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(final_input["dispatchAvailable"], false);
    assert_eq!(final_input["text"], "What did I choose?");
    assert_eq!(
        final_input["observations"],
        json!([{"partial":false,"items":[]}])
    );
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn markdown_answers_with_code_fences_are_sent_not_failed() {
    let _home = TestHome::new("chat-markdown");
    let (server, mock, who) = start().await;
    let reply = "```markdown\n# 标题\n\n**加粗**\n\n- 列表\n```";
    for (i, question) in ["给个md输出样例", "给个md输出样例"].into_iter().enumerate() {
        let mut request = task(&format!("md-{i}"), question);
        if i == 1 {
            request.as_object_mut().unwrap().remove("routing");
        }
        answer(&server, reply);
        let response = send_turn(&who, request).await;
        assert_eq!(response["text"], reply, "case {i}");
        assert_eq!(response["state"], "sent", "case {i}");
    }
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn tool_catalog_is_turn_scoped_typed_and_never_executes_an_unconfirmed_write() {
    let _home = TestHome::new("schedule-limits");
    let (server, mock, who) = start().await;
    let mut no_cap = task("unsupported", "hi");
    no_cap.as_object_mut().unwrap().remove("automatic");
    assert_eq!(call(&who, no_cap).await.unwrap_err(), INVALID);
    let project=call(&who,json!({"op":"saveProject","requestId":"project","name":"Alpine","description":"","goal":"","brief":"private project body","paused":false})).await.unwrap();
    assert_eq!(project["chat"]["routing"], true);
    batch(
        &server,
        vec![tool(
            "search",
            json!({"types":["project"],"query":"Alpine"}),
        )],
    );
    batch(&server, vec![tool("read", json!({"id":"C1"}))]);
    answer(&server, "Alpine is listed.");
    assert_eq!(
        send_turn(&who, task("query", "Which projects are on the board?")).await["text"],
        "Alpine is listed."
    );
    let sent = posts(&server);
    assert_eq!(sent.len(), 3);
    assert_eq!(
        sent[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["search", "read", "calculate", "quick_lookup", "dispatch"]
    );
    assert!(sent[1]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| tool["function"]["name"] != "quick_lookup"));
    assert_eq!(sent[2]["messages"][5]["role"], "tool");
    assert!(sent[2]["messages"][5]["content"]
        .as_str()
        .unwrap()
        .contains("Alpine"));
    let outbound = json!(&sent).to_string();
    assert!(!outbound.contains("private project body"));
    assert!(!outbound.contains(project["projects"][0]["id"].as_str().unwrap()));
    let create = tool(
        "dispatch",
        json!({"action":"create","title":"Write a report"}),
    );
    for (i, (text, calls)) in [
        ("Discuss only", vec![create.clone()]),
        ("Write a report", vec![create.clone(), create.clone()]),
        (
            "Write a report",
            vec![tool(
                "dispatch",
                json!({"action":"create","cwd":"/private"}),
            )],
        ),
        (
            "Write a report",
            vec![tool(
                "dispatch",
                json!({"action":"continue","session":"C1"}),
            )],
        ),
        (
            "Write a report",
            vec![tool(
                "dispatch",
                json!({"action":"create","resumeClarification":true}),
            )],
        ),
        (
            "Write a report",
            vec![tool(
                "dispatch",
                json!({"action":"create","workspace":"/etc"}),
            )],
        ),
        ("What happened?", vec![tool("read", json!({"id":"C5000"}))]),
        ("Write a report", vec![tool("shell", json!({}))]),
    ]
    .into_iter()
    .enumerate()
    {
        batch(&server, calls);
        let req = task(&format!("bad-{i}"), text);
        assert_eq!(
            send_turn(&who, req.clone()).await["state"],
            "failed",
            "case {i}"
        );
        call(&who, req).await.unwrap();
    }
    assert_eq!(posts(&server).len(), 11);
    assert_eq!(posts(&server)[3]["tools"].as_array().unwrap().len(), 2);
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn scheduler_sees_scoped_evidence_without_ids_or_authority_from_another_project() {
    let _home = TestHome::new("schedule-returns");
    let (_server, _mock, who) = start().await;
    let mut db = open(&who.path).unwrap();
    db.execute_batch("INSERT INTO council_projects VALUES('alpha','1','Alpha','','','','decisions',0),('other','1','Other','','','','decisions',0);
        INSERT INTO council_memberships VALUES('a','alpha'),('b','other');
        INSERT INTO council_receipts(request_id,operation,session_id,run_id,entry_id,status) VALUES('a','submit','a','ra','one','accepted'),('b','submit','b','rb','two','accepted');
        INSERT INTO council_entries(id,request_id,kind,project_id,session_id,run_id,title,body,acceptance,updated_at_ms,status) VALUES
        ('one','a','work','alpha','a','ra','Cover','First report','Check',1,'accepted'),('two','b','work','other','b','rb','Private item','Other report','Check',2,'accepted');
        INSERT INTO council_entries(id,kind,project_id,session_id,run_id,title,body,source_id,updated_at_ms) VALUES('result','result','alpha','a','ra','Cover','Two drafts are available','one',3);
        INSERT INTO council_handoffs VALUES('one','plan',1),('two','plan',2);
        INSERT INTO council_controls(work) VALUES('one'),('two');
        INSERT INTO council_turn_limits VALUES('a','plan',0),('b','plan',0);").unwrap();
    let mut req = task("lookup", "What is waiting?");
    req["projectId"] = "alpha".into();
    let (_, turn) = send(&who, req).await.unwrap();
    let mut turn = turn.unwrap();
    let s = json!({"id":"a","title":"Cover","cwd":"/private/alpha","runId":"ra","status":"waiting","question":{"title":"How many?","id":"private-question-id","mode":"multi","options":[{"label":"Short"},{"label":"Long"}]}});
    let mut other = s.clone();
    other["id"] = "b".into();
    other["runId"] = "rb".into();
    other["title"] = "Private item".into();
    let view = snapshot_view(&mut db, &who.scope, true, "", vec![s, other], &[]).unwrap();
    turn.input["cards"] = Value::Array(context::cards(Some(&view), Some("alpha")));
    let offered = scheduler::records_for_test(&db, &turn, &view);
    let wire = offered.to_string();
    for hidden in [
        "private-question-id",
        "Private item",
        "/private/alpha",
        "Other report",
        "submitStamp",
    ] {
        assert!(!wire.contains(hidden), "{wire}");
    }
    let item = offered["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "session")
        .unwrap();
    assert_eq!(item["phase"], "waiting");
    assert_eq!(item["verified"], false);
    assert_eq!(item["question"]["options"], json!(["Short", "Long"]));
    assert_eq!(item["unverifiedExcerpt"], "Two drafts are available");
    assert!(item.get("action").is_none());
    sign_out().await;
}

#[tokio::test]
async fn clarification_is_one_user_turn_not_a_hidden_prompt_or_a_global_draft() {
    let _home = TestHome::new("schedule-ask");
    let (server, _mock, who) = start().await;
    answer(&server, r#"{"clarify":"Which cover?"}"#);
    let reply = send_turn(&who, task("first", "Shorten the cover note.")).await;
    assert_eq!(reply["text"], "Which cover?");
    answer(&server, "Waiting.");
    send_turn(&who, task("two", "The second cover.")).await;
    answer(&server, "Done checking.");
    send_turn(&who, task("three", "Something unrelated")).await;
    let calls = posts(&server);
    let input = |i: usize| {
        serde_json::from_str::<Value>(calls[i]["messages"][1]["content"].as_str().unwrap()).unwrap()
    };
    assert_eq!(
        input(1)["pendingOriginalRequest"],
        "Shorten the cover note."
    );
    assert_eq!(input(1)["text"], "The second cover.");
    assert!(input(2).get("pendingOriginalRequest").is_none());
    sign_out().await;
}

#[tokio::test]
async fn create_pins_an_enabled_worker_or_inherits_the_lead_never_the_computer_default() {
    use crate::test_support::agent::Reply;
    let _home = TestHome::new("chat-worker-model");
    let (server, mock, who) = start().await;
    let mut cli = model("gpt-6.3-astra");
    cli["provider"] = "codex-cli".into();
    let codex = "codex-cli/gpt-6.3-astra";
    mock.default_data("list_models",json!({"models":[model("worker"),model("lead"),cli],"defaultModel":"future/worker","isScoped":false}));
    let target = bot::resolve(codex).await.unwrap();
    assert_eq!(target.route.base_url, "stdio://codex");
    call(
        &who,
        json!({"op":"setChatModel","revision":1,"model":"future/lead","requestId":"lead"}),
    )
    .await
    .unwrap();
    for (i, choice) in [None, Some(codex), Some("disabled/missing")]
        .into_iter()
        .enumerate()
    {
        let mut args = json!({"action":"create","title":"Report"});
        if let Some(name) = choice {
            args["model"] = name.into();
        }
        batch(&server, vec![tool("dispatch", args)]);
        if i < 2 {
            mock.push("new_session", Reply::Reject("stop at creation".into()));
        }
        let mut req = task(&format!("create-{i}"), "Write a report");
        req["revision"] = 2.into();
        send_turn(&who, req).await;
        let commands = mock.requests_of("new_session");
        assert_eq!(commands.len(), (i + 1).min(2));
        if i < 2 {
            assert_eq!(commands[i].model_id, choice.unwrap_or("future/lead"));
        }
    }
    let sent = posts(&server);
    let input: Value =
        serde_json::from_str(sent[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        input["workerModels"],
        json!(["future/worker", "future/lead", codex])
    );
    assert_eq!(input["mainModel"], "future/lead");
    sign_out().await;
}
