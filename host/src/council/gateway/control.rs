//! Observe one ledger-bound run. No catalogue scan, local cancellation,
//! approval decision, queue edit or prompt belongs to this path.
use super::{
    catalog, client, cmd, decode, identity, key_ok, last_entry, normal, reply_text, revision,
    state, visible, AgentClient, Entry, Result, Source, State, WorkProbe, INVALID, NOT_FOUND,
    STALE, UNAVAILABLE, UNKNOWN,
};
use serde_json::json;

// Unlike a submit revision, this must survive the run writing its own output.
// The user message is already committed at acceptance. Another user message,
// including one within the same run, must invalidate a deferred instruction.
fn environment(source: &Source, current: &State, run: &str) -> String {
    let scope = json!([
        source.database,
        source.generation,
        current.agent_instance_id,
        current.session_id,
        run,
        current.parent_session_id,
        current.created_by,
        current.source_meta,
        current.cwd,
        current.model,
        current.thinking_level,
        current.query_count,
        current.permission_level,
        current.sandbox_tier,
        current.context_files_enabled,
        current.custom_system_prompt,
        current.append_system_prompt,
    ]);
    identity("council-work-v1", &[&scope.to_string()])
}

pub(super) async fn inspect(
    agent: &mut AgentClient,
    session: &str,
    run: &str,
) -> Result<(Source, State)> {
    let source = catalog::presence(agent, &[session.to_owned()])
        .await?
        .remove(session)
        .ok_or(NOT_FOUND)?;
    if source.revision.is_none_or(|rev| rev < 0) {
        return Err(UNAVAILABLE.into());
    }
    if !visible(session, &source).map_err(|_| UNAVAILABLE)? {
        return Err(NOT_FOUND.into());
    }
    let current = state(agent, session, run).await?;
    if !normal(&current) {
        return Err(NOT_FOUND.into());
    }
    if current.agent_instance_id != agent.readiness().agent_instance_id
        || current.cwd.is_empty()
        || current.model.is_empty()
    {
        return Err(STALE.into());
    }
    Ok((source, current))
}

fn active(current: &State, run: &str) -> bool {
    current.active_run.as_ref().is_some_and(|r| r.run_id == run)
}

// requestedRun is the durable terminal projected by the Agent. An idle
// runtime, interruptedRun (unterminated/recoverable), or scheduler ack is not.
fn terminal<'a>(current: &'a State, run: &str) -> Option<&'a str> {
    let outcome = current.requested_run.as_ref()?;
    if active(current, run) || current.interrupted_run.is_some() || outcome["runId"] != run {
        return None;
    }
    outcome["status"].as_str()
}

fn matches_tail(entry: &Entry, run: &str, status: &str) -> bool {
    if !key_ok(&entry.id)
        || entry.run_id.as_deref() != Some(run)
        || entry.run.as_ref().and_then(|r| r.status.as_deref()) != Some(status)
    {
        return false;
    }
    let reply = reply_text(entry);
    if reply
        .as_deref()
        .is_some_and(future_agent::prompt::reply_offers_choice)
    {
        return false;
    }
    match status {
        "completed" => reply.is_some() && entry.run.as_ref().is_some_and(|r| r.error.is_none()),
        // An acknowledged cancellation can end before the first token or
        // between tools. The display projection overlays the terminal on
        // every message of that run, including its original user message.
        "cancelled" => {
            entry.kind == entry.role && matches!(entry.kind.as_str(), "user" | "assistant" | "tool")
        }
        _ => false,
    }
}

fn submit_stamp(source: &Source, current: &State, run: &str) -> Option<String> {
    match terminal(current, run)? {
        "completed" if current.requested_run.as_ref()?["error"].is_null() => (),
        "cancelled" => (),
        _ => return None,
    }
    revision(
        &source.database,
        &source.generation,
        source.revision?,
        current,
        None,
    )
}

