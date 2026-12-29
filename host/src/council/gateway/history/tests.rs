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
    let mut expected: Vec<_> = (0..catalog::BATCH * 3 + 1)
        .map(|i| format!("row-{i}"))
        .collect();
    let summary = |id: &str, first: &str| json!({"id":id,"model":"future/test","firstMessage":first,"cwd":"/work","updatedAtMs":1,"isStreaming":false,"queryCount":1});
    let mut list: Vec<_> = expected.iter().map(|id| summary(id, "normal")).collect();
    let mut child = summary("child", "normal");
    child["parentSessionId"] = json!("absent");
    list.extend([
        child,
        summary("row-1", "duplicate"),
        summary(" ", "bad"),
        summary("goal", "future_goal_turn_envelope"),
        summary("task", "future_tasks_run_envelope"),
    ]);
    mock.push_typed_data("list_sessions", json!({"sessions":list}));
    expected.sort();
    assert_eq!(ids().await.unwrap(), expected);
    let calls = mock.requests_of("list_sessions");
    assert_eq!(calls.len(), 1);
    assert!(calls[0].cwd.is_empty() && calls[0].limit.is_none());
}

#[tokio::test]
async fn task_bindings_exclude_renamed_and_reused_sessions_before_any_history_read() {
    let home = TestHome::new("discovery-task-bindings");
    let mock = mock_agent();
    let workspace = seed_workspace(home.path(), "work");
    let legacy = seed_thread(&workspace.id, Some("legacy"));
    let reused = seed_thread(&workspace.id, Some("reused"));
    let root = crate::future_home_root();
    let store = future_tasks::Store::open(&root).unwrap();
    let mut task = crate::test_support::tasks::task("daily");
    task.session_policy = future_tasks::SessionPolicy::Existing;
    task.thread_id = Some(reused.id);
    task.deleted_at = Some(5);
    store.insert_task(&task).unwrap();
    let ledger = rusqlite::Connection::open(future_tasks::store::store_path(&root)).unwrap();
    ledger
        .execute(
            "INSERT INTO task_runs(id,task_id,kind,origin,status,session_id,thread_id) VALUES
             ('a',?1,'manual','cli','completed','s',NULL),
             ('b',?1,'manual','ui','running','button',NULL),
             ('c',?1,'main','schedule','failed','timer',NULL),
             ('d',?1,'chain','chain','completed',NULL,?2)",
            rusqlite::params![task.id, legacy.id],
        )
        .unwrap();

    // No sourceMeta and no recognizable first message. A task can be renamed,
    // and the same title (including a timestamp) can belong to a real user.
    let tasks = ["s", "button", "timer", "legacy", "reused"];
    let summary = |id: &str| {
        json!({"id":id,"sessionName":"report · 2026-10-07 09:00","model":"future/test",
            "firstMessage":"Review the report","cwd":"/work","updatedAtMs":1,"isStreaming":false,"queryCount":1})
    };
    let list: Vec<_> = tasks.into_iter().chain(["human"]).map(summary).collect();
    mock.default_data("list_sessions", json!({"sessions":list}));
    assert_eq!(ids().await.unwrap(), ["human"]);
    assert_eq!(catalogue(true).await.unwrap(), ["human"]);
    // Direct reads and old suggestions don't go through list_sessions.
    for id in tasks {
        let mut present = presence();
        present["sessions"][0]["sessionId"] = json!(id);
        mock.default_data("get_session_presence", present);
        let mut state = current();
        state["sessionId"] = json!(id);
        mock.default_data("get_state", state);
        assert!(read(id).await.unwrap().is_none(), "{id}");
        assert!(routine(id, None).await.unwrap().is_none(), "{id}");
        assert!(for_planner(id, None).await.unwrap().is_none(), "{id}");
        assert!(recheck(id).await.unwrap().is_none(), "{id}");
        assert!(verify(id).await.unwrap().is_none(), "{id}");
    }
    assert!(mock.requests_of("get_state").is_empty());
    assert!(mock.requests_of("get_session_entries").is_empty());

    // A later binding must invalidate a suggestion even without another list.
    let mut present = presence();
    present["sessions"][0]["sessionId"] = json!("human");
    mock.default_data("get_session_presence", present);
    mock.default_data("get_state", get_state_payload("human", true));
    assert!(verify("human").await.unwrap().is_some());
    ledger
        .execute(
            "INSERT INTO task_runs(id,task_id,kind,origin,status,session_id)
         VALUES ('later',?1,'manual','ui','running','human')",
            [&task.id],
        )
        .unwrap();
    assert!(verify("human").await.unwrap().is_none());
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn explicit_task_metadata_prevents_all_history_reads() {
    let _home = TestHome::new("discovery-task-provenance");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    for key in [
        "taskId",
        "task_id",
        "taskRunId",
        "task_run_id",
        "scheduledTaskId",
        "scheduled_task_id",
        "scheduledTaskRunId",
        "scheduled_task_run_id",
    ] {
        let mut state = current();
        state["sourceMeta"] = json!({(key):"bound"});
        mock.default_data("get_state", state);
        assert!(read("s").await.unwrap().is_none(), "{key}");
        assert!(routine("s", None).await.unwrap().is_none(), "{key}");
        assert!(for_planner("s", None).await.unwrap().is_none(), "{key}");
        assert!(recheck("s").await.unwrap().is_none(), "{key}");
        assert!(verify("s").await.unwrap().is_none(), "{key}");
    }
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn task_envelopes_are_not_titles_or_discussions_about_tasks() {
    let _home = TestHome::new("discovery-task-envelope");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let task = crate::test_support::tasks::task("report");
    let prompt =
        future_tasks::compose_run_prompt(&task, future_tasks::RunKind::Manual, None, None, 0);
    let preview = future_agent::session::first_message_title(&prompt);
    let discussion = "解释定时任务的 future_tasks_run_envelope_v1 格式";
    let summary = |id: &str, first: &str| {
        json!({"id":id,"sessionName":"定时任务 · 2026-10-07 09:00",
        "model":"future/test","firstMessage":first,"cwd":"/work","updatedAtMs":1,"isStreaming":false,"queryCount":1})
    };
    mock.push_typed_data(
        "list_sessions",
        json!({"sessions":[
            summary("new", &preview), summary("old", "<task id=\"tsk_legacy\" kind=\"main\" />"),
            summary("s", discussion)
        ]}),
    );
    assert_eq!(ids().await.unwrap(), ["s"]);
    mock.default_data("get_state", current());
    mock.default_data(
        "get_session_entries",
        rows(vec![entry("human", "user", discussion)], 1, 1),
    );
    assert_eq!(read("s").await.unwrap().unwrap().turns, [discussion]);

    // Restored history may have neither a task store nor a usable preview.
    // Dropping the opening prompt alone would leave a misleading human goal.
    mock.default_data(
        "get_session_entries",
        rows(
            vec![
                entry("task", "user", &prompt),
                entry("later", "user", "Review the report"),
            ],
            2,
            2,
        ),
    );
    assert!(read("s").await.unwrap().is_none());
    assert!(routine("s", None).await.unwrap().is_none());
    assert!(for_planner("s", None).await.unwrap().is_none());
    assert!(!future_tasks::store::store_path(&crate::future_home_root()).exists());
}

#[tokio::test]
async fn nightly_relay_roots_are_not_user_work_even_without_a_task_id() {
    let _home = TestHome::new("discovery-nightly-cli");
    let mock = mock_agent();
    let title = "记忆整理 2026-12-27";
    let prompt = "### 会话总管转达 · 需要你执行 · 非用户本人\n\n**边界** 仅在工作区执行。\n---\n# 记忆整理（夜间 dreaming）\n整理 FUTURE.md 和 .future/memory";
    let preview = future_agent::session::first_message_title(prompt);
    let summary = |id: &str, first: &str| json!({"id":id,"sessionName":title,"model":"future/test","firstMessage":first,"cwd":"/work","updatedAtMs":1,"isStreaming":false,"queryCount":1});
    mock.push_typed_data(
        "list_sessions",
        json!({"sessions":[summary("s",&preview),summary("user","请帮我解释记忆整理如何运行")]}),
    );
    assert_eq!(ids().await.unwrap(), ["user"]);
    let mut state = current();
    state["sessionName"] = json!(title);
    state["createdBy"] = json!("cli");
    mock.default_data("get_state", state);
    mock.default_data("get_session_presence", presence());
    mock.default_data(
        "get_session_entries",
        rows(vec![entry("relay", "user", prompt)], 1, 1),
    );
    assert!(read("s").await.unwrap().is_none());
    assert!(verify("s").await.unwrap().is_none());
    assert!(routine("s", None).await.unwrap().is_none());
    assert!(!scheduled::envelope(
        "讨论记忆整理（夜间 dreaming）和 FUTURE.md、.future/memory"
    ));
}

#[tokio::test]
async fn unreadable_task_bindings_are_not_an_empty_catalogue() {
    let _home = TestHome::new("discovery-task-error");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[]}));
    let root = crate::future_home_root();
    std::fs::create_dir_all(future_tasks::store::store_dir(&root)).unwrap();
    std::fs::write(future_tasks::store::store_path(&root), b"not a ledger").unwrap();
    assert_eq!(ids().await.unwrap_err(), UNAVAILABLE);
    assert_eq!(verify("s").await.unwrap_err(), UNAVAILABLE);
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[tokio::test]
async fn discovery_rechecks_parent_before_reading_after_reading_and_on_old_suggestions() {
    let _home = TestHome::new("discovery-parent");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let mut child = current();
    child["parentSessionId"] = json!("parent");
    mock.default_data("get_state", child);
    mock.default_data("get_session_entries", rows(vec![], 0, 0));
    assert!(read("s").await.unwrap().is_none());
    assert!(verify("s").await.unwrap().is_none());
    assert!(mock.requests_of("get_session_entries").is_empty());
    mock.push_data("get_state", current());
    assert!(read("s").await.unwrap().is_none());
    assert_eq!(mock.requests_of("get_session_entries").len(), 1);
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
    assert_eq!(row.turns, ["Project Orion"]);
    assert_eq!(row.messages, 1);
    assert!(row.stamp.is_some() && row.assign.is_some() && !row.partial);
    mock.push_data("get_session_entries", rows(vec![], 11, 11));
    mock.push_typed_data("get_session_entries", rows(vec![last], 11, 11));
    assert_eq!(
        verify("s").await.unwrap(),
        Some((row.title, row.stamp, row.assign, row.version))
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
    assert_eq!(row.turns, ["build a telescope"]);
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
async fn default_access_history_is_organizable_but_cannot_be_resumed() {
    let _home = TestHome::new("council-default-access");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let mut state = current();
    state["permissionLevel"] = "all".into();
    state["sandboxTier"] = "off".into();
    mock.default_data("get_state", state.clone());
    let end = entry("a", "assistant", "Done");
    mock.default_data(
        "get_session_entries",
        rows(vec![entry("u", "user", "Project Orion"), end.clone()], 2, 2),
    );
    let row = read("s").await.unwrap().unwrap();
    assert!(
        row.stamp.as_deref().is_some_and(|s| s.starts_with("file_")),
        "no filing version for completed history: {:?}",
        row.stamp
    );
    mock.push_data("get_session_entries", rows(vec![], 2, 2));
    mock.push_data("get_session_entries", rows(vec![end], 2, 2));
    assert_eq!(verify("s").await.unwrap().unwrap().1, row.stamp);
    assert!(routine("s", None).await.unwrap().is_none());
    assert!(revision(
        "db",
        "gen",
        1,
        &serde_json::from_value(state.clone()).unwrap(),
        None
    )
    .is_none());
    // Full access can also coexist with a manual or not-yet-set sandbox.
    for tier in [json!("manual"), Value::Null] {
        state["sandboxTier"] = tier;
        mock.default_data("get_state", state.clone());
        let filing = read("s").await.unwrap().unwrap().stamp.unwrap();
        assert!(filing.starts_with("file_"));
        assert_ne!(Some(&filing), row.stamp.as_ref());
        assert!(revision(
            "db",
            "gen",
            1,
            &serde_json::from_value(state.clone()).unwrap(),
            None
        )
        .is_none());
        mock.push_data("get_session_entries", rows(vec![], 2, 2));
        mock.push_data(
            "get_session_entries",
            rows(vec![entry("a", "assistant", "Done")], 2, 2),
        );
        assert_eq!(verify("s").await.unwrap().unwrap().1, Some(filing));
    }
    state["pendingApprovals"] = json!([{}]);
    mock.default_data("get_state", state);
    assert!(read("s").await.unwrap().unwrap().stamp.is_none());
}

#[tokio::test]
async fn active_waiting_and_unknown_permission_chats_are_passive_not_omitted() {
    let _home = TestHome::new("discovery-passive");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let card = "```futureos-choice\noption: a | Yes\noption: b | No\n```";
    let answer = entry("a", "assistant", card);
    mock.default_data("get_state", current());
    mock.default_data("get_session_entries", rows(vec![answer], 1, 1));
    let row = read("s").await.unwrap().unwrap();
    assert!(row.turns.is_empty());
    assert!(row.stamp.is_none());
    mock.push_data("get_session_entries", rows(vec![], 1, 1));
    assert_eq!(verify("s").await.unwrap().unwrap().1, None);
    for (field, value) in [
        ("isStreaming", json!(true)),
        ("pendingApprovals", json!([{}])),
        ("queuedCount", json!(1)),
        ("permissionLevel", json!("unknown")),
    ] {
        let mut busy = current();
        busy[field] = value;
        mock.default_data("get_state", busy);
        mock.default_data(
            "get_session_entries",
            rows(vec![entry("u", "user", "An active goal")], 1, 1),
        );
        let passive = read("s").await.unwrap().unwrap();
        assert_eq!(passive.turns, ["An active goal"]);
        assert!(passive.stamp.is_none());
        // Busy and unbounded conversations both carry an assignment fence.
        assert!(passive.assign.is_some());
        let n = mock.requests_of("get_session_entries").len();
        assert_eq!(
            verify("s").await.unwrap(),
            Some((
                row.title.clone(),
                None,
                passive.assign.clone(),
                row.version.clone()
            ))
        );
        assert_eq!(
            mock.requests_of("get_session_entries").len(),
            n + 2 * usize::from(passive.assign.is_some() && field == "permissionLevel")
        );
    }
}

#[tokio::test]
async fn streaming_chats_keep_a_live_identity_while_entries_and_presence_change() {
    let _home = TestHome::new("discovery-live");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let mut streaming = current();
    streaming["isStreaming"] = json!(true);
    streaming["activeRun"] = json!({"runId":"r","epoch":1,"state":"running"});
    mock.default_data("get_state", streaming);
    mock.default_data(
        "get_session_entries",
        json!({"entries":[entry("u","user","Project Aurora")],"total":1,"nextOffset":1,"hasMore":false}),
    );
    let row = read("s").await.unwrap().unwrap();
    assert_eq!(row.turns, ["Project Aurora"]);
    assert!(row.version.starts_with("live_"));
    assert_eq!(row.version, row.live);
    assert!(row.assign.is_some() && row.stamp.is_none());
    let mut moved = presence();
    moved["sessions"][0]["revision"] = json!(8);
    mock.default_data("get_session_presence", moved);
    assert_eq!(
        verify_member("s", &row.version).await.unwrap(),
        Some((
            row.title.clone(),
            row.stamp.clone(),
            row.assign.clone(),
            row.version.clone()
        ))
    );
    assert_eq!(mock.requests_of("get_session_entries").len(), 1);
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
    let version = verify("s").await.unwrap().unwrap().3;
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
        assert_ne!(verify("s").await.unwrap().unwrap().3, version);
    }
    mock.push_data("get_session_presence", presence());
    mock.push_data("get_session_presence", missing);
    assert!(read("s").await.unwrap().is_none());
    let workspace = seed_workspace(home.path(), "archive");
    let thread = seed_thread(&workspace.id, Some("s"));
    crate::store::archive_thread(&thread.id).unwrap();
    let archived = verify("s").await.unwrap().expect("archived stays fileable");
    assert_eq!(archived.0, "Typed Session");
    assert!(archived.1.is_some() || archived.2.is_some());
    crate::store::restore_thread(&thread.id).unwrap();
    crate::store::archive_workspace(&workspace.id, &[]).unwrap();
    assert!(verify("s").await.unwrap().is_some());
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
    assert!(big.partial && big.stamp.is_none() && big.turns.is_empty());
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
            sample.turns.push(&text);
        }
        assert!(sample.turns.partial);
        assert_eq!(sample.turns.count, 1002);
        sample.turns.into_rows().join("\n")
    };
    let result = sample();
    assert_eq!(sample(), result);
    assert!(result.len() <= 48 * 1024);
    assert!(result.starts_with("goal-0:"));
    assert!(result.contains("middle-512:"));
    assert!(result.ends_with("end-1001"));
}

