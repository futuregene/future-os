use super::*;
use crate::test_support::agent::{mock_agent, MockAgentGuard};

const PRIMARY: &str = "POST /api/v1/systemone ";
const BACKUP: &str = "POST /api/v1/chat/completions ";

async fn fixture() -> (TcpListener, Account, i64, MockAgentGuard) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let ((who, rev), ()) = tokio::join!(login(&origin), async {
        let mut socket = incoming(&listener, "GET /client/v1/account/profile ").await;
        respond(&mut socket, json!({"user_id":"fixture","email":""})).await;
    });
    let mock = mock_agent();
    let model = |id: &str| json!({"provider":"future","id":id,"label":id,"supportsImages":false,"thinkingLevel":"default","contextWindow":12000,"isDefault":id=="default","recommended":false});
    mock.default_data("list_models",json!({"models":[model("default"),model("lead")],"defaultModel":"future/default","isScoped":false}));
    mock.default_data("list_sessions", json!({"sessions":[]}));
    let db = council::open(&who.path).unwrap();
    db.execute(
        "UPDATE council_chat_settings SET model='future/lead',revision=2",
        [],
    )
    .unwrap();
    (listener, who, rev, mock)
}

fn automatic(rev: i64) -> (Value, Value) {
    let req = json!({"automatic":true,"intake":"decider","deciderRevision":rev,"phase":"implement","text":"Compare the covers /private/notes"});
    let view = json!({"decider":{"enabled":true,"revision":rev},"projects":[{"id":"secret-project","paused":false,"name":"Atlas","sessionIds":["secret-id"],"goal":"private goal"}],"sessions":[{"id":"secret-id","title":"Covers","summary":"private reply"}]});
    (req, view)
}

fn completion(text: &str) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":text}}]})
}

// Only move the clock while a real HTTP request is outstanding. Keep the
// socket open: an early transport failure is not a timeout.
async fn elapse() {
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(3001)).await;
    tokio::time::resume();
}

#[tokio::test(start_paused = true)]
async fn foreground_budget_is_three_seconds_from_the_start_of_the_decision() {
    let start = tokio::time::Instant::now();
    assert_eq!(deadline() - start, Duration::from_secs(3));
}

