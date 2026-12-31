use super::*;
use crate::remote::test_support::MockPlatform;

fn planner(host: &MockPlatform) -> Planner {
    let port = host.url().rsplit(':').next().unwrap();
    Planner::new(&format!("{port}/example/model")).unwrap()
}
fn call(name: &str, args: Value) -> Value {
    json!({"id":"a","type":"function","function":{"name":name,"arguments":args.to_string()}})
}
fn response(name: &str, args: Value) -> Value {
    json!({"choices":[{"message":{"tool_calls":[call(name,args)]}}]})
}
fn docs() -> Vec<Input> {
    vec![Input {
        id: "private-id".into(),
        workspace: Some("Example".into()),
        title: "past work".into(),
        turns: vec!["一".repeat(400), "real need".into(), "late detail".into()],
        incremental: false,
    }]
}
const URL: &str = "/v1/chat/completions";

#[tokio::test]
async fn replays_tool_read_and_saves_only_valid_batch_members() {
    let host = MockPlatform::start().await;
    host.push(URL, 200, response("read", json!({"sessions":[1],"page":1})));
    host.push(
        URL,
        200,
        response(
            "finish",
            json!({"groups":[{"name":"Studio", "sessions":[1]}]}),
        ),
    );
    let model = planner(&host);
    let groups = model
        .plan(&docs(), &["Studio".into()], || std::future::ready(Ok(())))
        .await
        .unwrap();
    assert_eq!(groups.groups[0].ids, ["private-id"]);
    let requests = host.requests();
    assert_eq!(requests.len(), 2);
    for (_, path, request) in &requests {
        assert_eq!(path, URL);
        assert!(!request.contains("private-id") && !request.contains("not-shared"));
        let body: Value = serde_json::from_str(request).unwrap();
        let index: Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let summary = &index["sessions"][0];
        assert_eq!(summary["workspace"], "Example");
        assert_eq!(
            summary["userInputs"],
            json!(["一".repeat(400), "real need"])
        );
        assert_eq!(summary["available"], 3);
        assert!(!index.to_string().contains("late detail"));
    }
    let v: Value = serde_json::from_str(&requests[1].2).unwrap();
    assert_eq!(v["messages"][3]["role"], "tool");
    assert_eq!(v["messages"][3]["tool_call_id"], "a");
    assert!(v["messages"][3]["content"]
        .as_str()
        .unwrap()
        .contains("late detail"));
    let mut combined = vec![cluster::Group {
        name: "STUDIO".into(),
        ids: vec!["first".into()],
    }];
    merge(&mut combined, groups.groups);
    merge(
        &mut combined,
        vec![cluster::Group {
            name: "Later".into(),
            ids: vec!["last".into()],
        }],
    );
    assert_eq!(combined.len(), 2);
    assert_eq!(combined[0].ids, ["first", "private-id"]);
}

#[tokio::test]
async fn no_unbounded_retry_no_redirect_and_no_read_after_cancellation() {
    for spec in [
        "missing",
        "0/name",
        "https://host/other",
        "11/",
        "11/unsafe model",
    ] {
        assert!(Planner::new(spec).is_err());
    }
    let host = MockPlatform::start().await;
    let model = planner(&host);
    assert!(model
        .plan(&[], &[], || std::future::ready(Ok(())))
        .await
        .unwrap()
        .groups
        .is_empty());
    host.push(URL, 200, response("read", json!({"sessions":[1]})));
    let mut remaining = 1;
    let result = model
        .plan(&docs(), &[], || {
            remaining -= 1;
            std::future::ready(if remaining == 0 {
                Ok(())
            } else {
                Err("revoked".into())
            })
        })
        .await;
    assert_eq!(result.err().as_deref(), Some("revoked"));
    assert_eq!(host.requests().len(), 1);
    for _ in 0..6 {
        host.push(URL, 200, response("shell", json!({})));
    }
    assert!(model
        .plan(&docs(), &[], || std::future::ready(Ok(())))
        .await
        .is_err());
    assert_eq!(host.requests().len(), 7);
    for (status, body) in [
        (302, json!({})),
        (500, json!({})),
        (200, json!({"choices":[{"finish_reason":"length"}]})),
        (200, json!({"pad":"x".repeat(530000)})),
    ] {
        host.push(URL, status, body);
        assert!(model.reply(&[]).await.is_err());
    }
    assert!(model
        .plan(&docs(), &["x".repeat(140000).as_str().into()], || {
            std::future::ready(Ok(()))
        })
        .await
        .is_err());
    assert_eq!(host.requests().len(), 11);
}