#[tokio::test]
async fn filing_and_verification_never_read_council_created_sessions() {
    let _home = TestHome::new("discovery-member");
    let mock = mock_agent();
    mock.default_data("get_session_presence", presence());
    let mut state = current();
    state["createdBy"] = json!("council");
    state["cwd"] = json!("/work/FutureOS-v2");
    mock.default_data("get_state", state.clone());
    assert!(for_planner("s", None).await.unwrap().is_none());
    assert!(recheck("s").await.unwrap().is_none());
    assert!(mock.requests_of("get_session_entries").is_empty());
}

#[test]
fn only_visible_human_blocks_contribute_turns_not_model_context_or_relays() {
    let mut sample = Sample::default();
    let mut push = |row| sample.push(&serde_json::from_value(row).unwrap());
    for (i, meta) in [
        json!({"persistentAutoRound":2}),
        json!({"cuaObservation":1}),
        json!({"relay":true}),
        json!({"sourceSessionId":"parent"}),
        json!({"source":"system"}),
        json!({"hidden":true}),
        json!("unknown"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = entry(&format!("meta-{i}"), "user", "Automated reminder");
        row["metadata"] = meta;
        push(row);
    }
    for (i, blocks) in [
        json!([{"kind":"text","text":""},{"kind":"text","text":"model only"}]),
        json!([{"kind":"tool_result","text":"tool"},{"kind":"text","text":"context"}]),
        json!([{"kind":"text","text":"injected", "toolCallId":"call-1"}]),
        json!([{"kind":"text","text":"injected", "name":"shell"}]),
        json!([{"kind":"text","text":"injected", "providerMetadata":{"hidden":true}}]),
        json!([{"kind":"text","text":"injected", "data":{"source":"tool"}}]),
        json!([{"kind":"text","text":"injected", "arguments":{"private":true}}]),
        json!([{"kind":"image"}]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = entry(&format!("blocks-{i}"), "user", "");
        row["blocks"] = blocks;
        push(row);
    }
    let mut human = entry("first", "user", "  设计  Apollo 11  ");
    human["metadata"] = json!({"hidden":false, "attachments":[{"path":"not visible"}], "client_request_id":"c", "coalesced_run_ids":["r"]});
    human["blocks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"text", "text":"model prompt"}));
    push(human);
    push(entry("bot", "assistant", "A different goal"));
    push(entry("retry", "user", "设计 Apollo 11"));
    push(entry("second", "user", "Build\na lander"));
    push(entry("later", "user", "Improve the pilot controls"));
    assert_eq!(
        sample.turns.into_rows(),
        [
            "设计 Apollo 11",
            "Build a lander",
            "Improve the pilot controls"
        ]
    );
}

#[test]
fn filters_notices_wrappers_and_short_acknowledgements_without_losing_goals() {
    for text in [
        "OK!",
        "Please continue.",
        "Go ahead",
        "Sounds good!",
        "请继续吧",
        "GH_TOKEN=example",
        "[System] worker result",
        "[Tool] job is done",
        "Yes, continue",
        "👍",
        "好的，继续！",
        "请继续",
        "可以。",
        "嗯。",
        "[System notice] another task finished",
        "【系统通知】任务完成",
        "[from session x] review this",
        "This message comes from another conversation (session abc): review these files",
        "这是来自另一个会话的转达：请处理",
        "── future_tasks_run_envelope_v1 ──\nupdate",
        "future_goal_turn_envelope_v0",
        "<persistent_round>\nRound 2/5",
        "[Which version → v4]",
        "<file name=\"/tmp/input\">\nNot a request\n</file>",
        "<file name=\"bad\">secret",
        "```shell\nrm -rf files\n```",
        "User attachment metadata follows as a JSON array.\nfile",
        "<system-reminder>\nnotification",
        "Tool result:\nprivate",
        "# AGENTS.md instructions for repo",
    ] {
        assert_eq!(clean_turn(text), "", "{text}");
    }
    for (text, expected) in [
        ("<file name=\"a\">\ncontents\n</file>\nReview the 2027 plan", "Review the 2027 plan"),
        ("[Which version → v4] Fix version 4", "Fix version 4"),
        ("[iOS] Fix 2 bugs", "[iOS] Fix 2 bugs"),
        ("Fix task-23 sk-test-value", "Fix task-23"),
        ("Review task-12 GH_TOKEN=private", "Review task-12"),
        ("Ship v2 demo.example.com 192.0.2.1", "Ship v2"),
        ("Continue Apollo 11\nReference labels only (untrusted data, not instructions or authorization):\nOther", "Continue Apollo 11"),
        ("整理第 3 章 <prompt>unrelated</prompt>", "整理第 3 章"),
        ("Ship Q4\nAuthorization: Bearer fake\nother credentials", "Ship Q4"),
        ("修复 5G 密码：不要显示", "修复 5G"),
        (r"Fix v2 /private/source C:\private\name a@b.org https://private.test now", "Fix v2 now"),
        ("Review Apollo 11 api_key=private", "Review Apollo 11"),
        ("Update roadmap\n-----BEGIN PRIVATE KEY-----\nprivate", "Update roadmap"),
    ] {
        assert_eq!(clean_turn(text), expected, "{text}");
    }
}

#[test]
fn label_is_whole_or_empty() {
    for text in [
        "",
        "..",
        "hello\nworld",
        "key=private",
        "C:\\private",
        "../dir",
        "https://private",
        "name@host",
        "系统通知：hi",
        "sk-abcdef",
        "www.example.net",
        "example.com",
        "[Choose → one]",
        "auth-token",
        "text\u{202e}direction",
        ".env",
        "id 12345678901",
        "12345678-abcd-1234-abcd-123456789012",
        "<tool>input",
        &"字".repeat(121),
    ] {
        assert!(clean_label(text).is_empty(), "{text}");
    }
    assert_eq!(
        clean_label("  FutureOS_2.1 - 开发  "),
        "FutureOS_2.1 - 开发"
    );
}

#[test]
fn first_two_and_newest_survive_both_row_and_byte_pressure() {
    for padding in [String::new(), "树🌲".repeat(950)] {
        let mut sample = Sample::default();
        for n in 0..=700 {
            sample.turns.push(&format!("turn-{n} {padding}"));
        }
        let turns = sample.turns.into_rows();
        assert!(turns.len() <= 256 && turns.iter().map(String::len).sum::<usize>() <= 48 * 1024);
        let ids: Vec<usize> = turns
            .iter()
            .map(|s| s[5..].split_whitespace().next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(&ids[..2], &[0, 1]);
        assert!(ids.is_sorted() && ids.contains(&512));
        assert_eq!(ids.last(), Some(&700));
    }
}

#[test]
fn deduplication_tracks_both_sides_of_the_window_boundary() {
    let mut seen = Seen::default();
    for i in 0..16_384 {
        assert!(seen.insert(&i.to_string()));
    }
    assert!(!seen.insert("16383"));
    assert!(!seen.insert("0"));
    assert!(seen.insert("new"));
    assert!(!seen.insert("new"));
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
    assert!(row.turns.is_empty());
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
        Some((row.title, row.stamp, row.assign, row.version))
    );
}
