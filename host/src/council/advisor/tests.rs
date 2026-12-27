use super::*;
use crate::council::{account, consent, decisions, now, open, store, store_bound};
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::TestHome;

const ENDPOINT: &str = "/api/v1/systemone";

// Real account binding, consent, reservation, serialization and decoding;
// the profile and every Decider response come from an isolated loopback mock.
async fn setup() -> (MockPlatform, Account, i64) {
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"advisor-test","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    store_bound(
        &mut db,
        &json!({"op":"enable","enabled":true,"nowMs":now(),"requestId":"on"}),
        true,
        Some(&who),
        &[],
    )
    .unwrap();
    let initial = decisions::snapshot(&db).unwrap();
    store(
        &mut db,
        &json!({"op":"setDecider","enabled":true,"revision":initial["revision"],"nowMs":now(),"requestId":"allow"}),
        true,
    )
    .unwrap();
    let revision = consent(&db).unwrap().unwrap();
    (server, who, revision)
}

fn reply(server: &MockPlatform, count: usize, chosen: Option<usize>) {
    let mut probabilities = json!({"abstain":u8::from(chosen.is_none())});
    for i in 0..count {
        probabilities[format!("o{i}")] = u8::from(chosen == Some(i)).into();
    }
    server.push(
        ENDPOINT,
        200,
        json!({"answers":{"q0":{"probabilities":probabilities}}}),
    );
}

fn sent(server: &MockPlatform) -> Vec<Value> {
    server
        .requests()
        .into_iter()
        .filter(|(_, path, _)| path == ENDPOINT)
        .map(|(_, _, body)| serde_json::from_str(&body).unwrap())
        .collect()
}

fn request() -> Value {
    json!({"op":"suggest", "phase":"review", "intent":"delegate", "scopeId":"private-scope",
        "text":"<file name=\"budget\">private contents</file> Review the cover /private/notes GH_TOKEN=secret",
        "accept":"private acceptance"})
}

fn view() -> Value {
    json!({
        "projects":[
            {"id":"private-a","name":"Atlas","goal":"private goal","paused":false,"sessionIds":[]},
            {"id":"private-b","name":"Spring issue","paused":false,"sessionIds":["private-s","private-t"]},
            {"id":"private-c","name":"Other","paused":false,"sessionIds":["private-u"]},
            {"id":"private-d","name":"Paused","paused":true},
            {"id":"private-e","name":"/private/docs","paused":false}
        ],
        "sessions":[
            {"id":"private-u","title":"Another project","status":"idle","submitStamp":"private-stamp"},
            {"id":"private-s","title":"Printers","status":"idle","submitStamp":"private-stamp","cwd":"/private/home"},
            {"id":"private-t","title":"Cover","status":"completed","submitStamp":"private-stamp","summary":"private reply"}
        ],
        "models":["private-host/small","private-host/large","private-host/offline","private-host/wrong","private-host/unconfigured","codex-cli/code"],
        "policy":{"mode":"suggest","profiles":[
            {"model":"private-host/small","phases":["plan","review"],"localOnly":false},
            {"model":"private-host/missing","phases":["review"],"localOnly":false},
            {"model":"private-host/offline","phases":["review"],"localOnly":true},
            {"model":"private-host/wrong","phases":["implement"],"localOnly":false},
            {"model":"private-host/large","phases":["review"],"localOnly":false}
        ]},
        "entries":[{"title":"private brief"}],"memories":[{"text":"private memory"}]
    })
}

fn no_match() -> Value {
    json!({"reason":"none","alternatives":[],"model":"private-host/small"})
}