#[tokio::test]
async fn slow_intake_asks_the_selected_lead_once_with_the_same_bounded_candidates() {
    let _home = TestHome::new("intake-slow-lead");
    let (listener, who, rev, mock) = fixture().await;
    let (req, view) = automatic(rev);
    let mut suggested = json!({});
    let (done, ()) = tokio::join!(
        council::advisor::automatic(&who, &req, &view, &mut suggested),
        async {
            let (_late, primary) = incoming_body(&listener, PRIMARY).await;
            elapse().await;
            let (mut socket, backup) =
                tokio::time::timeout(Duration::from_secs(2), incoming_body(&listener, BACKUP))
                    .await
                    .expect("a stalled Decider must hand off to the lead after 3s");
            assert_eq!(backup["model"], "lead");
            assert!(backup.get("tools").is_none());
            let input: Value =
                serde_json::from_str(backup["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(input["state"], primary["state"]);
            assert_eq!(input["questions"], primary["questions"]);
            assert!(
                !input.to_string().contains("private") && !input.to_string().contains("secret")
            );
            let answer =
                json!({"q0":{"o0":0,"o1":1,"o2":0,"abstain":0},"q1":{"o0":1,"o1":0,"abstain":0}});
            respond(&mut socket, completion(&answer.to_string())).await;
        }
    );
    done.unwrap();
    assert_eq!(suggested["intent"], "explore");
    assert_eq!(suggested["projectId"], "secret-project");
    assert_eq!(usage(&who), (2, 4));
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn chat_answers_before_slow_advice_and_replay_cannot_start_a_second_turn() {
    let _home = TestHome::new("chat-lead-timeout");
    let (listener, who, _, mock) = fixture().await;
    let db = council::open(&who.path).unwrap();
    db.execute_batch("INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('earlier','user','Which hall?',1,1,'sent');
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,reply_to) VALUES('reply','assistant','Hall A costs 3800.',2,1,'sent','earlier');").unwrap();
    let req = json!({"scopeId":who.scope,"op":"chat","routing":true,"automatic":true,"revision":2,"requestId":"once","text":"How much was the first hall?"});
    let sent = council::request(req.clone(), false).await.unwrap();
    // Either request can reach the socket first. Withhold the Decider reply
    // until after the chat has settled, well before its three-second deadline.
    let bound = tokio::time::Instant::now() + Duration::from_secs(2);
    let (first, second) = tokio::time::timeout_at(bound, async {
        let first = incoming_body(&listener, "POST ").await;
        let second = incoming_body(&listener, "POST ").await;
        (first, second)
    })
    .await
    .expect("lead and advice must overlap");
    let ((_late, primary), (mut socket, body)) = if first.1["model"] == "decider" {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(primary["model"], "decider");
    assert!(!primary.to_string().contains("3800"));
    let repeated = council::request(req.clone(), false).await.unwrap();
    assert_eq!(sent["receipt"], repeated["receipt"]);
    assert_eq!(body["model"], "lead");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["recent"][0]["answer"], "Hall A costs 3800.");
    assert_eq!(input["text"], req["text"]);
    assert!(input.get("routeHint").is_none());
    assert_eq!(input["dispatchAvailable"], true);
    respond(&mut socket, completion("3800")).await;
    tokio::time::timeout_at(bound, async {
        loop {
            let replies: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM council_chat_messages WHERE reply_to=? AND body='3800'",
                    [sent["receipt"]["entryId"].as_str().unwrap()],
                    |row| row.get(0),
                )
                .unwrap();
            if replies > 0 {
                assert_eq!(replies, 1);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(usage(&who), (1, 1));
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unavailable_or_revoked_backup_cannot_change_a_suggestion() {
    let _home = TestHome::new("intake-revoked");
    let (listener, who, rev, mock) = fixture().await;
    let (req, view) = automatic(rev);
    let db = council::open(&who.path).unwrap();
    for (i, sql) in [
        "UPDATE council_chat_settings SET model='other/private',revision=revision+1",
        "UPDATE council_chat_settings SET model='',revision=revision+1;UPDATE council_decider SET questions=5999",
        "UPDATE council_decider SET enabled=0,revision=revision+1",
    ].into_iter().enumerate() {
        db.execute("UPDATE council_decider SET questions=0", []).unwrap();
        let mut suggestion = json!({});
        let (done, ()) = tokio::join!(
            council::advisor::automatic(&who,&req,&view,&mut suggestion),
            async {
                let _late = incoming(&listener, PRIMARY).await;
                db.execute_batch(sql).unwrap();
                elapse().await;
            }
        );
        done.unwrap();
        assert!(suggestion.get("intent").is_none());
        assert_eq!(usage(&who).0, i as i64+1);
        assert!(tokio::time::timeout(Duration::from_millis(25),listener.accept()).await.is_err());
    }
    assert!(mock.requests_of("new_session").is_empty());
}

#[tokio::test]
async fn late_decider_and_malformed_or_stale_backups_cannot_retarget_work() {
    let _home = TestHome::new("intake-no-replay");
    let (listener, who, rev, mock) = fixture().await;
    let request = json!({"op":"submit","text":"Compare the covers","phase":"implement"});
    let options = ["vendor/small".to_owned(), "vendor/large".to_owned()];
    let db = council::open(&who.path).unwrap();
    db.execute("UPDATE council_chat_settings SET model=''", [])
        .unwrap();
    for (i, content) in [
        r#"{"q0":{"o0":0,"o1":1,"abstain":0}}"#,
        r#"{"q0":{"o0":0.45,"o1":0.55,"abstain":0}}"#,
        r#"{"q0":{"o0":0,"other":1,"abstain":0}}"#,
        r#"{"q0":{"o0":0,"o1":1,"abstain":0}}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let (choice, ()) = tokio::join!(
            council::advisor::choose_model(&who, rev, &request, &options),
            async {
                let mut late = incoming(&listener, PRIMARY).await;
                elapse().await;
                let (mut backup, body) = incoming_body(&listener, BACKUP).await;
                assert_eq!(body["model"], "default");
                assert!(body.get("tools").is_none());
                let other = json!({"answers":{"q0":{"probabilities":{"o0":1,"o1":0,"abstain":0}}}})
                    .to_string();
                let _ = late
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{other}",
                            other.len()
                        )
                        .as_bytes(),
                    )
                    .await;
                if i == 3 {
                    db.execute(
                        "UPDATE council_chat_settings SET revision=revision+1,model='future/lead'",
                        [],
                    )
                    .unwrap();
                }
                respond(&mut backup, completion(content)).await;
            }
        );
        match i {
            0 => assert_eq!(choice.unwrap().as_deref(), Some("vendor/large")),
            1 => assert_eq!(choice.unwrap(), None),
            _ => assert!(choice.is_err()),
        }
        assert_eq!(usage(&who), (2 * (i as i64 + 1), 2 * (i as i64 + 1)));
    }
    assert!(mock.requests_of("prompt").is_empty());
}
