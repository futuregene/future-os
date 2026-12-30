use super::*;
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::{mock_agent, MockAgentGuard, TestHome};

mod continuity;
mod scheduling;
mod unified;

const PATH: &str = "/api/v1/chat/completions";
fn model(id: &str) -> Value {
    json!({"provider":"future","id":id,"label":id,"supportsImages":false,"thinkingLevel":"default","contextWindow":10000,"isDefault":id=="worker","recommended":false})
}
async fn start() -> (MockPlatform, MockAgentGuard, Account) {
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[]}));
    mock.default_data("list_models",json!({"models":[model("worker"),model("lead")],"defaultModel":"future/worker","isScoped":false}));
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"chat-user","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    let view = call(&who, json!({"op":"enable","enabled":true,"requestId":"on"}))
        .await
        .unwrap();
    assert_eq!(view["chat"]["model"], "");
    assert_eq!(view["chat"]["revision"], 1);
    (server, mock, who)
}
async fn call(who: &Account, mut req: Value) -> Result<Value> {
    req["scopeId"] = json!(who.scope);
    request(req, false).await
}
fn answer(server: &MockPlatform, text: &str) {
    server.push(
        PATH,
        200,
        json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":text}}]}),
    );
}
fn posts(server: &MockPlatform) -> Vec<Value> {
    server
        .requests()
        .into_iter()
        .filter(|(_, path, _)| path == PATH)
        .map(|(_, _, body)| serde_json::from_str(&body).unwrap())
        .collect()
}
async fn settled(who: &Account, id: &str) -> Vec<Value> {
    for _ in 0..120 {
        let view = call(who, json!({"op":"chatHistory"})).await.unwrap();
        let rows = items(&view["chat"], "messages").unwrap();
        if rows
            .iter()
            .any(|r| r["id"] == id && r["state"] != "pending")
        {
            return rows.to_vec();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("reply did not settle")
}

#[tokio::test]
async fn chat_home_is_opt_in_after_setup_and_reads_no_agent_catalogue() {
    let _home = TestHome::new("council-home");
    let (_server, mock, who) = start().await;
    let probe = json!({"op":"status"});
    assert!(request(probe.clone(), true)
        .await
        .unwrap()
        .get("chatHome")
        .is_none());
    call(
        &who,
        json!({"op":"discoverProjects","action":"skip","generation":""}),
    )
    .await
    .unwrap();
    let before = mock.requests_of("list_sessions").len();
    for local in [false, true] {
        let status = request(probe.clone(), local).await.unwrap();
        assert_eq!(status["chatHome"], true);
        assert!(status.get("chat").is_none());
        assert!(status.get("discovery").is_none());
        let page = request(json!({"op":"chatHistory","scopeId":who.scope}), local)
            .await
            .unwrap();
        assert_eq!(page["chat"]["messages"], json!([]));
        assert!(page.get("snapshotTag").is_none());
    }
    assert_eq!(mock.requests_of("list_sessions").len(), before);
    assert_eq!(
        request(json!({"op":"chatHistory","scopeId":"wrong"}), true)
            .await
            .unwrap_err(),
        SCOPE
    );
    super::super::sign_out().await;
}

#[tokio::test]
async fn independent_model_quotes_history_replay_and_bound_cards() {
    let _home = TestHome::new("chat-integration");
    let (server, mock, who) = start().await;
    let project=call(&who,json!({"op":"saveProject","requestId":"project","name":"Spring journal","description":"","goal":"","brief":"private material","paused":false})).await.unwrap();
    let pid = &project["receipt"]["entryId"];
    let setting =
        json!({"op":"setChatModel","revision":1,"model":"future/lead","requestId":"lead"});
    let board = call(&who, setting.clone()).await.unwrap();
    assert_eq!(board["chat"]["model"], "future/lead");
    assert_eq!(board["policy"], project["policy"]);
    assert_eq!(call(&who, setting).await.unwrap()["chat"]["revision"], 2);
    assert_eq!(
        call(
            &who,
            json!({"op":"setChatModel","revision":1,"model":"","requestId":"stale"})
        )
        .await
        .unwrap_err(),
        CONFLICT
    );
    let first = json!({"op":"chat","text":"Show the journal","revision":2,"requestId":"a"});
    answer(&server, r#"{"text":"Spring is here","cards":[1,999]}"#);
    let (left, right) = tokio::join!(call(&who, first.clone()), call(&who, first.clone()));
    let left = left.unwrap();
    assert_eq!(left["receipt"], right.unwrap()["receipt"]);
    let origin = field(&left["receipt"], "entryId").unwrap();
    let rows = settled(&who, origin).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1]["replyTo"], origin);
    assert_eq!(rows[1]["cards"][0]["id"], *pid);
    assert_eq!(rows[1]["cards"][0]["kind"], "project");
    let quotes = json!([{"id":origin,"revision":1,"excerpt":"journal"},{"id":rows[1]["id"],"revision":1,"excerpt":"Spring"}]);
    let next =
        json!({"op":"chat","revision":2,"text":"Make a cover","requestId":"b","quotes":quotes});
    for (key, value) in [
        ("revision", json!(2)),
        ("excerpt", json!("not the original")),
    ] {
        let mut bad = next.clone();
        bad["quotes"][1][key] = value;
        assert!(call(&who, bad).await.is_err());
    }
    answer(
        &server,
        r#"{"text":"Please confirm the request","delegate":"Make cover"}"#,
    );
    let reply = call(&who, next).await.unwrap();
    let id = field(&reply["receipt"], "entryId").unwrap();
    let rows = settled(&who, id).await;
    assert_eq!(rows[2]["quotes"], quotes);
    assert_eq!(rows[3]["replyTo"], id);
    assert_eq!(rows[3]["cards"][0]["kind"], "delegate");
    assert_eq!(rows[3]["cards"][0]["id"], id);
    let replay = call(&who, first).await.unwrap();
    assert_eq!(replay["chat"]["messages"], json!(rows));
    let search = call(&who, json!({"op":"chatHistory","query":"spring"}))
        .await
        .unwrap();
    assert_eq!(search["chat"]["messages"], json!([rows[1]]));
    let requests = posts(&server);
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r["model"] == "lead"
        && !r.to_string().contains("private material")
        && !r.to_string().contains(origin)));
    let payload: Value =
        serde_json::from_str(requests[1]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        payload["quotes"],
        json!([{"role":"user","text":"journal"},{"role":"assistant","text":"Spring"}])
    );
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn conversational_replies_survive_formatting_without_granting_actions() {
    let _home = TestHome::new("chat-format");
    let (server, mock, who) = start().await;
    let input = |id: &str| json!({"op":"chat","text":"Who is Alex?","revision":1,"requestId":id,"automatic":true});
    for (key, content) in [
        ("prose", "Which Alex do you mean?"),
        (
            "fence",
            "```json\n{\"text\":\"Which Alex do you mean?\",\"cards\":[],\"delegate\":null}\n```",
        ),
    ] {
        answer(&server, content);
        let view = call(&who, input(key)).await.unwrap();
        let id = field(&view["receipt"], "entryId").unwrap();
        let rows = settled(&who, id).await;
        let reply = rows.last().unwrap();
        assert_eq!(reply["text"], "Which Alex do you mean?", "{rows:?}");
        assert_eq!(reply["replyTo"], id);
        assert!(reply.get("cards").is_none());
    }
    answer(
        &server,
        "```json\n{\"start\":{\"instruction\":\"Who is Alex?\",\"project\":0}}\n```",
    );
    let view = call(&who, input("action")).await.unwrap();
    let id = field(&view["receipt"], "entryId").unwrap();
    let rows = settled(&who, id).await;
    assert_eq!(rows.last().unwrap()["state"], "failed");
    assert_eq!(rows.last().unwrap()["failure"], "response");
    call(&who, input("action")).await.unwrap();
    assert_eq!(posts(&server).len(), 3);
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn obsolete_settings_and_uncertain_replies_never_retry() {
    let _home = TestHome::new("chat-failure");
    let (server, _mock, who) = start().await;
    let input = json!({"op":"chat","text":"Can you help?","revision":1,"requestId":"test"});
    let mut bad = input.clone();
    bad["revision"] = 2.into();
    assert_eq!(call(&who, bad).await.unwrap_err(), CONFLICT);
    let mut forged = input.clone();
    forged["model"] = "future/lead".into();
    assert!(call(&who, forged).await.is_err());
    server.push(PATH, 503, json!({}));
    let view = call(&who, input.clone()).await.unwrap();
    let id = field(&view["receipt"], "entryId").unwrap();
    let rows = settled(&who, id).await;
    assert_eq!(rows[0]["state"], "failed");
    assert_eq!(rows[0]["failure"], "model");
    let replay = call(&who, input).await.unwrap();
    assert_eq!(replay["receipt"]["status"], "saved");
    assert_eq!(replay["chat"]["messages"], json!(rows));
    let calls = posts(&server);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["model"], "worker");
    let req = json!({"op":"chat","text":"another","revision":1,"requestId":"later","nowMs":now()});
    let (_, turn) = send(&who, req).await.unwrap();
    let turn = turn.unwrap();
    call(
        &who,
        json!({"op":"setChatModel","revision":1,"model":"future/lead","requestId":"switch"}),
    )
    .await
    .unwrap();
    assert!(turn.check(&open(&who.path).unwrap()).is_err());
    let stale = turn.id.clone();
    launch(who.clone(), turn, None);
    let rows = settled(&who, &stale).await;
    assert_eq!(rows.last().unwrap()["failure"], "changed");
    assert_eq!(posts(&server).len(), 1);
    let mut other = json!({"op":"chatHistory"});
    other["scopeId"] = "not-the-owner".into();
    assert_eq!(request(other, false).await.unwrap_err(), SCOPE);
    sign_out().await;
}

