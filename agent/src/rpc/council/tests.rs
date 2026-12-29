use super::*;
use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;
use crate::session::{SessionEntry, RUN_STATE_COMPLETED};
use serde_json::Value;
use std::sync::atomic::Ordering;

const CARD: &str = "```futureos-choice\ntitle: Which?\noption: a | First\noption: b | Second\n```";

fn send(state: &AppState, cmd: RpcCommand) -> Value {
    parse_response(&handle_command_internal(state, cmd))
}

fn fixture() -> (AppState, RpcCommand) {
    let state = with_reply(CARD, RUN_STATE_COMPLETED);
    let cmd = answer(&state);
    (state, cmd)
}

fn with_reply(text: &str, status: &str) -> AppState {
    with_history(turn("first", text, status))
}

fn turn(id: &str, text: &str, status: &str) -> Vec<SessionEntry> {
    let mut user = SessionEntry::new_user("user", json!("choose"));
    let mut reply = SessionEntry::new_assistant(json!([{"type":"text","text":text}]), vec![]);
    for entry in [&mut user, &mut reply] {
        entry.meta = Some(json!({"run_id":id}));
    }
    let terminal = SessionEntry::run_terminal(id, status, 2, 100, None);
    vec![user, reply, terminal]
}

fn with_history(entries: Vec<SessionEntry>) -> AppState {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let fresh = entries.is_empty();
    save_via(&state, "default", "mock", entries);
    {
        let mut sess = session.write();
        sess.set_permission_level("workspace");
        sess.set_sandbox_policy(crate::sandbox::SandboxPolicy::from_mode("manual"));
        std::fs::create_dir_all(&sess.cwd).unwrap();
        // New sessions start loaded. Only persisted histories need restoration.
        sess.history_loaded = fresh;
    }
    state
}

fn answer(state: &AppState) -> RpcCommand {
    let session = state.get_session("default").unwrap();
    let mut presence = make_cmd("get_session_presence");
    presence.session_ids = vec!["default".into()];
    presence.mode = ANSWER_V1.into();
    let source = &send(state, presence)["data"];
    let snapshot: State =
        serde_json::from_value(send(state, make_cmd("get_state"))["data"].clone()).unwrap();
    let entry = last_entry(&session.read()).unwrap().unwrap();
    assert_eq!(reply_text(&entry).as_deref(), Some(CARD));
    let mut cmd = make_cmd("prompt");
    cmd.busy_policy = ANSWER_V2.into();
    cmd.client_request_id = "council_one".into();
    cmd.requested_run_id = cmd.client_request_id.clone();
    cmd.message = "[Which? → First]".into();
    cmd.choice = Some(serde_json::from_value(json!({"mode":"single","title":"Which?","options":[{"id":"a","label":"First"},{"id":"b","label":"Second"}],"selectedIds":["a"]})).unwrap());
    cmd.entry_id = revision(
        source["databaseId"].as_str().unwrap(),
        source["restoreGeneration"].as_str().unwrap(),
        source["sessions"][0]["revision"].as_i64().unwrap(),
        &snapshot,
        Some((&entry, CARD)),
    )
    .expect("completed card");
    cmd
}

