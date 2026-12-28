use super::*;
use future_agent::rpc::council::READ_ONLY_V2;
use tokio::sync::oneshot;

/// Hang guard for scripted mock RPCs whose reply is deferred. A loaded Windows
/// CI runner can spend >12 s on setup before the first RPC arrives (run
/// 52044653514: the failing test body took 17.3 s and hit a 5 s wait; the same
/// lane has measured 20-24 s for one store setup, see `runtime.rs`). Keep this
/// well above that variance; a genuinely missing RPC still fails the test.
pub(super) const RPC_WAIT: Duration = Duration::from_secs(60);

pub(super) fn submit(id: &str) -> Value {
    json!({"op":"submit","requestId":id,"sessionId":"s","phase":"plan","intent":"explore","text":"Compare search options","accept":"Preserve order"})
}

pub(super) async fn seen(scope: &str, mut request: Value) -> Value {
    let view = send(scope, json!({"op":"snapshot"})).await.unwrap();
    let sid = request["sessionId"].as_str().unwrap();
    let session = by_id(items(&view, "sessions").unwrap(), sid).unwrap();
    let project = items(&view, "projects")
        .unwrap()
        .iter()
        .find(|p| in_project(p, sid).unwrap());
    if let Some(p) = project {
        request["projectId"] = p["id"].clone();
    }
    request["sessionStamp"] = session["submitStamp"].clone();
    assert!(request["sessionStamp"].is_string());
    request
}

fn card(mock: &MockAgentGuard, parent: &str) {
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"entry","kind":"assistant","role":"assistant","runId":parent,"run":{"status":"completed"},"createdAtMs":123,
        "blocks":[{"kind":"text","text":"Orders must stay sorted.\n```futureos-choice\ntitle: Which search?\noption: a | Index\noption: b | Scan\n```"}]
    }]}));
}

// Acknowledge exactly the id sent by the host. Do not duplicate its identity
// algorithm here, and do not allow a missing RPC to hang the test.
pub(super) async fn accept(mock: &MockAgentGuard, scope: &str, input: Value) -> Value {
    accepted(mock, send(scope, input)).await
}

async fn accepted(
    mock: &MockAgentGuard,
    submit: impl std::future::Future<Output = Result<Value>>,
) -> Value {
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let (view, ()) = tokio::join!(submit, async {
        tokio::time::timeout(RPC_WAIT, wait)
            .await
            .expect("no prompt")
            .unwrap();
        let run = mock.requests_of("prompt").pop().unwrap().requested_run_id;
        answer
            .send(json!({"run_id":run,"accepted_state":"running","run_epoch":1}))
            .unwrap();
    });
    let view = view.unwrap();
    assert_eq!(view["receipt"]["status"], "accepted");
    view
}

#[tokio::test]
async fn local_submit_attachments_are_structured_durable_and_replay_safe() {
    let home = TestHome::new("council-attachments");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    assert!(enable(scope).await.get("submitAttachments").is_none());
    let board = local(json!({"op":"snapshot","scopeId":scope}))
        .await
        .unwrap();
    assert_eq!(board["submitAttachments"], true);
    let png = home.path().join("sample.png");
    image::RgbImage::new(2, 2).save(&png).unwrap();
    let pasted =
        json!(
            crate::files::save_pasted_file(b"private bytes".to_vec(), "memo.txt".into()).unwrap()
        );
    let mut input = seen(scope, submit("with-files")).await;
    input["scopeId"] = json!(scope);
    input["attachments"] = json!([
        {"path":png,"name":"sample.png","kind":"image"},
        {"path":pasted["path"],"name":"memo.txt","kind":"file","temporary":true}
    ]);
    assert_eq!(request(input.clone(), false).await.unwrap_err(), INVALID);
    for op in ["answer", "suggest", "saveEntry", "controlWork", "status"] {
        let mut other = input.clone();
        other["op"] = op.into();
        assert_eq!(request(other, true).await.unwrap_err(), INVALID);
    }
    for patch in [
        json!({"kind":"unknown"}),
        json!({"path":"relative"}),
        json!({"path":home.path()}),
        json!({"path":pasted["path"]}),
        json!({"temporary":true}),
        json!({"thumbnail":"untrusted"}),
    ] {
        let mut bad = input.clone();
        bad["attachments"][0]
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(request(bad, true).await.unwrap_err(), INVALID, "{patch}");
    }
    assert!(mock.requests_of("prompt").is_empty());
    let view = accepted(&mock, request(input.clone(), true)).await;
    let prompt = &mock.requests_of("prompt")[0];
    assert_eq!(prompt.busy_policy, READ_ONLY_V2);
    assert!(prompt.images.is_empty() && prompt.model_context.is_empty());
    assert_eq!(prompt.attachments.len(), 2);
    assert_eq!(prompt.attachments[0].path, png.to_str().unwrap());
    assert_eq!(prompt.attachments[0].kind, "image");
    let file = &prompt.attachments[1];
    assert_eq!(file.name, "memo.txt");
    assert_ne!(file.path, pasted["path"]);
    for secret in ["sample.png", "memo.txt", "private bytes"] {
        assert!(!prompt.message.contains(secret) && !view.to_string().contains(secret));
    }
    crate::files::delete_temp_attachment(pasted["path"].as_str().unwrap().into()).unwrap();
    assert_eq!(std::fs::read(&file.path).unwrap(), b"private bytes");
    assert_eq!(
        request(input.clone(), true).await.unwrap()["receipt"],
        view["receipt"]
    );
    input["attachments"][0]["name"] = "different.png".into();
    assert_eq!(request(input, true).await.unwrap_err(), CONFLICT);
    assert_eq!(mock.requests_of("prompt").len(), 1);
}