#[test]
fn reject_ambiguous_or_unsafe_writes_as_a_unit() {
    assert!(finish(&docs(), vec![], vec![]).is_err());
    assert!(finish(&docs(), vec![], vec![1, 1]).is_err());
    assert!(Planner::parse(Ok("8080/local".into())).unwrap().is_some());
    assert!(Planner::parse(Err(std::env::VarError::NotUnicode("bad".into()))).is_err());
    for g in [
        json!([{"name":"new","sessions":[0]}]),
        json!([{"name":"new","sessions":[2]}]),
        json!([{"name":"new","sessions":[1,1]}]),
        json!([{"name":"new","sessions":[]}]),
        json!([{"name":"../sensitive","sessions":[1]}]),
        json!([{"name":"","sessions":[1]}]),
        json!([{"name":"new","sessions":[1]},{"name":"NEW","sessions":[1]}]),
    ] {
        assert!(turn(
            &docs(),
            json!([call("finish", json!({"groups":g}))]),
            &mut vec![]
        )
        .is_err());
    }
    assert!(turn(
        &docs(),
        json!([call("read", json!({"sessions":[1,2]}))]),
        &mut vec![]
    )
    .is_err());
    assert!(turn(&docs(), json!([call("finish", json!(false))]), &mut vec![]).is_err());
    assert!(turn(
        &docs(),
        json!([call("finish", json!({"groups":[],"defer":[1]}))]),
        &mut vec![]
    )
    .unwrap()
    .unwrap()
    .groups
    .is_empty());
}