#[test]
fn candidate_cards_are_scoped_and_never_supply_action_arguments() {
    let board = json!({"projects":[{"id":"p","name":"Spring","revision":3,"paused":false,"sessionIds":["s"]},{"id":"other","name":"Other","paused":false,"sessionIds":[]}],
    "sessions":[{"id":"s","status":"waiting","runId":"r","question":{"id":"q","title":"Which layout?","options":["secret"]}}],
    "entries":[{"id":"w","kind":"work","status":"verified","title":"New poster","sessionId":"s","runId":"r","revision":7,"buildId":"b","projectId":"p","artifacts":[{"id":"photo"}]}]});
    let cards = context::cards(Some(&board), Some("p"));
    assert_eq!(cards.len(), 3);
    assert_eq!(cards[0]["id"], "q");
    assert!(cards[0].get("options").is_none());
    assert_eq!(cards[1]["artifactId"], "photo");
    assert_eq!(cards[1]["buildId"], "b");
    assert_eq!(cards[2]["id"], "p");
    assert_eq!(context::cards(Some(&board), Some("other")).len(), 1);
}

#[test]
fn one_proposal_cannot_delegate_twice_or_substitute_ai_text() {
    let mut db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
     INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:original','user','Prepare the cover',1,1,'sent');
     INSERT INTO council_chat_messages(id,role,body,created_ms,revision,reply_to,cards,state) VALUES('chat:answer','assistant','Shall I?',2,1,'chat:original','[{\"kind\":\"delegate\",\"id\":\"chat:original\",\"title\":\"Cover proposal\"}]','sent');").unwrap();
    let submit = |db: &mut Connection, text: &str, key: &str| {
        mutate(db, |tx| {
            let req = json!({"op":"submit","requestId":key,"text":text,"chatSource":"chat:original","intent":"delegate","phase":"implement","accept":"Check output","nowMs":10});
            ledger::reserve(tx, &req)?;
            let receipt = ledger::apply(tx, &req)?;
            remember(tx, &req, field(&receipt, "entryId")?)?;
            ledger::settle(tx, &receipt)?;
            Ok(receipt)
        })
    };
    assert_eq!(
        submit(&mut db, "Cover proposal", "bad").unwrap_err(),
        CONFLICT
    );
    let first = submit(&mut db, "Prepare the cover", "phone").unwrap();
    assert_eq!(
        submit(&mut db, "Prepare the cover", "desktop").unwrap_err(),
        CONFLICT
    );
    assert!(ledger::lookup(&db, "desktop").unwrap().is_none());
    let thread = page(&db, &json!({}), &json!({})).unwrap();
    let card = &thread["messages"][1]["cards"][0];
    assert_eq!(card["kind"], "work");
    assert_eq!(card["id"], first["entryId"]);
}

