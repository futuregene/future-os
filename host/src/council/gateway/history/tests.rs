use super::*;
use crate::test_support::agent::{
    get_state_payload, mock_agent, seed_thread, seed_workspace, Reply, TestHome,
};
use serde_json::{json, Value};

fn entry(id: &str, role: &str, text: &str) -> Value {
    json!({"id":id,"kind":role,"role":role,"createdAtMs":1,"blocks":[{"kind":"text","text":text}],"run":{"status":"completed"}})
}

fn rows(entries: Vec<Value>, next: i64, total: i64) -> Value {
    json!({"entries":entries,"nextOffset":next,"total":total,"hasMore":next<total})
}

#[tokio::test]
async fn catalogue_is_sanitized_and_not_limited_to_one_inbox_batch() {
    let _home = TestHome::new("discovery-catalogue");
    let mock = mock_agent();
    let expected: Vec<_> = (0..catalog::BATCH * 3 + 1)
        .map(|i| format!("row-{i}"))
        .collect();
    let summary = |id: &str, first: &str| json!({"id":id,"model":"future/test","firstMessage":first,"cwd":"/work","updatedAtMs":1,"isStreaming":false,"queryCount":1});
    let mut list: Vec<_> = expected.iter().map(|id| summary(id, "normal")).collect();
    list.extend([
        summary("row-1", "duplicate"),
        summary(" ", "bad"),
        summary("goal", "future_goal_turn_envelope"),
        summary("task", "future_tasks_run_envelope"),
    ]);
    mock.push_typed_data("list_sessions", json!({"sessions":list}));
    assert_eq!(ids().await.unwrap(), expected);
    let calls = mock.requests_of("list_sessions");
    assert_eq!(calls.len(), 1);
    assert!(calls[0].cwd.is_empty() && calls[0].limit.is_none());
}

#[tokio::test]
async fn complete_walk_keeps_only_visible_text_and_verification_reads_one_tail() {
    let _home = TestHome::new("discovery-walk");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    mock.default_data("get_state", current());
    let mut user = entry("u", "user", "Project Orion");
    user["blocks"] = json!([{"kind":"image"},{"kind":"text","text":"Project Orion"},{"kind":"text","text":"private prompt context"}]);
    let mut hidden = entry("h", "user", "secret");
    hidden["metadata"] = json!({"hidden":true});
    let mut withdrawn = entry("w", "user", "withdrawn");
    withdrawn["run"]["status"] = json!("withdrawn");
    let mut mixed = entry("mixed", "user", "system context");
    mixed["role"] = json!("system");
    let mut step = entry("step", "assistant", "");
    step["blocks"] = json!([{"kind":"reasoning","text":"private"},{"kind":"text","text":"A "},{"kind":"tool_call","arguments":{"input":"private"}},{"kind":"tool_result","text":"private"},{"kind":"text","text":"plan"}]);
    let last = entry("a", "assistant", "Done");
    mock.push_typed_data(
        "get_session_entries",
        rows(vec![user, hidden, withdrawn, mixed, step], 5, 11),
    );
    mock.push_data(
        "get_session_entries",
        rows(
            vec![
                entry("u", "user", "duplicate"),
                entry("b", "user", "Project Orion"),
                entry("t", "tool", "tool"),
                entry("sys", "system", "secret"),
                entry("e", "assistant", " "),
                last.clone(),
            ],
            11,
            11,
        ),
    );
    let row = read("s").await.unwrap().unwrap();
    assert_eq!(
        (row.user.as_str(), row.assistant.as_str()),
        ("Project Orion", "A plan\nDone")
    );
    assert_eq!(row.messages, 3);
    assert!(row.stamp.is_some() && !row.partial);
    mock.push_data("get_session_entries", rows(vec![], 11, 11));
    mock.push_typed_data("get_session_entries", rows(vec![last], 11, 11));
    assert_eq!(
        verify("s").await.unwrap(),
        Some((row.title, row.stamp, row.version))
    );
    let calls = mock.requests_of("get_session_entries");
    assert_eq!(
        calls.iter().map(|c| c.offset.unwrap()).collect::<Vec<_>>(),
        [0, 5, i64::MAX, 10]
    );
    assert!(calls[2..].iter().all(|c| c.limit == Some(1)));
    for name in ["list_sessions", "prompt", "new_session", "list_models"] {
        assert!(mock.requests_of(name).is_empty());
    }
}