#[tokio::test]
async fn discovery_proposes_then_periodic_filing_commits_with_the_same_planner() {
    use super::super::{begin, organize, page, scan_with};
    use crate::council::{account, ledger, mutate, open};
    use crate::test_support::agent::{get_state_payload, mock_agent, TestHome};
    let _home = TestHome::new("council-model-loop");
    let platform = MockPlatform::start().await;
    crate::auth_store::set_future_login("plan-tool", &format!("{}/api", platform.url())).unwrap();
    platform.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"id","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        account::remember(tx, &who)?;
        tx.execute("UPDATE council_settings SET enabled=1", [])
            .unwrap();
        Ok(())
    })
    .unwrap();
    let mock = mock_agent();
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    mock.default_data("get_session_presence",json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":11}]}));
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = "none".into();
    mock.default_data("get_state", state);
    let entry = json!({"id":"u","kind":"user","role":"user","createdAtMs":1,"blocks":[{"kind":"text","text":"第 12 期封面再亮一点"}],"run":{"status":"completed"}});
    let row = json!({"total":1,"nextOffset":1,"entries":[entry]});
    mock.default_data("get_session_entries", row.clone());
    let finish = response(
        "finish",
        json!({"groups":[{"name":"山行春刊","sessions":[1]}]}),
    );
    // Explicit discovery is allowed to review a single conversation.
    let generation = begin(&mut db, "restart", "").unwrap().unwrap();
    // A revision change between overview and local tool context must stop
    // before any model request, rather than exposing a newer conversation.
    let mut stale = super::super::Inventory::default();
    stale.add(
        "s",
        history::Read {
            title: String::new(),
            cwd: "/tmp".into(),
            turns: vec!["开头".repeat(500), "第二条".into(), "第三条".into()],
            messages: 3,
            partial: false,
            stamp: Some("stamp".into()),
            assign: Some("assign".into()),
            version: "old".into(),
            live: String::new(),
        },
    );
    assert_eq!(stale.docs[0].turns.len(), 2);
    assert_eq!(stale.docs[0].turns[0].chars().count(), 480);
    let review = super::super::Review {
        existing: vec![],
        reserved: HashSet::new(),
        target: None,
        revision: None,
    };
    assert_eq!(
        stale
            .plan(
                &who,
                &generation,
                &super::super::Counts::default(),
                Some(planner(&platform)),
                review
            )
            .await
            .err()
            .as_deref(),
        Some("COUNCIL_STALE")
    );
    // One usable chat plus four that have vanished since enumeration. The
    // scanner has to carry the first chat over the four-read boundary.
    let batch:Vec<_>=["s","gone1","gone2","gone3","gone4"].into_iter().map(|id|json!({"id":id,"cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123})).collect();
    mock.push_data("list_sessions", json!({"sessions":batch}));
    let turn = |id: &str, text: &str| json!({"id":id,"kind":"user","role":"user","createdAtMs":1,"blocks":[{"kind":"text","text":text}],"run":{"status":"completed"}});
    let deep = json!({"total":3,"nextOffset":3,"entries":[turn("open", "第 12 期封面再亮一点"), turn("second", "请确认颜色"), turn("last", "山行春刊") ]});
    mock.push_data("get_session_entries", deep.clone());
    mock.push_data("get_session_entries", deep);
    platform.push(
        URL,
        200,
        response("read", json!({"sessions":[1], "turn":3})),
    );
    platform.push(URL, 200, finish.clone());
    scan_with(&who, &generation, Some(planner(&platform)))
        .await
        .unwrap();
    let (_, groups) = page(&db, 0).unwrap();
    assert_eq!(groups[0].name, "山行春刊");
    let calls = platform
        .requests()
        .into_iter()
        .filter(|(_, path, _)| path == URL)
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].2.contains("山行春刊"));
    assert!(calls[1].2.contains("山行春刊"));
    // A page with only one actionable session left is still usable for an
    // explicit singleton review, but not for a startup project.
    for minimum in [3, 1] {
        db.execute(
            "UPDATE council_discovery SET counters=json_set(counters,'$.minNewSessions',?)",
            [minimum],
        )
        .unwrap();
        let page = super::super::request(
            who.clone(),
            json!({"action":"poll","generation":generation}),
            true,
        )
        .await
        .unwrap();
        assert_eq!(page["discovery"]["stale"], i32::from(minimum == 3));
        assert_eq!(
            page["discovery"]["groups"].as_array().unwrap().len(),
            usize::from(minimum == 1)
        );
    }
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    mutate(&mut db, |tx| organize::configure(tx, true)).unwrap();
    let configured = || Ok(Some(planner(&platform)));
    let initial_calls = platform.requests().len();
    organize::tick_with(&who, configured).await.unwrap();
    assert_eq!(platform.requests().len(), initial_calls);
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    db.execute_batch("DELETE FROM council_suggestions;UPDATE council_discovery SET generation='later',state='ready',counters='{}';UPDATE council_organizer SET started=0").unwrap();
    // A bare title without user text is not enough to file anything.
    mock.push_data(
        "get_session_entries",
        json!({"total":0,"entries":[],"nextOffset":0}),
    );
    let before = platform.requests().len();
    organize::tick_with(&who, configured).await.unwrap();
    assert_eq!(before, platform.requests().len());
    db.execute("UPDATE council_organizer SET started=0", [])
        .unwrap();
    platform.push(URL, 500, json!({}));
    assert!(organize::tick_with(&who, configured).await.is_err());
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    db.execute("UPDATE council_organizer SET started=0", [])
        .unwrap();
    // A protected destination cannot be cloned as a new project.
    db.execute(
        "INSERT INTO council_projects VALUES('p',1,'Paused','','','', 'decisions',1)",
        [],
    )
    .unwrap();
    platform.push(
        URL,
        200,
        response(
            "finish",
            json!({"groups":[{"name":"Paused","sessions":[1]}]}),
        ),
    );
    organize::tick_with(&who, configured).await.unwrap();
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    db.execute("UPDATE council_organizer SET started=0", [])
        .unwrap();
    let calls = platform.requests().len();
    organize::tick_with(&who, configured).await.unwrap();
    assert_eq!(platform.requests().len(), calls);
    db.execute_batch(
        "UPDATE council_organizer SET started=0;UPDATE council_projects SET paused=0;",
    )
    .unwrap();
    platform.push(URL, 200, finish);
    mock.push_data("get_session_entries", row.clone());
    mock.push_data(
        "get_session_entries",
        json!({"entries":[],"nextOffset":1,"total":1}),
    );
    mock.push_data("get_session_entries", row);
    organize::tick_with(&who, configured).await.unwrap();
    let after = ledger::membership(&db).unwrap();
    assert_eq!(after["projects"][0]["name"], "山行春刊");
    assert_eq!(after["projects"][0]["sessionIds"], json!(["s"]));
    // Once filed, even a new revision must not prompt the model or reread history.
    let calls = platform.requests().len();
    let reads = mock.requests_of("get_session_entries").len();
    mock.default_data("get_session_presence", json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":14}]}));
    db.execute("UPDATE council_organizer SET started=0", [])
        .unwrap();
    organize::tick_with(&who, configured).await.unwrap();
    assert_eq!(mock.requests_of("get_session_entries").len(), reads);
    assert_eq!(platform.requests().len(), calls);
    assert_eq!(ledger::membership(&db).unwrap(), after);
    assert!(begin(&mut db, "restart", &generation).unwrap().is_none());
    let again = begin(&mut db, "restart", "later").unwrap().unwrap();
    scan_with(&who, &again, Some(planner(&platform)))
        .await
        .unwrap();
    assert!(page(&db, 0).unwrap().1.is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    account::sign_out().await;
    crate::auth_store::clear_future_key().unwrap();
}

#[test]
fn planner_requests_only_projects_and_deferrals() {
    let schema = tools();
    let fields = schema[1]["function"]["parameters"]["properties"]
        .as_object()
        .unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields.contains_key("groups") && fields.contains_key("defer"));
    assert!(!SYSTEM.contains("workstreams"));
}

#[test]
fn later_turn_is_addressable_even_after_a_long_first_message() {
    let mut conversations = docs();
    conversations[0].turns[0] = "雪".repeat(5000);
    let read_turn = |n| {
        read(
            &conversations,
            Read {
                page: 0,
                sessions: vec![1],
                turn: Some(n),
            },
        )
    };
    assert!(read_turn(0).is_err());
    assert!(read_turn(4).is_err());
    assert_eq!(read_turn(3).unwrap()[0]["user"], "late detail");
    let prior = Plan {
        groups: vec![cluster::Group {
            name: "Studio".into(),
            ids: vec!["a".into(), "b".into()],
        }],
    };
    for existing in [vec![], vec![Target::from("Studio")]] {
        let names = prior.targets(&existing);
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "Studio");
    }
}

#[tokio::test]
async fn combined_local_and_decider_paths_discover_new_names_but_never_reassign_abstentions() {
    use super::super::{begin, organize, page, scan_with};
    use crate::council::{account, ledger, open, store_bound};
    use crate::test_support::agent::{get_state_payload, mock_agent, TestHome};
    let _home = TestHome::new("combined-council");
    let server = MockPlatform::start().await;
    crate::remote::test_support::sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"planner","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    store_bound(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":1}),
        true,
        Some(&who),
        &[],
    )
    .unwrap();
    db.execute_batch("UPDATE council_decider SET enabled=1; INSERT INTO council_projects VALUES('p',1,'Atlas','','','','decisions',0)").unwrap();
    let mock = mock_agent();
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    mock.default_data("get_session_presence",json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":11}]}));
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = "none".into();
    mock.default_data("get_state", state);
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"entries":[{"id":"u","kind":"user","role":"user","createdAtMs":1,"blocks":[{"kind":"text","text":"Prepare notes for the new issue"}],"run":{"status":"completed"}}]}));
    let vote = |name: &str| {
        server.push(
            "/api/v1/systemone",
            200,
            json!({"answers":{"q0":{"probabilities":{"o0":0,"abstain":1}}}}),
        );
        server.push(
            URL,
            200,
            response("finish", json!({"groups":[{"name":name,"sessions":[1]}]})),
        );
    };
    vote("Spring");
    // Explicit discovery is allowed to review a single conversation.
    let generation = begin(&mut db, "restart", "").unwrap().unwrap();
    scan_with(&who, &generation, Some(planner(&server)))
        .await
        .unwrap();
    assert_eq!(page(&db, 0).unwrap().1[0].name, "Spring");
    db.execute_batch("UPDATE council_organizer SET enabled=1")
        .unwrap();
    let initial_calls = server.requests().len();
    organize::tick_with(&who, || Ok(Some(planner(&server))))
        .await
        .unwrap();
    assert_eq!(server.requests().len(), initial_calls);
    db.execute_batch("DELETE FROM council_suggestions;UPDATE council_discovery SET generation='later',state='ready',counters='{}';UPDATE council_organizer SET started=0").unwrap();
    vote("Atlas");
    organize::tick_with(&who, || Ok(Some(planner(&server))))
        .await
        .unwrap();
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    account::sign_out().await;
}