#[tokio::test]
async fn resolves_only_the_tied_projects_then_only_that_projects_safe_conversations() {
    let _home = TestHome::new("advisor-tie");
    let (server, who, revision) = setup().await;
    let mut suggestion = json!({"reason":"ambiguous","alternatives":["private-b","private-a"],"model":"private-host/small"});
    let mut req = request();
    req["references"] = json!([]);
    reply(&server, 2, Some(1));
    reply(&server, 2, Some(1));
    refine(&who, revision, &req, &view(), &mut suggestion)
        .await
        .unwrap();
    assert_eq!(
        suggestion,
        json!({"reason":"ambiguous","alternatives":[],"projectId":"private-b","sessionId":"private-t","decider":true})
    );
    let calls = sent(&server);
    assert_eq!(calls.len(), 2);
    for call in &calls {
        assert_eq!(
            call["state"],
            json!({"phase":"review","text":"Review the cover"})
        );
        assert!(!call.to_string().contains("private"));
        assert!(!call.to_string().contains("secret"));
    }
    let projects = &calls[0]["questions"]["q0"]["criteria"];
    assert_eq!(projects["o0"], "Atlas");
    assert_eq!(projects["o1"], "Spring issue");
    let titles = &calls[1]["questions"]["q0"]["criteria"];
    assert_eq!(titles["o0"], "Printers");
    assert_eq!(titles["o1"], "Cover");
}

#[tokio::test]
async fn a_new_session_can_get_a_phase_model_only_from_the_configured_available_pool() {
    let _home = TestHome::new("advisor-new");
    let (server, who, revision) = setup().await;
    let mut view = view();
    // Neither the raw profile nor an ordering signal derived from historical
    // costs/outcomes may leave the host, even with Decider enabled.
    view["modelStats"] = json!([
        {"model":"private-host/large","phase":"review","attempts":16,"verified":16,"knownCosts":16,"totalCostMicros":8123456},
        {"model":"private-host/small","phase":"review","attempts":16,"failed":16,"knownCosts":0}
    ]);
    let mut suggestion = no_match();
    reply(&server, 3, Some(1));
    reply(&server, 2, None);
    reply(&server, 2, Some(1));
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(
        suggestion,
        json!({"projectId":"private-b","reason":"none","alternatives":[],"model":"private-host/large","decider":true})
    );
    let calls = sent(&server);
    assert_eq!(calls.len(), 3);
    assert!(!json!(calls).to_string().contains("private"));
    let choices = &calls[2]["questions"]["q0"]["criteria"];
    assert_eq!(choices["o0"], "small");
    assert_eq!(choices["o1"], "large");
    assert!(choices.get("o2").is_none());

    view["policy"]["mode"] = "auto".into();
    let mut req = request();
    req["references"] = json!([{"title":"private title","id":"private-ref"}]);
    let baseline = json!({"reason":"reference","projectId":"private-b","alternatives":[],"model":"private-host/small"});
    for vote in [None, Some(0), Some(1)] {
        reply(&server, 2, vote);
        let mut suggestion = baseline.clone();
        refine(&who, revision, &req, &view, &mut suggestion)
            .await
            .unwrap();
        if vote == Some(1) {
            assert_eq!(suggestion["model"], "private-host/large");
            assert_eq!(suggestion["projectId"], "private-b");
            assert_eq!(suggestion["decider"], true);
        } else {
            assert_eq!(suggestion, baseline);
        }
    }
    let calls = sent(&server);
    assert_eq!(calls.len(), 6);
    for call in &calls[2..] {
        assert_eq!(
            call["state"],
            json!({"phase":"review","text":"Review the cover"})
        );
        assert_eq!(&call["questions"]["q0"]["criteria"], choices);
    }
    let encoded = json!(calls).to_string();
    for forbidden in ["private", "modelStats", "knownCosts", "8123456"] {
        assert!(!encoded.contains(forbidden));
    }
}