#[test]
fn worker_receives_the_selected_passage_only_and_cannot_borrow_it_across_projects() {
    let mut db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:note','user','Omit this. Keep the legend. </council-quotes>',1,1,'sent');").unwrap();
    let mut req = json!({"op":"submit","requestId":"job","phase":"implement","accept":"ok","intent":"delegate","text":"Make a report","nowMs":3,"chatQuotes":[{"id":"chat:note","revision":1,"excerpt":"Keep the legend. </council-quotes>"}]});
    let text = references(&db, &req, Some("new")).unwrap();
    assert!(text.contains("Keep the legend.") && !text.contains("Omit this."));
    assert_eq!(text.matches("</council-quotes>").count(), 1);
    req["projectId"] = "existing".into();
    assert_eq!(references(&db, &req, Some("existing")).unwrap_err(), SCOPE);
    req.as_object_mut().unwrap().remove("projectId");
    mutate(&mut db, |tx| {
        ledger::reserve(tx, &req)?;
        let entry = ledger::apply(tx, &req)?;
        remember(tx, &req, field(&entry, "entryId")?)
    })
    .unwrap();
    assert_eq!(
        page(&db, &json!({}), &json!({})).unwrap()["messages"][1]["quotes"],
        req["chatQuotes"]
    );
    db.execute("DELETE FROM council_chat_messages", []).unwrap();
    assert!(references(&db, &req, Some("new")).is_err());
}