fn fragment(text: &str, start: usize, end: usize) -> Value {
    json!({"entries":[],"total":1,"nextOffset":1,"hasMore":false,"fragment":{"ordinal":0,"entryId":"u","offset":start,"totalBytes":text.len(),"json":&text[start..end],"sha256":format!("{:x}",Sha256::digest(text))}})
}

#[tokio::test]
async fn reconstructs_fragments_but_invalid_or_partial_pages_never_pass() {
    let _home = TestHome::new("discovery-fragments");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    mock.default_data("get_state", current());
    let text = entry("u", "user", "build a telescope").to_string();
    let first = fragment(&text, 0, 10);
    let last = fragment(&text, 10, text.len());
    mock.push_typed_data("get_session_entries", first.clone());
    mock.push_typed_data("get_session_entries", last.clone());
    let row = read("s").await.unwrap().unwrap();
    assert_eq!(row.user, "build a telescope");
    assert!(row.stamp.is_none());
    assert_eq!(
        mock.requests_of("get_session_entries")[1].fragment_offset,
        Some(10)
    );
    mock.push_data("get_session_entries", rows(vec![], 1, 1));
    mock.push_data("get_session_entries", first.clone());
    assert_eq!(verify("s").await.unwrap().unwrap().1, None);
    for (key, value) in [("total", json!(2)), ("fragment", Value::Null)] {
        let mut broken = last.clone();
        broken[key] = value;
        mock.push_data("get_session_entries", first.clone());
        mock.push_data("get_session_entries", broken);
        assert_eq!(read("s").await.err().as_deref(), Some(UNAVAILABLE));
    }
    for broken in [
        rows(vec![], 0, 1),
        rows(vec![], 1, 1),
        json!({"entries":[],"truncated":true,"total":0}),
        json!({"entries":[]}),
        json!({}),
    ] {
        mock.push_data("get_session_entries", broken);
        assert!(read("s").await.is_err());
    }
    mock.push_data(
        "get_session_entries",
        rows(vec![entry("a", "user", "first")], 1, 2),
    );
    mock.push_data(
        "get_session_entries",
        rows(vec![entry("b", "assistant", "second")], 2, 3),
    );
    assert_eq!(read("s").await.err().as_deref(), Some(STALE));
    mock.push_data("get_session_entries", rows(vec![], 1, 1));
    mock.push_data("get_session_entries", rows(vec![], 1, 2));
    assert_eq!(verify("s").await.unwrap_err(), STALE);
    mock.push_data("get_session_entries", rows(vec![], 0, 2));
    assert_eq!(verify("s").await.unwrap_err(), STALE);
}