pub(super) async fn project(scope: &str) -> String {
    let saved=send(scope,json!({"op":"saveProject","name":"Orders","description":"","goal":"Faster","brief":"Test on phone","paused":false,"requestId":"project"})).await.unwrap();
    let id = field(&saved["receipt"], "entryId").unwrap();
    let assigned=send(scope,json!({"op":"assign","sessionId":"s","projectId":id,"previousProjectId":null,"requestId":"bind"})).await.unwrap();
    assert_eq!(assigned["projects"][0]["sessionIds"], json!(["s"]));
    id.into()
}

#[tokio::test]
async fn remote_answer_after_failed_reminder_inherits_read_only_work_and_is_not_resent() {
    let _home = TestHome::new("council-follow");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let pid = project(scope).await;
    send(scope,json!({"op":"phaseParticipation","projectId":pid,"phase":"plan","participation":"explore","revision":0,"requestId":"phase"})).await.unwrap();
    let saved=send(scope,json!({"op":"saveMemory","requestId":"note","memory":{"projectId":pid,"kind":"fact","text":"Keep sort order","topic":"search","source":"design","access":"shareable","required":false}})).await.unwrap();
    assert_eq!(saved["receipt"]["status"], "saved");
    let mut work = seen(scope, submit("begin")).await;
    work["intent"] = "delegate".into();
    let started = accept(&mock, scope, work).await;
    let parent = &started["receipt"];
    let sent = &mock.requests_of("prompt")[0];
    assert!(sent.message.contains("Keep sort order"));
    assert_eq!(sent.busy_policy, READ_ONLY_V2);
    card(&mock, field(parent, "runId").unwrap());
    let view = local(
        json!({"op":"snapshot","scopeId":scope,"projectId":pid,"receiptIds":["begin","missing"]}),
    )
    .await
    .unwrap();
    let question = &view["sessions"][0]["question"];
    assert_eq!(question["kind"], "invitation");
    assert_eq!(question["phase"], "plan");
    let mut snooze = json!({"op":"snooze","sessionId":"s","questionId":question["id"],"untilMs":now()+60000,"requestId":"later"});
    mock.push("list_sessions", Reply::Reject("unavailable".into()));
    let refused = send(scope, snooze.clone()).await.unwrap();
    assert_eq!(refused["receipt"]["status"], "rejected");
    assert_eq!(refused["receipt"]["detail"], "COUNCIL_AGENT_UNAVAILABLE");
    let replay = send(scope, snooze.clone()).await.unwrap();
    assert_eq!(replay["receipt"], refused["receipt"]);
    assert_eq!(replay["attention"], json!([]));
    snooze["requestId"] = "retry".into();
    card(&mock, "different-run");
    assert_eq!(
        send(scope, snooze.clone()).await.unwrap_err(),
        "COUNCIL_STALE"
    );
    card(&mock, field(parent, "runId").unwrap());
    assert_eq!(
        send(scope, snooze).await.unwrap()["attention"][0]["questionId"],
        question["id"]
    );
    let mut reply = json!({"op":"answer","requestId":"phone","sessionId":"s","questionId":question["id"],"selectedIds":["b"],"text":"read only"});
    let answered = accept(&mock, scope, reply.clone()).await;
    let receipt = &answered["receipt"];
    let child = by_id(
        items(&answered, "entries").unwrap(),
        field(receipt, "entryId").unwrap(),
    )
    .unwrap();
    assert_eq!(child["sourceId"], parent["entryId"]);
    assert_eq!(child["accept"], "Preserve order");
    assert_ne!(child["runId"], parent["runId"]);
    reply["requestId"] = "desktop".into();
    let alias = send(scope, reply).await.unwrap();
    assert_eq!(alias["receipt"]["requestId"], "desktop");
    assert_eq!(alias["receipt"]["runId"], receipt["runId"]);
    let messages = mock.requests_of("prompt");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].busy_policy, READ_ONLY_V2);
    assert_eq!(messages[1].message, "[Which search? → Scan] read only");
    assert!(mock.requests_of("set_permission_level").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn stale_composer_cannot_send_into_another_project_or_bypass_a_new_choice() {
    let _home = TestHome::new("council-submit-scope");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    let unassigned = enable(scope).await;
    assert_eq!(
        send(scope, submit("missing-stamp")).await.unwrap_err(),
        "COUNCIL_STALE"
    );
    let mut malformed = submit("malformed-stamp");
    malformed["sessionStamp"] = "wrong".into();
    assert_eq!(send(scope, malformed).await.unwrap_err(), "COUNCIL_STALE");
    let mut old = submit("stale-scope");
    old["sessionStamp"] = unassigned["sessions"][0]["submitStamp"].clone();
    let pid = project(scope).await;
    assert_eq!(send(scope, old.clone()).await.unwrap_err(), "COUNCIL_STALE");
    let fresh = send(scope, json!({"op":"snapshot"})).await.unwrap();
    let mut seen = submit("stale-state");
    seen["projectId"] = pid.clone().into();
    seen["sessionStamp"] = fresh["sessions"][0]["submitStamp"].clone();
    assert!(seen["sessionStamp"].is_string());
    let mut newer = idle();
    newer["queryCount"] = 99.into();
    mock.default_data("get_state", newer);
    let denied = send(scope, seen.clone()).await.unwrap();
    assert_eq!(denied["receipt"]["status"], "rejected");
    assert_eq!(denied["receipt"]["detail"], "COUNCIL_STALE");
    mock.default_data("get_state", idle());
    card(&mock, "new-question");
    seen["requestId"] = "stale-question".into();
    let blocked = send(scope, seen).await.unwrap();
    assert_eq!(blocked["receipt"]["status"], "rejected");
    assert!(blocked["sessions"][0].get("submitStamp").is_none());
    assert_eq!(blocked["sessions"][0]["question"]["title"], "Which search?");
    send(scope, json!({"op":"assign","sessionId":"s","previousProjectId":pid,"projectId":null,"requestId":"unassign"})).await.unwrap();
    assert_eq!(send(scope, old).await.unwrap_err(), "COUNCIL_STALE");
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn standalone_choices_never_invent_a_work_contract_or_attach_an_unknown_parent() {
    let _home = TestHome::new("council-standalone");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    card(&mock, "ordinary");
    let mut view = enable(scope).await;
    for (key, next) in [("first", true), ("again", false)] {
        let q = &view["sessions"][0]["question"]["id"];
        view=accept(&mock,scope,json!({"op":"answer","requestId":key,"sessionId":"s","questionId":q,"selectedIds":["a"],"text":""})).await;
        assert!(view["receipt"]["entryId"].is_null());
        assert_eq!(view["entries"], json!([]));
        card(
            &mock,
            if next {
                field(&view["receipt"], "runId").unwrap()
            } else {
                "council_unconfirmed"
            },
        );
        view = send(scope, json!({"op":"snapshot"})).await.unwrap();
    }
    let refused=send(scope,json!({"op":"answer","requestId":"orphan","sessionId":"s","questionId":view["sessions"][0]["question"]["id"],"selectedIds":["a"],"text":""})).await.unwrap();
    assert_eq!(refused["receipt"]["status"], "rejected");
    assert_eq!(refused["receipt"]["detail"], CONFLICT);
    assert_eq!(mock.requests_of("prompt").len(), 2);
    sign_out().await;
}

#[tokio::test]
async fn unknown_transport_is_not_retried_and_suggestions_cannot_bypass_a_waiting_question() {
    let _home = TestHome::new("council-replay");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    let mut policy = enable(scope).await["policy"].take();
    let none = send(
        scope,
        json!({"op":"suggest","phase":"plan","intent":"explore","text":"New project"}),
    )
    .await
    .unwrap();
    assert_eq!(none["suggestion"]["reason"], "none");
    assert!(none["suggestion"].get("model").is_none());
    policy["coordinatorModel"] = "future/test".into();
    send(
        scope,
        json!({"op":"savePolicy","policy":policy,"requestId":"fixed"}),
    )
    .await
    .unwrap();
    let pid = project(scope).await;
    let task = seen(scope, submit("lost")).await;
    mock.push(
        "prompt",
        Reply::Status(tonic::Code::Unavailable, "internal detail"),
    );
    let view = send(scope, task.clone()).await.unwrap();
    assert_eq!(view["receipt"]["status"], "unknown");
    assert!(!view.to_string().contains("internal detail"));
    let entry = &view["entries"][0];
    let suggest = json!({"op":"suggest","phase":"plan","intent":"explore","text":"","references":[{"id":entry["id"],"title":entry["title"]}]});
    mock.push("list_models", Reply::Reject("catalogue unavailable".into()));
    let without_model = send(scope, suggest.clone()).await.unwrap();
    assert_eq!(without_model["suggestion"]["projectId"], pid);
    assert!(without_model["suggestion"].get("model").is_none());
    let view = send(scope, suggest.clone()).await.unwrap();
    assert_eq!(view["suggestion"]["projectId"], pid);
    assert_eq!(view["suggestion"]["sessionId"], "s");
    assert_eq!(view["suggestion"]["model"], "future/test");
    card(&mock, "unconfirmed");
    let view = send(scope, suggest).await.unwrap();
    assert!(view["suggestion"].get("sessionId").is_none());
    let q = &view["sessions"][0]["question"]["id"];
    assert_eq!(send(scope,json!({"op":"answer","sessionId":"s","requestId":"unsafe","questionId":q,"selectedIds":["b"],"text":""})).await.unwrap_err(),CONFLICT);
    mock.reject_default("list_sessions", "disconnected");
    let replay = send(scope, task).await.unwrap();
    assert_eq!(replay["agentAvailable"], false);
    assert_eq!(replay["partial"], true);
    assert_eq!(replay["receipt"]["status"], "unknown");
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn a_scheduled_replacement_never_hides_corrupt_effective_memory_at_dispatch() {
    let _home = TestHome::new("council-scheduled-memory");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let pid = project(scope).await;
    let mut note = json!({"projectId":pid,"kind":"fact","text":"Current contract","source":"team","required":true,"access":"shareable"});
    let saved = send(
        scope,
        json!({"op":"saveMemory","requestId":"current","memory":note}),
    )
    .await
    .unwrap();
    note["id"] = saved["receipt"]["entryId"].clone();
    note["revision"] = 1.into();
    note["text"] = "Next contract".into();
    note["validFrom"] = (now() + 3600000).into();
    send(
        scope,
        json!({"op":"saveMemory","requestId":"scheduled","memory":note}),
    )
    .await
    .unwrap();
    let who = account::verified().await.unwrap().unwrap();
    let prepared = seen(scope, submit("damaged")).await;
    let db = open(&who.path).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE council_memory_versions SET body='[]' WHERE revision=1",
            []
        )
        .unwrap(),
        1
    );
    assert_eq!(
        memory::snapshot(&db, &pid).unwrap()["memories"][0]["text"],
        "Next contract"
    );
    assert_eq!(send(scope, prepared).await.unwrap_err(), STORAGE);
    assert!(ledger::lookup(&db, "damaged").unwrap().is_none());
    assert_eq!(ledger::snapshot(&db).unwrap()["entries"], json!([]));
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn a_project_memory_edit_during_agent_discovery_invalidates_the_prepared_prompt() {
    let _home = TestHome::new("council-revalidate");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let pid = project(scope).await;
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    let prepared = seen(scope, submit("in-flight")).await;
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(send(scope, prepared), async {
        tokio::time::timeout(RPC_WAIT, wait).await.unwrap().unwrap();
        let updated = send(
            scope,
            json!({"op":"saveMemory","requestId":"restriction","memory":{
                "projectId":pid,"kind":"decision","source":"team","required":true,
                "text":"Do not alter search indexes","access":"shareable"
            }}),
        )
        .await
        .unwrap();
        assert_eq!(updated["receipt"]["status"], "saved");
        answer.send(idle()).unwrap();
    });
    let view = result.unwrap();
    assert_eq!(view["receipt"]["status"], "rejected");
    assert_eq!(view["receipt"]["detail"], CONFLICT);
    assert!(mock.requests_of("prompt").is_empty());
    accept(&mock, scope, seen(scope, submit("fresh")).await).await;
    assert!(mock.requests_of("prompt")[0]
        .message
        .contains("Do not alter search indexes"));
    sign_out().await;
}

#[tokio::test]
async fn a_continuation_cannot_lose_its_receipt_link_or_resume_a_returned_work_item() {
    let _home = TestHome::new("council-continue");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    project(scope).await;
    let started = accept(&mock, scope, seen(scope, submit("parent")).await).await;
    let work = &started["entries"][0];
    card(&mock, field(work, "runId").unwrap());
    let view = send(scope, json!({"op":"snapshot"})).await.unwrap();
    let mut answer = json!({"op":"answer","sessionId":"s","questionId":view["sessions"][0]["question"]["id"],
        "requestId":"first","text":"","selectedIds":["a"]});
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_binding BEFORE UPDATE ON council_receipts
        WHEN NEW.operation='answer' AND NEW.entry_id IS NOT NULL
        BEGIN SELECT RAISE(ABORT, 'storage fault'); END;",
    )
    .unwrap();
    let refused = send(scope, answer.clone()).await.unwrap();
    assert_eq!(refused["receipt"]["detail"], STORAGE);
    assert_eq!(refused["entries"], started["entries"]);
    db.execute_batch("DROP TRIGGER reject_binding").unwrap();
    let returned = send(
        scope,
        json!({"op":"resolveWork","id":work["id"],"revision":work["revision"],
        "requestId":"return","outcome":"rework","buildId":"v1","evidence":"missing totals"}),
    )
    .await
    .unwrap();
    answer["requestId"] = "second".into();
    answer["questionId"] = returned["sessions"][0]["question"]["id"].clone();
    let refused = send(scope, answer).await.unwrap();
    assert_eq!(refused["receipt"]["detail"], CONFLICT);
    assert_eq!(refused["entries"], returned["entries"]);
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn reconciliation_wins_a_late_ambiguous_reply_for_standalone_work() {
    let home = TestHome::new("council-late-ack");
    let mock = mock_agent();
    session(&mock);
    let workspace = crate::test_support::agent::seed_workspace(home.path(), "existing");
    let thread = crate::test_support::agent::seed_thread(&workspace.id, Some("s"));
    assert_eq!(gateway::sessions().await.unwrap()[0]["id"], "s");
    crate::store::record_thread_source(&thread.id, "s", "test-agent-database", "test-generation")
        .unwrap();
    let scope = &login().await;
    enable(scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let (result, run) = tokio::join!(send(scope, seen(scope, submit("sync")).await), async {
        tokio::time::timeout(RPC_WAIT, wait).await.unwrap().unwrap();
        let run = mock.requests_of("prompt").pop().unwrap().requested_run_id;
        let mut state = idle();
        state["requestedRun"] = json!({"runId":run,"status":"completed"});
        mock.push_run_state(&run, state);
        let found = gateway::lookup("s", "sync").await.unwrap().unwrap();
        assert_eq!(found, run);
        let mut db = open(&who.path).unwrap();
        mutate(&mut db, |tx| {
            ledger::settle(
                tx,
                &json!({"requestId":"sync","sessionId":"s","status":"accepted","runId":found}),
            )
        })
        .unwrap();
        answer.send(json!({})).unwrap();
        run
    });
    let view = result.unwrap();
    assert_eq!(view["receipt"]["status"], "accepted");
    assert_eq!(view["receipt"]["runId"], run);
    assert_eq!(view["projects"], json!([]));
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn preview_reads_only_the_selected_work_and_a_negative_verdict_uses_its_actual_bill() {
    use future_agent::{Manager, Session, SessionEntry};
    let _home = TestHome::new("council-preview");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let pid = project(scope).await;
    let manager = Manager::new(crate::future_home_root().join("agent/sessions"));
    manager.initialize().unwrap();
    let db = Connection::open(manager.database_path()).unwrap();
    let database: String = db
        .query_row(
            "SELECT value FROM storage_meta WHERE key='database_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut source = Session::new(".", "test");
    let sid = &source.id;
    let mut state = idle();
    state["sessionId"] = sid.clone().into();
    mock.default_data("get_state", state);
    mock.default_data("list_sessions",json!({"sessions":[{"id":sid,"cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":1}]}));
    mock.default_data("get_session_presence",json!({"databaseId":database,"restoreGeneration":"test-generation","sessions":[{"sessionId":sid,"status":"present","revision":7}]}));
    send(scope,json!({"op":"assign","projectId":pid,"previousProjectId":null,"sessionId":sid,"requestId":"source"})).await.unwrap();
    send(
        scope,
        json!({"op":"saveEntry","kind":"idea","text":"Unrelated draft","requestId":"idea"}),
    )
    .await
    .unwrap();
    let mut input = submit("proof");
    input["sessionId"] = sid.clone().into();
    input["intent"] = "delegate".into();
    let submitted = accept(&mock, scope, seen(scope, input).await).await;
    let receipt = &submitted["receipt"];
    let run = field(receipt, "runId").unwrap();
    let mut answer =
        SessionEntry::new_assistant(json!([{"type":"text","text":"Search results"}]), vec![]);
    answer.meta = Some(json!({"run_id":run}));
    let mut terminal = SessionEntry::run_terminal(run, "completed", 2, 1, None);
    let content = terminal.content.as_mut().unwrap();
    content["model"] = "future/actual".into();
    content["input_tokens"] = 3.into();
    content["cache_read_tokens"] = 0.into();
    content["cache_write_tokens"] = 0.into();
    content["request_usage"] = json!([{"requestId":"bill","model":"future/actual","source":"provider","inputTokens":3,"outputTokens":2,"cacheReadTokens":0,"cacheWriteTokens":0,"creditCost":0.125}]);
    source.entries.extend([
        SessionEntry::session_info(
            json!({"cwd":".","model":"future/test"}),
            String::new(),
            String::new(),
        ),
        SessionEntry::run_started(run, 1),
        answer,
        terminal,
    ]);
    manager.save(&source).unwrap();
    let view = send(scope, json!({"op":"snapshot"})).await.unwrap();
    let work = by_id(
        items(&view, "entries").unwrap(),
        field(receipt, "entryId").unwrap(),
    )
    .unwrap();
    let preview = json!({"op":"preview","id":work["id"],"revision":work["revision"],"artifactId":work["artifacts"][0]["id"]});
    let before = mock.requests().len();
    let inspected = send(scope, preview.clone()).await.unwrap();
    let mut local_request = preview.clone();
    local_request["scopeId"] = scope.to_string().into();
    let local_result = local(local_request).await.unwrap();
    assert!(local_result.get("_councilPageEpoch").is_none());
    assert_eq!(local_result["preview"], inspected["preview"]);
    assert_eq!(mock.requests().len(), before);
    assert_eq!(inspected["entries"], json!([work]));
    assert_eq!(inspected["preview"]["content"], "Search results");
    assert!(!inspected.to_string().contains("Unrelated draft"));
    send(scope,json!({"op":"resolveWork","requestId":"review","id":work["id"],"revision":work["revision"],"outcome":"rework","evidence":"Ordering differs","buildId":"v1"})).await.unwrap();
    assert_eq!(send(scope, preview).await.unwrap_err(), CONFLICT);
    let who = account::verified().await.unwrap().unwrap();
    let ledger = open(&who.path).unwrap();
    let sample = ledger
        .query_row(
            "SELECT model,cost,outcome FROM council_policy_samples WHERE run=?",
            [run],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(sample, ("future/actual".into(), 125000, "rework".into()));
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

// Echo the marker generated at creation; only the actual host can mint it.
async fn confirm_creation(
    mock: &MockAgentGuard,
    wait: oneshot::Receiver<()>,
    answer: oneshot::Sender<Value>,
    cwd: &str,
) {
    tokio::time::timeout(RPC_WAIT, wait).await.unwrap().unwrap();
    let cmd = mock.requests_of("new_session").pop().unwrap();
    assert_eq!(cmd.cwd, cwd);
    assert_eq!(cmd.model_id, "future/test");
    let mut state = idle();
    state["queryCount"] = 0.into();
    state["sourceMeta"] = serde_json::from_str(&cmd.source_meta).unwrap();
    state["createdBy"] = "council".into();
    state["cwd"] = json!(cmd.cwd);
    state["permissionLevel"] = "none".into();
    mock.default_data("get_state", state.clone());
    answer.send(state).unwrap();
}

#[tokio::test]
async fn a_fresh_agent_marker_does_not_allow_taking_an_already_assigned_session() {
    let home = TestHome::new("council-assignment");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let original = project(scope).await;
    let registered = crate::test_support::agent::seed_workspace(home.path(), "studio");
    let mut work = submit("other");
    work.as_object_mut().unwrap().remove("sessionId");
    work["cwd"] = json!(registered.path);
    mock.push_data("new_session", json!({"sessionId":"s"}));
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(
        send(scope, work),
        confirm_creation(&mock, wait, answer, &registered.path)
    );
    let view = result.unwrap();
    assert_eq!(view["receipt"]["status"], "rejected");
    assert_eq!(view["receipt"]["detail"], CONFLICT);
    assert_eq!(
        check_project(&view, &original).unwrap()["sessionIds"],
        json!(["s"])
    );
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn a_missing_membership_is_rechecked_even_if_the_project_revision_was_not_advanced() {
    let _home = TestHome::new("council-membership");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    project(scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    let prepared = seen(scope, submit("stale")).await;
    mock.push("get_state", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(send(scope, prepared), async {
        tokio::time::timeout(RPC_WAIT, wait).await.unwrap().unwrap();
        // Simulate an inconsistent restore: revision survived, membership did not.
        let db = open(&who.path).unwrap();
        assert_eq!(
            db.execute("DELETE FROM council_memberships WHERE session_id='s'", [])
                .unwrap(),
            1
        );
        answer.send(idle()).unwrap();
    });
    let view = result.unwrap();
    assert_eq!(view["receipt"]["status"], "rejected");
    assert_eq!(view["receipt"]["detail"], SCOPE);
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn new_work_is_admitted_only_in_registered_or_host_created_directories() {
    let home = TestHome::new("council-workspace");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    enable(scope).await;
    let mut work = submit("new");
    work.as_object_mut().unwrap().remove("sessionId");
    work["accept"] = "".into();
    for cwd in [json!("relative"), json!(home.path())] {
        work["cwd"] = cwd;
        assert_eq!(send(scope, work.clone()).await.unwrap_err(), SCOPE);
    }
    assert!(mock.requests_of("new_session").is_empty());
    assert_eq!(
        send(scope, json!({"op":"snapshot"})).await.unwrap()["projects"],
        json!([])
    );
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_project BEFORE INSERT ON council_projects BEGIN SELECT RAISE(ABORT, 'storage fault'); END;").unwrap();
    work["cwd"] = "".into();
    assert_eq!(send(scope, work.clone()).await.unwrap_err(), STORAGE);
    assert!(ledger::lookup(&db, "new").unwrap().is_none());
    assert!(mock.requests_of("new_session").is_empty());
    db.execute_batch("DROP TRIGGER reject_project").unwrap();
    let registered = crate::test_support::agent::seed_workspace(home.path(), "orders");
    work["cwd"] = json!(registered.path);
    mock.push_data("new_session", json!({"sessionId":"s"}));
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let (view, ()) = tokio::join!(
        accept(&mock, scope, work.clone()),
        confirm_creation(&mock, wait, answer, &registered.path)
    );
    assert_eq!(view["projects"][0]["sessionIds"], json!(["s"]));
    assert_eq!(view["entries"][0]["accept"], work["text"]);
    assert!(mock.requests_of("set_permission_level").is_empty());
    assert_eq!(mock.requests_of("prompt")[0].busy_policy, READ_ONLY_V2);
    work["requestId"] = "scratch".into();
    work["model"] = "future/test".into();
    work.as_object_mut().unwrap().remove("cwd");
    mock.push(
        "new_session",
        Reply::RejectCode("queue_full", "do not expose".into()),
    );
    let view = send(scope, work).await.unwrap();
    assert_eq!(view["receipt"]["status"], "rejected");
    assert_eq!(view["receipt"]["detail"], "COUNCIL_REJECTED");
    assert!(Path::new(&mock.requests_of("new_session")[1].cwd).starts_with(home.path()));
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn controls_forward_a_human_note_once_and_keep_the_same_authority() {
    let _home = TestHome::new("work-note");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let pid = project(&scope).await;
    send(&scope,json!({"op":"phaseParticipation","phase":"plan","projectId":pid,"revision":0,"participation":"delegate","requestId":"role"})).await.unwrap();
    let mut req = seen(&scope, submit("read")).await;
    req["intent"] = "delegate".into();
    req["involvement"] = "lead".into();
    let started = accept(&mock, &scope, req).await;
    let id = field(&started["receipt"], "entryId").unwrap();
    let run = field(&started["receipt"], "runId").unwrap();
    let who = account::verified().await.unwrap().unwrap();
    let mut live = idle();
    live["isStreaming"] = true.into();
    live["activeRun"] = json!({"runId":run,"epoch":1,"state":"running"});
    let mut ended = idle();
    ended["requestedRun"] = json!({"runId":run,"status":"completed","usage":{}});
    let control = |action: &str, version: i64| json!({"op":"controlWork","id":id,"sessionId":"s","runId":run,"projectId":pid,"revision":started["entries"][0]["revision"],"version":version,"requestId":format!("{action}-{version}"),"action":action,"text":"Use the latest ranking"});
    mock.default_data("get_state", ended.clone());
    assert_eq!(
        send(&scope, control("stop", 1)).await.unwrap_err(),
        CONFLICT
    );
    mock.default_data("get_state", live.clone());
    let saved = send(&scope, control("supplement", 1)).await.unwrap();
    assert_eq!(
        saved["entries"][0]["control"]["pending"]["state"],
        "waiting"
    );
    let reset = || {
        open(&who.path)
            .unwrap()
            .execute("UPDATE council_notes SET checked=0", [])
            .unwrap();
    };
    control::tick(&who).await.unwrap();
    reset();
    mock.push("get_session_presence", Reply::Reject("offline".into()));
    control::tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("prompt").len(), 1);
    reset();
    mock.push_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"missing"}]}));
    control::tick(&who).await.unwrap();
    let before = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(
        before["entries"][0]["control"]["pending"]["state"],
        "blocked"
    );
    send(&scope, control("cancelPending", 3)).await.unwrap();
    let mut bad = control("supplement", 4);
    bad["text"] = "a".repeat(8200).into();
    assert_eq!(send(&scope, bad).await.unwrap_err(), INVALID);
    send(&scope, control("supplement", 4)).await.unwrap();
    mock.default_data("get_state", ended);
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{"id":"last","kind":"assistant","role":"assistant","runId":run,"run":{"status":"completed"},"createdAtMs":50,"blocks":[{"kind":"text","text":"Finished comparison"}]}]}));
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(control::tick(&who), async {
        tokio::time::timeout(RPC_WAIT, wait).await.unwrap().unwrap();
        let sent = mock.requests_of("prompt").pop().unwrap();
        assert_eq!(sent.busy_policy, READ_ONLY_V2);
        assert!(sent.message.contains("Use the latest ranking"));
        answer
            .send(json!({"run_id":sent.requested_run_id,"accepted_state":"running","run_epoch":2}))
            .unwrap();
    });
    result.unwrap();
    control::tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("prompt").len(), 2);
    let current = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    assert!(
        by_id(items(&current, "entries").unwrap(), id).unwrap()["control"]["pending"].is_null()
    );
}

#[tokio::test]
async fn unknown_stop_cannot_continue_or_start_a_second_abort() {
    let _home = TestHome::new("control-stop-ack");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let pid = project(&scope).await;
    send(&scope,json!({"op":"phaseParticipation","phase":"plan","projectId":pid,"revision":0,"participation":"delegate","requestId":"role"})).await.unwrap();
    let mut req = seen(&scope, submit("original")).await;
    req["intent"] = "delegate".into();
    req["involvement"] = "decisions".into();
    let started = accept(&mock, &scope, req).await;
    assert!(mock.requests_of("prompt")[0]
        .message
        .contains("consequential trade-offs"));
    let work = &started["entries"][0];
    let run = &work["runId"];
    let mut live = idle();
    live["isStreaming"] = true.into();
    live["activeRun"] = json!({"runId":run,"epoch":1,"state":"running"});
    mock.default_data("get_state", live);
    mock.push_data("abort", json!({"run_id":"wrong-run"}));
    let req = json!({"op":"controlWork","requestId":"redirect","id":work["id"],"version":1,"revision":work["revision"],"sessionId":"s","runId":run,"projectId":pid,"action":"redirect","text":"Focus on accessibility"});
    let saved = send(&scope, req.clone()).await.unwrap();
    assert_eq!(saved["receipt"]["status"], "saved");
    let confirmed = send(&scope, req).await.unwrap();
    let c = &confirmed["entries"][0]["control"];
    assert_eq!(c["stop"], "unknown");
    assert_eq!(c["pending"]["state"], "blocked");
    assert_eq!(mock.requests_of("abort").len(), 1);
    assert_eq!(mock.requests_of("prompt").len(), 1);
}
