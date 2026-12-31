use super::*;
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::{
    get_state_payload, mock_agent, seed_workspace, MockAgentGuard, Reply, TestHome,
};
use tokio::sync::oneshot;

#[test]
fn confirmation_veto_distinguishes_consequential_actions_from_ordinary_topics() {
    for instruction in [
        "请批准这次付费订阅。",
        "替我把同名文件全部覆盖。",
        "Accept the subscription renewal.",
        "Pay my invoice now",
        "DELETE\nALL files",
    ] {
        assert!(needs_confirmation(instruction), "{instruction}");
    }
    for request in [
        "看看官网最新发布的版本说明，做份迁移清单。",
        "做定价简报，先让我选方案，切勿发布。",
        "请在待办里让我选择套餐，再做预算。不要下单。",
        "Check the latest published US CPI.",
        "Prepare an invoice template for review.",
    ] {
        assert!(!needs_confirmation(request), "{request}");
    }
}

#[test]
fn workspace_needs_an_exact_live_registration_and_unambiguous_user_support() {
    let home = TestHome::new("council-workspace-route");
    let atlas = seed_workspace(home.path(), "Atlas");
    let other = seed_workspace(home.path(), "Other");
    workspace::validate(&atlas.path, "Use the Atlas workspace").unwrap();
    workspace::validate(&atlas.path, &format!("Use {}", atlas.path)).unwrap();
    for text in [
        "Use Other",
        "Use Atlas2",
        "Use Atlas or Other",
        "Use /tmp/Atlas",
    ] {
        assert!(workspace::validate(&atlas.path, text).is_err(), "{text}");
    }
    for invalid in [".", "", &other.path, &format!("{}/.", atlas.path)] {
        assert!(
            workspace::validate(invalid, "Use Atlas").is_err(),
            "{invalid}"
        );
    }
    crate::store::archive_workspace(&atlas.id, &[]).unwrap();
    assert!(workspace::validate(&atlas.path, "Use Atlas").is_err());
}

async fn start() -> (MockPlatform, MockAgentGuard, Account) {
    let mock = mock_agent();
    mock.default_data("list_models", json!({"models":[{"provider":"future","id":"test","label":"Test","supportsImages":false,"thinkingLevel":"default","contextWindow":10000,"isDefault":true,"recommended":false}],"defaultModel":"future/test","isScoped":false}));
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":"/tmp","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    mock.default_data("get_session_presence",json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":7}]}));
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"chat-route","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        tx.execute_batch("UPDATE council_settings SET enabled=1;
            INSERT INTO council_receipts(request_id,operation,session_id,run_id,entry_id,status) VALUES('first','submit','s','r','w','accepted');
            INSERT INTO council_entries(id,kind,session_id,request_id,run_id,title,body,acceptance,status,updated_at_ms)
                VALUES('w','work','s','first','r','Title','Task','Original criteria','accepted',1);
            INSERT INTO council_handoffs VALUES('w','plan',1);
            INSERT INTO council_turn_limits VALUES('first','plan',1);
            INSERT INTO council_controls(work,mode) VALUES('w','decisions');").unwrap();
        account::remember(tx, &who)?;
        binding::history(tx,"s",None)
    }).unwrap();
    (server, mock, who)
}

async fn pending(who: &Account, text: &str) -> Arc<Turn> {
    let (_, turn) = send(who, json!({"op":"chat","revision":1,"requestId":Uuid::new_v4().to_string(),"automatic":true,"routing":true,"text":text})).await.unwrap();
    let mut turn = turn.unwrap();
    turn.input["cards"] = json!([]);
    Arc::new(turn)
}