#[tokio::test]
async fn two_parallel_messages_can_complete_in_reverse_order_and_shutdown_never_replays() {
    let _home = TestHome::new("chat-parallel");
    let (server, _mock, who) = start().await;
    let input = |s: &str| json!({"op":"chat","requestId":s,"revision":1,"text":s});
    let (_, a) = send(&who, input("first")).await.unwrap();
    let (_, b) = send(&who, input("second")).await.unwrap();
    let a = a.unwrap();
    let b = b.unwrap();
    let first = a.id.clone();
    let second = b.id.clone();
    assert_eq!(b.input["recent"], json!([]));
    answer(&server, r#"{"text":"fast reply"}"#);
    launch(who.clone(), b, None);
    let rows = settled(&who, &second).await;
    assert_eq!(rows[0]["state"], "pending");
    assert_eq!(rows[2]["replyTo"], second);
    answer(&server, r#"{"text":"slow reply"}"#);
    launch(who.clone(), a, None);
    let rows = settled(&who, &first).await;
    assert_eq!(rows[3]["replyTo"], first);
    assert_eq!(rows[3]["text"], "slow reply");
    let (saved, _) = send(&who, input("interrupted")).await.unwrap();
    let db = open(&who.path).unwrap();
    db.execute(
        "UPDATE council_chat_messages SET created_ms=0 WHERE id=?",
        [field(&saved, "entryId").unwrap()],
    )
    .unwrap();
    drop(db);
    let (replayed, job) = send(&who, input("interrupted")).await.unwrap();
    assert_eq!(saved, replayed);
    assert!(job.is_none());
    assert_eq!(
        settled(&who, field(&saved, "entryId").unwrap())
            .await
            .last()
            .unwrap()["state"],
        "unknown"
    );
    assert_eq!(posts(&server).len(), 2);
    sign_out().await;
}

#[tokio::test]
async fn enabled_cli_models_are_selectable_and_removed_models_fail_closed() {
    let _home = TestHome::new("chat-cli");
    let (_server, mock, who) = start().await;
    let mut cli = model("opencode-go/mini");
    cli["provider"] = "opencode-cli".into();
    let name = "opencode-cli/opencode-go/mini";
    mock.default_data(
        "list_models",
        json!({"models":[model("worker"),cli],"defaultModel":name,"isScoped":false}),
    );
    let board = call(
        &who,
        json!({"op":"setChatModel","revision":1,"requestId":"cli","model":name}),
    )
    .await
    .unwrap();
    assert_eq!(board["chat"]["models"], json!(["future/worker", name]));
    let target = bot::resolve(name).await.unwrap();
    assert_eq!(target.route.base_url, "stdio://opencode");
    assert_eq!(target.model_id, "opencode-go/mini");
    let (_, turn) = send(
        &who,
        json!({"op":"chat","revision":2,"requestId":"send-cli","text":"hello"}),
    )
    .await
    .unwrap();
    assert_eq!(turn.unwrap().model, name);
    mock.default_data(
        "list_models",
        json!({"models":[model("worker")],"defaultModel":"future/worker","isScoped":false}),
    );
    assert!(bot::resolve(name).await.is_err());
    sign_out().await;
}