#[tokio::test]
async fn active_waiting_and_unbounded_chats_are_passive_not_omitted() {
    let _home = TestHome::new("discovery-passive");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let card = "```futureos-choice\noption: a | Yes\noption: b | No\n```";
    let answer = entry("a", "assistant", card);
    mock.default_data("get_state", current());
    mock.default_data("get_session_entries", rows(vec![answer], 1, 1));
    let row = read("s").await.unwrap().unwrap();
    assert_eq!(row.assistant, card);
    assert!(row.stamp.is_none());
    mock.push_data("get_session_entries", rows(vec![], 1, 1));
    assert_eq!(verify("s").await.unwrap().unwrap().1, None);
    for (field, value) in [
        ("isStreaming", json!(true)),
        ("pendingApprovals", json!([{}])),
        ("queuedCount", json!(1)),
        ("permissionLevel", json!("all")),
    ] {
        let mut busy = current();
        busy[field] = value;
        mock.default_data("get_state", busy);
        mock.default_data(
            "get_session_entries",
            rows(vec![entry("u", "user", "An active goal")], 1, 1),
        );
        let passive = read("s").await.unwrap().unwrap();
        assert_eq!(passive.user, "An active goal");
        assert!(passive.stamp.is_none());
        let n = mock.requests_of("get_session_entries").len();
        assert_eq!(
            verify("s").await.unwrap(),
            Some((row.title.clone(), None, row.version.clone()))
        );
        assert_eq!(mock.requests_of("get_session_entries").len(), n);
    }
}

#[tokio::test]
async fn never_publish_removed_foreign_or_replaced_histories() {
    let home = TestHome::new("discovery-fences");
    let mock = mock_agent();
    assert_eq!(verify(" bad").await.unwrap_err(), INVALID);
    assert_eq!(verify("s").await.unwrap_err(), UNAVAILABLE); // no revision
    let mut missing = presence();
    missing["sessions"][0]["status"] = json!("deleted");
    let mut reserved = presence();
    reserved["sessions"][0]["revision"] = json!(-1);
    for hidden in [missing.clone(), reserved] {
        mock.push_data("get_session_presence", hidden);
        assert!(verify("s").await.unwrap().is_none());
    }
    mock.default_data("get_session_presence", presence());
    mock.push(
        "get_state",
        Reply::RejectCode("session_not_found", "removed".into()),
    );
    assert!(read("s").await.unwrap().is_none());
    mock.push("get_state", Reply::Reject("private detail".into()));
    assert_eq!(verify("s").await.unwrap_err(), UNAVAILABLE);
    let mut bot = current();
    bot["createdBy"] = json!("bot");
    mock.push_data("get_state", bot.clone());
    assert!(read("s").await.unwrap().is_none());
    assert!(mock.requests_of("get_session_entries").is_empty());
    mock.default_data("get_state", current());
    mock.default_data("get_session_entries", rows(vec![], 0, 0));
    mock.push_data("get_state", current());
    mock.push_data("get_state", bot);
    assert!(read("s").await.unwrap().is_none());
    let mut restarted = current();
    restarted["agentInstanceId"] = json!("new");
    mock.push_data("get_state", current());
    mock.push_data("get_state", restarted);
    assert_eq!(read("s").await.err().as_deref(), Some(STALE));
    let version = verify("s").await.unwrap().unwrap().2;
    for key in ["databaseId", "restoreGeneration", "revision"] {
        let mut changed = presence();
        if key == "revision" {
            changed["sessions"][0][key] = json!(8);
        } else {
            changed[key] = json!("other");
        }
        mock.push_data("get_session_presence", presence());
        mock.push_data("get_session_presence", changed.clone());
        assert_eq!(read("s").await.err().as_deref(), Some(STALE));
        mock.push_data("get_session_presence", changed.clone());
        mock.push_data("get_session_presence", changed);
        assert_ne!(verify("s").await.unwrap().unwrap().2, version);
    }
    mock.push_data("get_session_presence", presence());
    mock.push_data("get_session_presence", missing);
    assert!(read("s").await.unwrap().is_none());
    let workspace = seed_workspace(home.path(), "archive");
    let thread = seed_thread(&workspace.id, Some("s"));
    crate::store::archive_thread(&thread.id).unwrap();
    assert!(verify("s").await.unwrap().is_none());
}