#[tokio::test]
async fn every_window_uses_the_same_global_catalog_in_both_guided_routes() {
    use super::super::{begin, Counts, Inventory, Review};
    use crate::council::{account, open, store_bound};
    use crate::test_support::agent::TestHome;
    let _home = TestHome::new("council-global-overview");
    let server = MockPlatform::start().await;
    crate::remote::test_support::sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"overview","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    store_bound(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":1}),
        true,
        Some(&who),
        &[],
    )
    .unwrap();
    db.execute_batch("UPDATE council_decider SET enabled=1,revision=7")
        .unwrap();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut inventory = Inventory::default();
    for (n, label, proposal) in [
        (BATCH, "Atlas", "FirstWindowOnly"),
        (3, "OrbitDesk", "OrbitDesk"),
    ] {
        let mut answers = json!({});
        for i in 0..n {
            let id = format!("private-{label}-{i}");
            inventory.add(
                &id,
                history::Read {
                    title: id.clone(),
                    cwd: "/tmp".into(),
                    turns: vec!["Prepare the report".into(), format!("Project {label}")],
                    messages: 2,
                    partial: false,
                    stamp: Some("stamp".into()),
                    assign: Some("assign".into()),
                    version: "version".into(),
                    live: String::new(),
                },
            );
            answers[format!("q{i}")] = json!({"probabilities":{"o0":0,"o1":0,"abstain":1}});
        }
        server.push("/api/v1/systemone", 200, json!({"answers":answers}));
        server.push(
            URL,
            200,
            response(
                "finish",
                json!({"groups":[{"name":proposal,"sessions":(1..=n).collect::<Vec<_>>()}]}),
            ),
        );
    }
    let review = Review {
        existing: vec![],
        reserved: HashSet::new(),
        target: None,
        revision: Some(7),
    };
    let (plan, inventory) = inventory
        .plan(
            &who,
            &generation,
            &Counts::default(),
            Some(planner(&server)),
            review,
        )
        .await
        .unwrap();
    assert_eq!(inventory.versions.len(), BATCH + 3);
    assert_eq!(plan.groups[0].name, "FirstWindowOnly");
    assert_eq!(plan.groups[1].ids.len(), 3);
    let mut routes = vec![];
    for (_, route, raw) in server.requests() {
        if route != URL && route != "/api/v1/systemone" {
            continue;
        }
        let req: Value = serde_json::from_str(&raw).unwrap();
        let names = if route == URL {
            let prompt: Value =
                serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
            prompt["existing"].clone()
        } else {
            json!([
                req["state"]["projects"]["#1"],
                req["state"]["projects"]["#2"]
            ])
        };
        assert_eq!(names[0]["name"], "Atlas");
        assert_eq!(names[1]["name"], "OrbitDesk");
        assert!(!raw.contains("FirstWindowOnly") && !raw.contains("private-"));
        routes.push(route);
    }
    assert_eq!(routes, ["/api/v1/systemone", URL, "/api/v1/systemone", URL]);
    account::sign_out().await;
}

#[test]
fn an_unnamed_chat_does_not_send_its_internal_key_as_the_title() {
    let row = history::Read {
        title: "fallback-id".into(),
        cwd: "/home/person/Atlas".into(),
        turns: vec!["Choose a cover".into()],
        messages: 1,
        partial: false,
        stamp: None,
        assign: None,
        version: "private".into(),
        live: String::new(),
    };
    let input = Input::from_history("fallback-id".into(), &row);
    assert!(input.title.is_empty());
    let transmitted = catalog(&[input], &[]).to_string();
    assert!(
        transmitted.contains("Atlas")
            && !transmitted.contains("fallback-id")
            && !transmitted.contains("person")
    );
}