async fn clarified(who: &Account, prior: &str, text: &str) -> Arc<Turn> {
    let original = pending(who, prior).await;
    let db = open(&who.path).unwrap();
    db.execute(
        "UPDATE council_chat_messages SET state='sent' WHERE id=?",
        [&original.id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO council_chat_messages(id,role,body,created_ms,revision,reply_to,state)
                VALUES('chat:ask','assistant','Which?',?,1,?,'sent')",
        params![now(), original.id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO council_chat_clarifications VALUES('chat:ask',?)",
        [&original.id],
    )
    .unwrap();
    let mut turn = pending(who, text).await;
    assert_eq!(turn.input["clarification"], prior);
    Arc::get_mut(&mut turn).unwrap().prior = Some(prior.to_owned());
    turn
}

fn candidate(who: &Account, mock: &MockAgentGuard, active: bool) -> (Value, Value) {
    let db = open(&who.path).unwrap();
    let mut state = get_state_payload("s", active);
    state["permissionLevel"] = json!("none");
    state["createdBy"] = json!("council");
    state["sourceMeta"] = json!({"councilCreation":"created","initialModel":"future/test","initialCwd":"/tmp","autoSandbox":false});
    if active {
        state["activeRun"] = json!({"runId":"r","epoch":1,"state":"running"});
    } else {
        state["requestedRun"] = json!({"runId":"r","status":"completed","usage":{}});
    }
    mock.default_data("get_state", state.clone());
    mock.default_data("get_session_entries", json!({"total":2,"nextOffset":2,"hasMore":false,"entries":[{"id":"last","kind":"assistant","role":"assistant","runId":"r","run":{"status":"completed"},"createdAtMs":50,"blocks":[{"kind":"text","text":"Result"}]}]}));
    let decoded = serde_json::from_value(state).unwrap();
    let stamp = future_agent::rpc::council::revision("db", "gen", 7, &decoded, None);
    let mut sessions = [
        json!({"id":"s","runId":"r","status":if active {"running"}else{"completed"},"submitStamp":stamp,"cwd":"/tmp","model":"future/test"}),
    ];
    binding::project(&db, &mut sessions).unwrap();
    let mut view =
        json!({"entries":ledger::read_entries(&db, Some("w")).unwrap(),"sessions":sessions});
    control::project(&db, &mut view).unwrap();
    (view["entries"][0].take(), sessions[0].take())
}

async fn accept(mock: &MockAgentGuard) {
    let (entered, wait) = oneshot::channel();
    let (respond, data) = oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    tokio::time::timeout(Duration::from_secs(8), wait)
        .await
        .unwrap()
        .unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    respond
        .send(json!({"run_id":prompt.requested_run_id,"accepted_state":"running","run_epoch":1}))
        .unwrap();
}

#[tokio::test]
async fn registered_create_uses_title_only_for_display_and_preserves_clarification() {
    let home = TestHome::new("council-route-create");
    let (_server, mock, who) = start().await;
    let atlas = seed_workspace(home.path(), "Atlas");
    let turn = clarified(
        &who,
        " Review this draft.\n",
        "  In Atlas, no publishing.  ",
    )
    .await;
    mock.default_data(
        "set_sandbox_policy",
        json!({"tier":"off","effectiveMode":"off","reviewer":"user","sandboxAvailable":false}),
    );
    mock.push_data("new_session", json!({"sessionId":"s2"}));
    let (entered, wait) = oneshot::channel();
    let (respond, data) = oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let create = || Route::Create {
        model: None,
        project: 0,
        workspace: Some(atlas.path.clone()),
        title: "Review outcome".into(),
    };
    let respond = async {
        tokio::time::timeout(Duration::from_secs(8), wait)
            .await
            .unwrap()
            .unwrap();
        let command = &mock.requests_of("new_session")[0];
        assert_eq!(command.name, "Review outcome");
        assert_eq!(command.cwd, atlas.path);
        let mut state = get_state_payload("s2", false);
        state["queryCount"] = 0.into();
        state["createdBy"] = "council".into();
        state["sourceMeta"] = serde_json::from_str(&command.source_meta).unwrap();
        state["cwd"] = json!(command.cwd);
        state["permissionLevel"] = "all".into();
        state["sandboxTier"] = "off".into();
        mock.default_data("get_state", state.clone());
        mock.default_data("list_sessions", json!({"sessions":[{"id":"s2","cwd":command.cwd,"model":"future/test","queryCount":0,"isStreaming":false,"updatedAtMs":123}]}));
        mock.default_data("get_session_presence",json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s2","status":"present","revision":7}]}));
        mock.push("prompt", Reply::RejectCode("session_busy", "busy".into()));
        respond.send(state).unwrap();
    };
    let (result, ()) = tokio::join!(Box::pin(route(&who, turn.clone(), create())), respond);
    result.unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    assert!(prompt
        .message
        .starts_with(" Review this draft.\n\n\n  In Atlas, no publishing.  "));
    assert!(!prompt.message.contains("Review outcome"));
    assert!(Box::pin(route(&who, turn, create())).await.is_err());
    assert_eq!(mock.requests_of("new_session").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn continuation_requires_the_exact_tail_scope_and_prior_permission() {
    let _home = TestHome::new("council-route-continue");
    let (_server, mock, who) = start().await;
    let turn = pending(&who, "Compare the options again.").await;
    let (work, session) = candidate(&who, &mock, false);
    let mut changed = work.clone();
    changed["control"]["readOnly"] = false.into();
    let mut stale = session.clone();
    stale["submitStamp"] = "old.stamp".into();
    let mut foreign = work.clone();
    foreign["projectId"] = "foreign".into();
    for (work, session) in [
        (work.clone(), stale),
        (changed, session.clone()),
        (foreign, session.clone()),
    ] {
        assert!(
            Box::pin(route(&who, turn.clone(), Route::Continue { work, session }))
                .await
                .is_err()
        );
    }
    assert!(mock.requests_of("prompt").is_empty());
    let (result, ()) = tokio::join!(
        Box::pin(route(&who, turn.clone(), Route::Continue { work, session })),
        accept(&mock)
    );
    result.unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    assert_eq!(prompt.session_id, "s");
    assert_eq!(prompt.busy_policy, future_agent::rpc::council::READ_ONLY_V2);
    assert!(prompt.message.starts_with("Compare the options again."));
    assert!(mock.requests_of("new_session").is_empty());
    let db = open(&who.path).unwrap();
    let (phase,mode): (String,String) = db.query_row("SELECT h.phase,c.mode FROM council_chat_delegations d JOIN council_receipts r ON r.request_id=d.request JOIN council_handoffs h ON h.work=r.entry_id JOIN council_controls c USING(work) WHERE message=?",[&turn.id], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!((phase.as_str(), mode.as_str()), ("plan", "decisions"));
    sign_out().await;
}

#[tokio::test]
async fn followup_links_the_future_submit_not_the_control_and_never_interrupts() {
    let _home = TestHome::new("council-route-follow");
    let (_server, mock, who) = start().await;
    let turn = clarified(&who, "Add a chart.", "  Only 2025. ").await;
    let (work, session) = candidate(&who, &mock, true);
    let follow = || Route::FollowUp {
        work: work.clone(),
        session: session.clone(),
    };
    Box::pin(route(&who, turn.clone(), follow())).await.unwrap();
    assert!(Box::pin(route(&who, turn.clone(), follow())).await.is_err());
    let db = open(&who.path).unwrap();
    let (key,body): (String,String) = db.query_row("SELECT n.request,n.body FROM council_chat_supplements s JOIN council_notes n USING(work,request) JOIN council_chat_messages m ON m.id=s.message WHERE message=? AND m.state='sent' AND n.state='waiting'",[&turn.id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(body, "Add a chart.\n\n  Only 2025. ");
    assert!(ledger::lookup(&db, &key).unwrap().is_none());
    assert!(mock.requests_of("prompt").is_empty());
    candidate(&who, &mock, false);
    let (outcome, ()) = tokio::join!(Box::pin(control::tick(&who)), accept(&mock));
    outcome.unwrap();
    let prompt = &mock.requests_of("prompt")[0];
    assert!(prompt.message.starts_with(&body));
    assert_eq!(prompt.busy_policy, future_agent::rpc::council::READ_ONLY_V2);
    assert_eq!(
        ledger::lookup(&db, &key).unwrap().unwrap()["status"],
        "accepted"
    );
    assert_eq!(
        db.query_row(
            "SELECT message FROM council_chat_delegations WHERE request=?",
            [key],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        turn.id
    );
    Box::pin(control::tick(&who)).await.unwrap();
    assert_eq!(mock.requests_of("prompt").len(), 1);
    assert!(mock.requests_of("abort").is_empty());
    assert!(mock.requests_of("set_permission_level").is_empty());
    sign_out().await;
}