#[tokio::test]
async fn routine_excludes_non_user_work_active_sessions_and_partial_evidence() {
    let _home = TestHome::new("discovery-routine");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let summary = |id: &str, parent: Option<&str>, streaming: bool| json!({"id":id,"model":"future/test","cwd":"/work","updatedAtMs":1,"isStreaming":streaming,"queryCount":1,"parentSessionId":parent});
    mock.default_data("list_sessions", json!({"sessions":[summary("s",None,false),summary("stream",None,true),summary("child",Some("s"),false)]}));
    assert_eq!(catalogue(true).await.unwrap(), ["s"]);
    for (field, value) in [
        ("createdBy", json!("council")),
        ("createdBy", json!("task")),
        ("parentSessionId", json!("parent")),
        ("pendingApprovals", json!([{}])),
        ("isStreaming", json!(true)),
        ("queuedCount", json!(1)),
        ("sourceMeta", json!({"taskId":"t"})),
    ] {
        let mut state = current();
        state[field] = value;
        mock.push_data("get_state", state);
        assert!(routine("s", None).await.unwrap().is_none(), "{field}");
    }
    assert!(mock.requests_of("get_session_entries").is_empty());
    mock.default_data("get_state", current());
    let topic = entry("u", "user", "Project Orion");
    mock.push_data("get_session_entries", rows(vec![topic.clone()], 1, 65));
    let big = routine("s", None).await.unwrap().unwrap();
    assert!(big.partial && big.stamp.is_none() && big.user.is_empty());
    assert!(routine("s", Some(&big.version)).await.unwrap().is_none());
    assert_eq!(mock.requests_of("get_session_entries").len(), 1);
    let card = entry(
        "a",
        "assistant",
        "```futureos-choice\noption: a | Here\noption: b | There\n```",
    );
    mock.push_data("get_session_entries", rows(vec![topic.clone(), card], 2, 2));
    assert!(routine("s", None).await.unwrap().unwrap().stamp.is_none());
    mock.push_data("get_session_entries", rows(vec![topic], 1, 1));
    mock.push_data("get_state", current());
    let mut changed = current();
    changed["createdBy"] = json!("council");
    mock.push_data("get_state", changed);
    assert_eq!(routine("s", None).await.err().as_deref(), Some(STALE));
}

#[test]
fn sampling_is_bounded_utf8_safe_and_spans_the_whole_conversation() {
    let sample = || {
        let mut sample = Sample::default();
        for i in 0..=1001 {
            let text = format!(
                "goal-{i}:{}middle-{i}:{}end-{i}",
                "🌲树".repeat(450),
                "树🌲".repeat(450)
            );
            sample.user.push(&text);
            sample.assistant.push(&text);
        }
        assert!(sample.user.partial && sample.assistant.partial);
        assert_eq!(sample.user.count, 1002);
        (sample.user.finish(), sample.assistant.finish())
    };
    let result = sample();
    assert_eq!(sample(), result);
    assert!(result.0.len() + result.1.len() <= 32 * 1024);
    for excerpt in [result.0, result.1] {
        assert!(excerpt.starts_with("goal-0:"));
        assert!(excerpt.contains("middle-512:"));
        assert!(excerpt.ends_with("end-1001"));
    }
}

fn presence() -> Value {
    json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":7}]})
}

fn current() -> Value {
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = json!("workspace");
    state["sandboxTier"] = json!("manual");
    state
}

#[tokio::test]
async fn empty_session_has_a_stable_version_and_the_raw_gateway_stamp() {
    let _home = TestHome::new("discovery-empty");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    mock.default_data("get_state", current());
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
    let row = read("s").await.unwrap().unwrap();
    assert_eq!(row.title, "Typed Session");
    assert_eq!(row.cwd, "/tmp");
    assert_eq!(row.messages, 0);
    assert!(!row.partial);
    assert!(row.user.is_empty() && row.assistant.is_empty());
    assert_eq!(
        row.stamp,
        revision(
            "db",
            "gen",
            7,
            &serde_json::from_value(current()).unwrap(),
            None
        )
    );
    assert_eq!(
        verify("s").await.unwrap(),
        Some((row.title, row.stamp, row.version))
    );
}