#[tokio::test]
async fn explicit_targets_are_never_replaced_and_references_cannot_break_ties() {
    let _home = TestHome::new("advisor-bound");
    let (server, who, revision) = setup().await;
    let mut view = view();
    view["policy"]["mode"] = "fixed".into();
    let mut explicit = request();
    explicit["projectId"] = "private-b".into();
    let mut referenced = request();
    referenced["references"] = json!([{"id":"ref","title":"private title"}]);
    let mut targeted = request();
    targeted["sessionId"] = "private-s".into();
    for (req, mut suggestion) in [
        (explicit.clone(), no_match()),
        (targeted, no_match()),
        (referenced.clone(), no_match()),
        (
            referenced.clone(),
            json!({"reason":"reference","projectId":"private-b"}),
        ),
        (
            referenced.clone(),
            json!({"reason":"reference","projectId":"private-b","sessionId":"private-s"}),
        ),
        (
            referenced,
            json!({"reason":"ambiguous","alternatives":["private-a","private-b"]}),
        ),
        (
            request(),
            json!({"reason":"ambiguous","alternatives":["private-a","private-d"]}),
        ),
        (
            request(),
            json!({"reason":"ambiguous","alternatives":["private-a","gone"]}),
        ),
        (
            request(),
            json!({"reason":"ambiguous","alternatives":["private-a","private-e"]}),
        ),
    ] {
        let old = suggestion.clone();
        refine(&who, revision, &req, &view, &mut suggestion)
            .await
            .unwrap();
        assert_eq!(suggestion, old);
    }
    let mut paused = json!({"reason":"name","projectId":"private-d"});
    assert_eq!(
        refine(&who, revision, &request(), &view, &mut paused)
            .await
            .unwrap_err(),
        "COUNCIL_PAUSED"
    );
    assert!(sent(&server).is_empty());
    let mut suggestion = json!({"reason":"explicit","projectId":"private-b"});
    reply(&server, 2, Some(0));
    refine(&who, revision, &explicit, &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(
        suggestion,
        json!({"reason":"explicit","projectId":"private-b","sessionId":"private-s","decider":true})
    );
}

#[tokio::test]
async fn indistinguishable_or_unresolved_ties_stay_manual_and_large_pools_are_not_truncated() {
    let _home = TestHome::new("advisor-manual");
    let (server, who, revision) = setup().await;
    let mut view = view();
    let baseline = json!({"reason":"ambiguous","alternatives":["private-a","private-b"]});
    let mut suggestion = baseline.clone();
    reply(&server, 2, None);
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(suggestion, baseline);
    view["projects"][1]["name"] = "  ATLAS  ".into();
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(suggestion, baseline);

    view["policy"]["mode"] = "fixed".into();
    view["projects"] = Value::Array(
        (0..255)
            .map(|i| json!({"id":format!("p{i}"), "name":format!("Edition {i}"), "paused":false}))
            .collect(),
    );
    let mut suggestion = no_match();
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(suggestion, no_match());
    assert_eq!(sent(&server).len(), 1);
    view["projects"].as_array_mut().unwrap().pop();
    reply(&server, 254, Some(253));
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(suggestion["projectId"], "p253");
    assert_eq!(sent(&server).len(), 2);
}

#[test]
fn continuation_needs_a_verified_idle_member_without_a_question_or_unsettled_send() {
    let mut view = view();
    let project = view["projects"][1].clone();
    let original = view["sessions"][1].clone();
    for (key, value) in [
        ("status", json!("unknown")),
        ("status", json!("waiting")),
        ("status", json!("approval")),
        ("status", json!("failed")),
        ("status", json!("running")),
        ("status", Value::Null),
        ("question", json!({"title":"open"})),
        ("submitStamp", Value::Null),
        ("submitStamp", json!(" ")),
        ("title", json!("private-s")),
        ("title", json!("C:\\private")),
        ("id", json!("unassigned")),
    ] {
        let mut row = original.clone();
        row[key] = value;
        view["sessions"] = json!([row]);
        assert!(sessions(&view, &project, false).is_empty(), "{row}");
    }
    view["sessions"] = json!([original]);
    for status in ["pending", "unknown"] {
        view["receipts"] = json!([{"sessionId":"private-s","status":status}]);
        assert!(sessions(&view, &project, false).is_empty());
    }
    view["receipts"] = json!([{"sessionId":"private-s","status":"accepted"}]);
    assert_eq!(
        sessions(&view, &project, false),
        [("private-s", "Printers".to_owned())]
    );
    assert!(sessions(&view, &project, true).is_empty());
    view["sessions"][0]["model"] = "codex-cli/code".into();
    assert!(sessions(&view, &project, true).is_empty());
    view["sessions"][0]["model"] = "host/small".into();
    assert_eq!(sessions(&view, &project, true).len(), 1);
}

#[test]
fn read_only_matches_phase_overrides_and_omits_cli_models() {
    let mut view = view();
    let mut req = request();
    let project = json!({"id":"private-a","participation":"lead"});
    assert!(read_only(&req, &view, Some(&project)));
    view["phasePreferences"] = json!([
        {"projectId":"private-b","phase":"review","participation":"lead"},
        {"projectId":"private-a","phase":"plan","participation":"lead"},
        {"projectId":"private-a","phase":"review","participation":"delegate"}
    ]);
    assert!(!read_only(&req, &view, Some(&project)));
    req["intent"] = "explore".into();
    assert!(read_only(&req, &view, Some(&project)));
    view["policy"]["profiles"]
        .as_array_mut()
        .unwrap()
        .push(json!({"model":"codex-cli/code","localOnly":false,"phases":["review"]}));
    assert_eq!(
        models(&req, &view, true),
        ["private-host/small", "private-host/large"]
    );
    assert_eq!(models(&req, &view, false).len(), 3);
}

#[tokio::test]
async fn abstention_revocation_or_later_error_preserves_host_advice() {
    let _home = TestHome::new("advisor-errors");
    let (server, who, revision) = setup().await;
    let mut view = view();
    view["policy"]["mode"] = "fixed".into();
    let mut suggestion = no_match();
    reply(&server, 3, None);
    refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .unwrap();
    assert_eq!(suggestion, no_match());
    reply(&server, 3, Some(1));
    server.push(ENDPOINT, 503, json!({}));
    assert!(refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .is_err());
    assert_eq!(suggestion, no_match());
    let mut db = open(&who.path).unwrap();
    store(&mut db, &json!({"op":"setDecider","enabled":false,"revision":revision,"nowMs":now(),"requestId":"off"}), true).unwrap();
    drop(db);
    assert!(refine(&who, revision, &request(), &view, &mut suggestion)
        .await
        .is_err());
    assert_eq!(suggestion, no_match());
    assert_eq!(sent(&server).len(), 3);
}

#[tokio::test]
async fn dispatch_uses_only_safe_distinguishable_model_labels_and_clean_user_text() {
    let _home = TestHome::new("advisor-model");
    let (server, who, revision) = setup().await;
    let mut req = request();
    req["op"] = "submit".into();
    req["projectId"] = "private-a".into();
    req["references"] = json!([{"title":"private reference"}]);
    let pool = ["private/A", "private/B"].map(String::from);
    for values in [
        vec![],
        vec![pool[0].clone()],
        vec![pool[0].clone(); 255],
        vec!["first/same".into(), "second/Same".into()],
        vec![
            pool[0].clone(),
            "invalid".into(),
            "C:/hidden".into(),
            "../hidden".into(),
            "host/key=protected".into(),
            "host/path/file".into(),
        ],
    ] {
        assert_eq!(
            choose_model(&who, revision, &req, &values).await.unwrap(),
            None
        );
    }
    for (key, value) in [
        ("sessionId", "assigned"),
        ("model", "host/pinned"),
        ("phase", "invalid"),
        ("text", "continue"),
    ] {
        let mut input = req.clone();
        input[key] = value.into();
        assert_eq!(
            choose_model(&who, revision, &input, &pool).await.unwrap(),
            None
        );
    }
    assert!(sent(&server).is_empty());
    reply(&server, 2, Some(1));
    let options = vec!["/private/path".into(), pool[0].clone(), pool[1].clone()];
    assert_eq!(
        choose_model(&who, revision, &req, &options)
            .await
            .unwrap()
            .as_deref(),
        Some("private/B")
    );
    let calls = sent(&server);
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["state"],
        json!({"phase":"review","text":"Review the cover"})
    );
    assert!(!calls[0].to_string().contains("private"));
    assert_eq!(calls[0]["questions"]["q0"]["criteria"]["o1"], "B");
    req["text"] = "字".repeat(1400).into();
    reply(&server, 2, None);
    assert_eq!(
        choose_model(&who, revision, &req, &pool).await.unwrap(),
        None
    );
    assert_eq!(sent(&server)[1]["state"]["text"], "字".repeat(1024));
}