pub(in crate::council) async fn work_probe(session: &str, run: &str) -> Result<WorkProbe> {
    if !key_ok(session) || !key_ok(run) {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    let (source, current) = inspect(&mut agent, session, run).await?;
    let status = terminal(&current, run);
    let mut probe = WorkProbe {
        active: active(&current, run),
        // The public `interrupted` status also covers a system shutdown
        // whose run can resume. It is not proof of a user cancellation.
        ended: matches!(status, Some("completed" | "cancelled" | "failed")),
        environment: environment(&source, &current, run),
        stamp: None,
    };
    let Some(stamp) = submit_stamp(&source, &current, run) else {
        return Ok(probe);
    };
    let Some(entry) = last_entry(&mut agent, session).await? else {
        return Ok(probe);
    };
    if !status.is_some_and(|status| matches_tail(&entry, run, status)) {
        return Ok(probe);
    }
    // Fence the history read with the complete revision on both sides.
    // Queues and approvals can change even without a storage write. The
    // normal submit path checks this stamp again under the Agent's lock.
    let (after, fresh) = inspect(&mut agent, session, run).await?;
    if terminal(&fresh, run) != status || submit_stamp(&after, &fresh, run).as_ref() != Some(&stamp)
    {
        return Err(STALE.into());
    }
    probe.stamp = Some(stamp);
    Ok(probe)
}

pub(in crate::council) async fn stop_work(
    session: &str,
    run: &str,
    expected_environment: &str,
) -> Result<()> {
    if !key_ok(session) || !key_ok(run) || expected_environment.is_empty() {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    let (source, current) = inspect(&mut agent, session, run).await?;
    // Finalizing is still live but past the cancellation point. Do not
    // knowingly turn an ignored abort into a request receipt.
    let can_abort = current.active_run.as_ref().is_some_and(|r| {
        r.run_id == run && matches!(r.state.as_str(), "starting" | "running" | "cancelling")
    });
    if !can_abort || environment(&source, &current, run) != expected_environment {
        return Err(STALE.into());
    }
    // A different run can start after inspection. Only abort with a nonempty
    // run_id performs the expected-run check under the Agent session lock.
    let command = cmd::run_control_command("abort", session.into(), Some(run.into()));
    let id = command.id.clone();
    let reply = agent
        .execute_command(command)
        .await
        .map_err(|_| UNKNOWN)?
        .into_inner();
    if !reply.success
        || reply.id != id
        || reply.command != "abort"
        || decode::response_data(&reply)["run_id"] != run
    {
        return Err(UNKNOWN.into());
    }
    // This is only an acknowledgement of the request, not of cancellation.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::agent::{get_state_payload, mock_agent, Reply, TestHome};
    use serde_json::Value;

    fn present(rev: i64) -> Value {
        json!({"databaseId":"db", "restoreGeneration":"generation",
            "sessions":[{"sessionId":"s", "status":"present", "revision":rev}]})
    }

    fn snapshot(status: &str) -> Value {
        let mut row = get_state_payload("s", status == "running");
        row["permissionLevel"] = json!("workspace");
        row["sandboxTier"] = json!("manual");
        if status == "running" {
            row["activeRun"] = json!({"runId":"r", "epoch":1, "state":"running"});
        } else {
            row["requestedRun"] = json!({"runId":"r", "status":status, "usage":{}});
        }
        row
    }

    fn tail(kind: &str, status: &str) -> Value {
        json!({"total":2,"nextOffset":2,"hasMore":false,"entries":[{
            "id":"last", "kind":kind, "role":kind, "runId":"r", "run":{"status":status},
            "createdAtMs":50, "blocks":[{"kind":"text","text":"A message"}]
        }]})
    }

    #[tokio::test]
    async fn stop_revalidates_and_never_falls_back_to_session_or_queue_cancellation() {
        let _home = TestHome::new("council-stop");
        let mock = mock_agent();
        mock.default_data("get_session_presence", present(1));
        mock.default_data("get_state", snapshot("running"));
        let probe = work_probe("s", "r").await.unwrap();
        assert!(probe.active && !probe.ended && probe.stamp.is_none());
        let stop = || stop_work("s", "r", &probe.environment);
        for run in ["", " ", "r\n"] {
            assert_eq!(
                stop_work("s", run, &probe.environment).await.unwrap_err(),
                INVALID
            );
        }
        let mut other = snapshot("running");
        other["activeRun"]["runId"] = json!("newer");
        mock.push_run_state("r", other);
        assert_eq!(stop().await.unwrap_err(), STALE);
        mock.push_run_state("r", snapshot("completed"));
        assert_eq!(stop().await.unwrap_err(), STALE);
        let mut finalizing = snapshot("running");
        finalizing["activeRun"]["state"] = json!("finalizing");
        mock.push_run_state("r", finalizing);
        assert_eq!(stop().await.unwrap_err(), STALE);
        for (key, value) in [
            ("cwd", json!("/changed")),
            ("model", json!("future/other")),
            ("permissionLevel", json!("all")),
            ("sandboxTier", json!("auto")),
            ("sourceMeta", json!({"origin":"new"})),
            ("queryCount", json!(2)),
            ("agentInstanceId", json!("restarted")),
            ("sessionId", json!("other")),
        ] {
            let mut row = snapshot("running");
            row[key] = value;
            mock.push_run_state("r", row);
            assert_eq!(stop().await.unwrap_err(), STALE, "{key}");
        }
        for key in ["databaseId", "restoreGeneration"] {
            let mut moved = present(1);
            moved[key] = json!("replaced");
            mock.push_data("get_session_presence", moved);
            assert_eq!(stop().await.unwrap_err(), STALE, "{key}");
        }
        let mut task = snapshot("running");
        task["sourceMeta"] = json!({"taskId":"scheduled"});
        mock.push_run_state("r", task);
        assert_eq!(stop().await.unwrap_err(), NOT_FOUND);
        assert!(mock.requests_of("abort").is_empty());

        mock.push_data("abort", json!({"run_id":"r"}));
        stop().await.unwrap();
        mock.push_data("abort", json!({"run_id":"other"}));
        mock.push_data("abort", json!({}));
        mock.push("abort", Reply::Reject("is no longer active".into()));
        mock.push("abort", Reply::Status(tonic::Code::Unavailable, "ack lost"));
        for _ in 0..4 {
            assert_eq!(stop().await.unwrap_err(), UNKNOWN);
        }
        assert_eq!(mock.requests_of("abort").len(), 5);
        for cmd in mock.requests() {
            match cmd.r#type.as_str() {
                "get_session_presence" => assert_eq!(cmd.session_ids, ["s"]),
                "get_state" | "abort" => {
                    assert_eq!((cmd.session_id.as_str(), cmd.run_id.as_str()), ("s", "r"))
                }
                other => panic!("unexpected RPC: {other}"),
            }
        }
    }

    #[tokio::test]
    async fn only_an_idle_latest_terminal_supplies_the_raw_submit_revision() {
        let _home = TestHome::new("council-work-tail");
        let mock = mock_agent();
        mock.default_data("get_session_presence", present(9));
        mock.push_data("get_session_presence", present(1));
        mock.push_run_state("r", snapshot("running"));
        let live = work_probe("s", "r").await.unwrap();
        for (kind, status) in [
            ("assistant", "completed"),
            ("user", "cancelled"),
            ("tool", "cancelled"),
        ] {
            let current = snapshot(status);
            let decoded: State = serde_json::from_value(current.clone()).unwrap();
            for _ in 0..2 {
                mock.push_typed_data("get_state#r", current.clone());
            }
            mock.default_data("get_session_entries", tail(kind, status));
            let ended = work_probe("s", "r").await.unwrap();
            assert!(ended.ended && !ended.active);
            assert_eq!(ended.environment, live.environment);
            let expected = revision("db", "generation", 9, &decoded, None).unwrap();
            assert_eq!(ended.stamp.as_deref(), Some(expected.as_str()), "{kind}");
        }
        mock.default_data("get_state", snapshot("completed"));
        for (key, value) in [
            ("runId", json!("another-run")),
            ("run", json!({"status":"cancelled"})),
            ("role", json!("user")),
            (
                "blocks",
                json!([{"kind":"text","text":"```futureos-choice\ntitle: Choose\noption: a | One\noption: b | Two\n```"}]),
            ),
        ] {
            let mut page = tail("assistant", "completed");
            page["entries"][0][key] = value;
            mock.default_data("get_session_entries", page);
            let probe = work_probe("s", "r").await.unwrap();
            assert!(probe.ended && probe.stamp.is_none(), "{key}");
        }
        assert!(mock.requests_of("prompt").is_empty());
        assert!(mock.requests_of("list_sessions").is_empty());
    }

    #[tokio::test]
    async fn no_stamp_for_restart_recovery_scheduler_acks_or_uncertain_history() {
        let _home = TestHome::new("council-work-uncertain");
        let mock = mock_agent();
        mock.default_data("get_session_presence", present(3));
        let mut recovery = snapshot("running");
        recovery["activeRun"] = Value::Null;
        recovery["isStreaming"] = json!(false);
        recovery["interruptedRun"] = json!({"runId":"r", "state":"interrupted_by_restart"});
        let mut ack = recovery.clone();
        ack["interruptedRun"] = Value::Null;
        ack["recentTerminalAcks"] = json!([{"runId":"r", "clientRequestId":"r", "runSequence":1, "state":"cancelled", "reason":"withdrawn"}]);
        let mut foreign = snapshot("completed");
        foreign["requestedRun"]["runId"] = json!("other");
        for row in [
            recovery,
            ack,
            foreign,
            snapshot("unknown"),
            snapshot("interrupted"),
            snapshot("cancelled_before_start"),
        ] {
            mock.push_run_state("r", row);
            let probe = work_probe("s", "r").await.unwrap();
            assert!(!probe.active && !probe.ended && probe.stamp.is_none());
        }
        mock.push_run_state("r", snapshot("failed"));
        let failed = work_probe("s", "r").await.unwrap();
        assert!(!failed.active && failed.ended && failed.stamp.is_none());
        for (key, value) in [
            ("pendingApprovals", json!([{}])),
            ("queuedCount", json!(1)),
            ("isCompacting", json!(true)),
            ("eventJournalError", json!("offline")),
            ("permissionLevel", json!("all")),
        ] {
            let mut blocked = snapshot("completed");
            blocked[key] = value;
            mock.push_run_state("r", blocked);
            assert!(work_probe("s", "r").await.unwrap().stamp.is_none(), "{key}");
        }
        assert!(mock.requests_of("get_session_entries").is_empty());

        mock.default_data("get_state", snapshot("completed"));
        mock.default_data("get_session_entries", tail("assistant", "completed"));
        mock.push_data("get_session_presence", present(2));
        assert_eq!(work_probe("s", "r").await.unwrap_err(), STALE);
        let mut pending = snapshot("completed");
        pending["pendingApprovals"] = json!([{}]);
        mock.push_run_state("r", snapshot("completed"));
        mock.push_run_state("r", pending);
        assert_eq!(work_probe("s", "r").await.unwrap_err(), STALE);
        let mut old = present(3);
        old["sessions"][0]["revision"] = Value::Null;
        mock.push_data("get_session_presence", old);
        assert_eq!(work_probe("s", "r").await.unwrap_err(), UNAVAILABLE);
        assert!(mock.requests_of("prompt").is_empty());
        assert!(mock.requests_of("abort").is_empty());
    }

    #[tokio::test]
    async fn an_archive_or_empty_terminal_cannot_receive_an_update() {
        use crate::test_support::agent::{seed_thread, seed_workspace};
        let home = TestHome::new("controls-archive");
        let mock = mock_agent();
        assert_eq!(work_probe("s", "").await.unwrap_err(), INVALID);
        let failed = tail("assistant", "failed");
        assert!(!matches_tail(
            &serde_json::from_value(failed["entries"][0].clone()).unwrap(),
            "r",
            "failed"
        ));
        mock.default_data("get_session_presence", present(1));
        mock.default_data("get_state", snapshot("completed"));
        mock.default_data(
            "get_session_entries",
            json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
        );
        assert!(work_probe("s", "r").await.unwrap().stamp.is_none());
        let workspace = seed_workspace(home.path(), "archive");
        let thread = seed_thread(&workspace.id, Some("s"));
        crate::store::archive_thread(&thread.id).unwrap();
        assert_eq!(work_probe("s", "r").await.unwrap_err(), NOT_FOUND);
    }
}