fn rejected(state: &AppState, cmd: RpcCommand) {
    let id = cmd.client_request_id.clone();
    let response = send(state, cmd);
    assert_eq!(response["error_code"], "council_stale", "{response}");
    let session = state.get_session("default").unwrap();
    assert!(!session.read().scheduler.knows_request(&id));
    assert!(session.read().scheduler.queued().is_empty());
    assert!(state
        .session_manager
        .queued_receipt("default", &id)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn accepted_immediately_and_competing_answer_cannot_queue() {
    let (state, cmd) = fixture();
    let mut other = cmd.clone();
    other.client_request_id = "council_two".into();
    other.requested_run_id = other.client_request_id.clone();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let compete = |cmd: RpcCommand| {
        let state = state.clone();
        let barrier = barrier.clone();
        tokio::task::spawn_blocking(move || {
            barrier.wait();
            let id = cmd.client_request_id.clone();
            (id, send(&state, cmd))
        })
    };
    let (one, two) = tokio::join!(compete(cmd), compete(other));
    let (one, two) = (one.unwrap(), two.unwrap());
    let ((winner, accepted), (loser, denied)) = if one.1["success"] == true {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(accepted["data"]["accepted_state"], "running", "{accepted}");
    assert_eq!(accepted["data"]["run_id"], winner);
    assert_eq!(denied["error_code"], "council_stale", "{denied}");
    let session = state.get_session("default").unwrap();
    assert!(!session.read().scheduler.knows_request(&loser));
    assert!(session.read().scheduler.queued().is_empty());
    assert!(state
        .session_manager
        .queued_receipt("default", &loser)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn ordinary_prompt_winning_admission_cannot_be_followed_by_a_stale_answer() {
    let (state, cmd) = fixture();
    let mut plain = make_cmd("prompt");
    plain.message = "moving on".into();
    let response = send(&state, plain);
    assert_eq!(response["data"]["accepted_state"], "running", "{response}");
    rejected(&state, cmd);
}

#[tokio::test]
async fn an_idle_runtime_is_not_enough_during_scheduler_or_task_handoff() {
    let (state, cmd) = fixture();
    let session = state.get_session("default").unwrap();
    let scheduler = session.read().scheduler.clone();
    scheduler
        .accept(
            "old",
            Some("previous"),
            crate::runtime::BusyPolicy::EnqueueIfBusy,
            json!({}),
        )
        .unwrap();
    scheduler.start_next(1).unwrap();
    assert!(session.read().runtime.snapshot().is_none());
    rejected(&state, cmd.clone());
    scheduler.finish_active("previous").unwrap();
    session.read().runtime.test_hold_task_slot();
    rejected(&state, cmd);
}

fn submission(state: &AppState) -> RpcCommand {
    let mut cmd = make_cmd("prompt");
    cmd.client_request_id = "council_one".into();
    cmd.requested_run_id = cmd.client_request_id.clone();
    let source = state
        .session_manager
        .session_presence_snapshot(&["default".into()], true)
        .unwrap();
    let snapshot: State =
        serde_json::from_value(send(state, make_cmd("get_state"))["data"].clone()).unwrap();
    cmd.busy_policy = SUBMIT_V2.into();
    cmd.message = "Discuss this".into();
    cmd.entry_id = revision(
        source["databaseId"].as_str().unwrap(),
        source["restoreGeneration"].as_str().unwrap(),
        source["sessions"][0]["revision"].as_i64().unwrap(),
        &snapshot,
        None,
    )
    .unwrap();
    cmd
}

#[tokio::test]
async fn current_submit_revision_cannot_skip_an_ordinary_chats_question() {
    let (state, answer) = fixture();
    // Even a host that just re-read the revision cannot submit past the card.
    rejected(&state, submission(&state));
    let response = send(&state, answer);
    assert_eq!(response["data"]["accepted_state"], "running", "{response}");
}

#[tokio::test]
async fn submit_allows_fresh_sessions_and_only_the_last_visible_reply_matters() {
    let mut history = turn("first", CARD, RUN_STATE_COMPLETED);
    history.extend(turn("second", "Done", RUN_STATE_COMPLETED));
    for state in [
        with_history(vec![]),
        with_history(vec![SessionEntry::session_info(
            json!({}),
            "mock".into(),
            String::new(),
        )]),
        with_history(history),
        with_reply(CARD, crate::session::RUN_STATE_CANCELLED),
    ] {
        let response = send(&state, submission(&state));
        assert_eq!(response["data"]["accepted_state"], "running", "{response}");
    }
}

#[tokio::test]
async fn empty_history_is_not_an_answer_target_and_a_fragment_is_not_empty_history() {
    let (_, answer) = fixture();
    let state = with_history(vec![]);
    let mut cmd = submission(&state);
    cmd.busy_policy = ANSWER_V2.into();
    cmd.choice = answer.choice;
    rejected(&state, cmd);

    // The card is beyond the first fragment of the bounded display row.
    let text = format!("{}\n{CARD}", "x".repeat(2 * 1024 * 1024));
    let state = with_reply(&text, RUN_STATE_COMPLETED);
    rejected(&state, submission(&state));
}

#[tokio::test]
async fn guarded_submit_cannot_queue_during_task_handoff_but_chat_still_can() {
    let state = with_reply("Done", RUN_STATE_COMPLETED);
    let cmd = submission(&state);
    let session = state.get_session("default").unwrap();
    session.read().runtime.test_hold_task_slot();
    rejected(&state, cmd);
    let mut plain = make_cmd("prompt");
    plain.message = "ordinary chat".into();
    let ack = send(&state, plain);
    assert_eq!(ack["data"]["accepted_state"], "queued", "{ack}");
}

#[tokio::test]
async fn guarded_submit_rechecks_every_busy_boundary_after_host_discovery() {
    let state = with_reply("Done", RUN_STATE_COMPLETED);
    let cmd = submission(&state);
    let session = state.get_session("default").unwrap();
    let compacting = session.read().compaction_in_progress.clone();
    compacting.store(true, Ordering::Release);
    rejected(&state, cmd.clone());
    compacting.store(false, Ordering::Release);
    let scheduler = session.read().scheduler.clone();
    scheduler
        .accept(
            "other",
            Some("old"),
            crate::runtime::BusyPolicy::EnqueueIfBusy,
            json!({}),
        )
        .unwrap();
    let response = send(&state, cmd.clone());
    assert_eq!(response["error_code"], "council_stale", "{response}");
    assert_eq!(scheduler.queued().len(), 1);
    assert!(!scheduler.knows_request(&cmd.client_request_id));
    scheduler.start_next(1).unwrap();
    rejected(&state, cmd.clone());
    scheduler.finish_active("old").unwrap();
    session
        .read()
        .runtime
        .begin(Some("active"), Some("other"))
        .unwrap();
    rejected(&state, cmd);
}

mod isolation;

#[test]
fn a_brief_requires_a_complete_choice_and_never_includes_private_reasoning_or_tool_blocks() {
    let (state, _) = fixture();
    let snapshot: State =
        serde_json::from_value(send(&state, make_cmd("get_state"))["data"].clone()).unwrap();
    let mut entry = last_entry(&state.get_session("default").unwrap().read())
        .unwrap()
        .unwrap();
    let mut extra = entry.blocks[0].clone();
    extra.kind = "reasoning".into();
    extra.text = Some("private deliberation".into());
    entry.blocks.insert(0, extra);
    assert_eq!(reply_text(&entry).as_deref(), Some(CARD));
    assert!(revision(
        "db",
        "generation",
        1,
        &snapshot,
        Some((&entry, "Just a report"))
    )
    .is_none());
    entry.blocks[0].kind = "toolCall".into();
    assert_eq!(reply_text(&entry), None);
    entry.blocks.clear();
    assert_eq!(reply_text(&entry), None);
    entry.run.as_mut().unwrap().status = Some("interrupted".into());
    assert!(revision("db", "generation", 1, &snapshot, Some((&entry, CARD))).is_none());
}

#[test]
fn restored_worker_recovers_only_its_own_explicit_access_and_never_a_fork_or_downgrade() {
    let (state, _) = fixture();
    let session = state.get_session("default").unwrap();
    let mut sess = session.write();
    sess.created_by = "council".into();
    sess.model = "future/test".into();
    sess.source_meta = json!({"councilCreation":uuid::Uuid::new_v4().to_string(),
        "initialCwd":sess.cwd,"initialModel":sess.model,"autoSandbox":false,"fullAccess":true});
    let saved = json!({"session":"default","level":"all","mode":"off"});
    restore_access(&mut sess, Some(&saved));
    let active = |s: &ServerSession| super::super::session_state(&state, s, None);
    let current = active(&sess);
    assert_eq!(current.permission_level, "all");
    assert_eq!(current.sandbox_tier.as_deref(), Some("off"));
    assert!(bounded(&current));
    for (key, value) in [
        ("createdBy", json!("desktop")),
        ("parentSessionId", json!("parent")),
        ("sourceMeta", json!({})),
        ("model", json!("changed/model")),
        ("cwd", json!("elsewhere")),
        ("sandboxTier", Value::Null),
    ] {
        let mut changed = serde_json::to_value(&current).unwrap();
        changed[key] = value;
        assert!(!bounded(&serde_json::from_value(changed).unwrap()), "{key}");
    }
    for wrong in [
        None,
        Some(json!({"session":"other","level":"all","mode":"off"})),
        Some(json!({"session":"default","level":"none","mode":"off"})),
    ] {
        restore_access(&mut sess, wrong.as_ref());
        assert_eq!(sess.permission_level, "none");
    }
    sess.source_meta
        .as_object_mut()
        .unwrap()
        .remove("fullAccess");
    sess.source_meta["autoSandbox"] = true.into();
    restore_access(&mut sess, None);
    assert_eq!(sess.permission_level, "workspace");
    assert_eq!(active(&sess).sandbox_tier.as_deref(), Some("auto"));
    sess.source_meta["autoSandbox"] = false.into();
    restore_access(&mut sess, None);
    assert_eq!(sess.permission_level, "none");
}

#[test]
fn assignment_revision_keeps_idle_fences_and_seals_active_sessions() {
    let (state, _) = fixture();
    let snapshot: State =
        serde_json::from_value(send(&state, make_cmd("get_state"))["data"].clone()).unwrap();
    let snapshot = serde_json::to_value(&snapshot).unwrap();
    let mut open = snapshot.clone();
    open["permissionLevel"] = json!("all");
    let unbounded: State = serde_json::from_value(open.clone()).unwrap();
    assert!(revision("db", "generation", 1, &unbounded, None).is_none());
    let assign = assignment_revision("db", "generation", 1, &unbounded).unwrap();
    let bounded: State = serde_json::from_value(snapshot).unwrap();
    assert_ne!(
        assign,
        assignment_revision("db", "generation", 1, &bounded).unwrap()
    );
    let mut changed = open.clone();
    changed["permissionLevel"] = json!("workspace");
    let changed: State = serde_json::from_value(changed).unwrap();
    assert_ne!(
        assign,
        assignment_revision("db", "generation", 1, &changed).unwrap()
    );
    let mut active = None;
    for (field, value) in [
        ("isStreaming", json!(true)),
        ("isCompacting", json!(true)),
        ("pendingApprovals", json!([{}])),
        ("queuedCount", json!(1)),
        ("activeRun", json!({"runId":"r","state":"running"})),
    ] {
        let mut json = open.clone();
        json[field] = value;
        let busy: State = serde_json::from_value(json).unwrap();
        let stamp =
            assignment_revision("db", "generation", 1, &busy).unwrap_or_else(|| panic!("{field}"));
        assert_ne!(stamp, assign, "{field}");
        match &active {
            Some(expected) => assert_eq!(&stamp, expected, "{field}"),
            None => active = Some(stamp),
        }
    }
    let mut broken = open.clone();
    broken["eventJournalError"] = json!("failed");
    let broken: State = serde_json::from_value(broken).unwrap();
    assert!(assignment_revision("db", "generation", 1, &broken).is_none());
    for args in [
        ("", "generation", 1),
        ("db", "", 1),
        ("db", "generation", -1),
    ] {
        assert!(
            assignment_revision(args.0, args.1, args.2, &unbounded).is_none(),
            "{args:?}"
        );
    }
}

#[test]
fn restored_database_cannot_accept_the_original_answer() {
    let (state, cmd) = fixture();
    state
        .session_manager
        .test_execute("UPDATE storage_meta SET value='restored' WHERE key='restore_generation'");
    rejected(&state, cmd);
}

#[test]
fn refuses_changed_authority_permission_and_transcript_after_comparison() {
    let (mut state, cmd) = fixture();
    let session = state.get_session("default").unwrap();
    state.agent_instance_id.push('2');
    rejected(&state, cmd.clone());
    state.agent_instance_id.pop();
    session.write().set_permission_level("all");
    rejected(&state, cmd.clone());
    session.write().set_permission_level("none");
    rejected(&state, cmd.clone());
    session.write().set_permission_level("workspace");
    session
        .write()
        .set_sandbox_policy(crate::sandbox::SandboxPolicy::from_mode("sandbox"));
    rejected(&state, cmd.clone());
    session
        .write()
        .set_sandbox_policy(crate::sandbox::SandboxPolicy::from_mode("manual"));
    session.write().model.push('2');
    rejected(&state, cmd.clone());
    session.write().model.pop();
    session
        .read()
        .compaction_in_progress
        .store(true, Ordering::Release);
    rejected(&state, cmd.clone());
    session
        .read()
        .compaction_in_progress
        .store(false, Ordering::Release);
    state
        .session_manager
        .test_execute("UPDATE sessions SET revision=revision+1");
    rejected(&state, cmd.clone());
    state
        .session_manager
        .append_entries("default", &[SessionEntry::new_user("user", json!("newer"))])
        .unwrap();
    rejected(&state, cmd);
}

#[test]
fn unknown_version_and_incomplete_guards_do_not_fall_back_to_ordinary_prompt() {
    let (state, cmd) = fixture();
    // The original generic parser is also the behavior of an older Agent.
    for policy in [ANSWER_V2, SUBMIT_V2, READ_ONLY_V2] {
        assert!(crate::runtime::BusyPolicy::parse(policy).is_err());
    }
    for policy in [ANSWER_V1, "council_submit_v1", "council_answer_v3"] {
        let mut next = cmd.clone();
        next.busy_policy = policy.into();
        assert_eq!(send(&state, next)["error_code"], "invalid_busy_policy");
    }
    let mut missing = cmd.clone();
    missing.entry_id.clear();
    rejected(&state, missing);
    let mut missing = cmd;
    missing.choice = None;
    rejected(&state, missing);
}
