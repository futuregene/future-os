//! The conversation queue, as the desktop window sees it.
//!
//! The queue is the Agent's (see `agent_bridge::queue`), so this is a thin,
//! shared entry point: the same one the Remote host answers a phone from, so a
//! prompt held for this machine and one held for a paired computer are described
//! the same way.

use crate::{agent_bridge, store};
use serde_json::Value;

/// The session's run in flight and the rows waiting behind it.
///
/// A thread without an agent session yet (a draft conversation) has nothing in
/// flight, which is an empty queue rather than an error.
pub async fn session_queue(thread_id: &str) -> Result<Value, crate::Error> {
    let Some(thread) = store::get_thread(thread_id)? else {
        return Ok(agent_bridge::empty_queue());
    };
    let session_id = thread
        .agent_session_id
        .clone()
        .unwrap_or_else(|| thread.id.clone());
    agent_bridge::session_queue_snapshot(&session_id).await
}

/// Start a held message now, because the reader asked for it.
pub async fn release_queued_run(thread_id: &str, run_id: &str) -> Result<(), crate::Error> {
    let (session_id, run_id) = queued_run_session(thread_id, run_id)?;
    agent_bridge::release_queued_run(&session_id, &run_id).await
}

/// Take one held message back out of the queue before it leaves.
pub async fn cancel_queued_run(thread_id: &str, run_id: &str) -> Result<(), crate::Error> {
    let (session_id, run_id) = queued_run_session(thread_id, run_id)?;
    agent_bridge::cancel_queued_run(&session_id, &run_id).await
}

/// Correct one waiting message's words, without moving it in the queue.
///
/// The queue is the Agent's and it is ordered, so an edit is not a removal and a
/// re-send: a re-send would enter at the back, after messages the reader wrote
/// later. The words change where the row already waits; its files, images and
/// frozen run settings stay as they were accepted.
pub async fn edit_queued_run(
    thread_id: &str,
    run_id: &str,
    message: &str,
) -> Result<(), crate::Error> {
    edit_queued_run_with_choice(thread_id, run_id, message, None).await
}

/// The same in-place edit, restating the answer the corrected message sends.
///
/// `None` leaves the accepted answer alone (a words-only correction keeps the
/// pick); `Some` is the answer the new words state, which is what changing the
/// option on a waiting row sends.
pub async fn edit_queued_run_with_choice(
    thread_id: &str,
    run_id: &str,
    message: &str,
    choice: Option<future_rpc::payloads::QueuedRunChoice>,
) -> Result<(), crate::Error> {
    let (session_id, run_id) = queued_run_session(thread_id, run_id)?;
    agent_bridge::edit_queued_run_with_choice(&session_id, &run_id, message, choice).await
}

/// The conversation a queued run belongs to, and the run id to address.
///
/// The conversation comes from the caller — it is rendering that conversation's
/// queue, so it knows which one the row is on — and the local run row is only a
/// cross-check. Resolving the conversation *from the row* used to be the whole
/// rule, and it made a waiting message impossible to take back whenever the row
/// had no local run behind it: a prompt the Agent accepted from the goal plane,
/// from `future run --session`, or from any other client writing to it directly
/// is in the same queue (the queue is the Agent's, not this app's), but nothing
/// ever created a `runs` row for it here. Both buttons then failed at this
/// lookup, the window swallowed the error, and the row stayed put with nothing
/// said about why.
///
/// A row that *is* known here still decides one thing: it must belong to the same
/// conversation the caller named. Cancelling by a run id against the wrong
/// session would either fail or, worse, cancel somebody else's prompt.
fn queued_run_session(thread_id: &str, run_id: &str) -> Result<(String, String), crate::Error> {
    let run = store::get_run(run_id)?;
    // The caller's conversation decides; a call that names none (an older
    // frontend) falls back to the row's own, which is the only other address
    // there is.
    let thread_id = match (thread_id.trim(), &run) {
        ("", Some(run)) => run.thread_id.clone(),
        ("", None) => return Err("That queued message could not be found.".to_string().into()),
        (given, _) => given.to_string(),
    };
    let thread = store::get_thread(&thread_id)?
        .ok_or_else(|| "That queued message's conversation could not be found.".to_string())?;
    if let Some(run) = run {
        if run.thread_id != thread.id {
            return Err(format!("Queued message {run_id} belongs to another conversation.").into());
        }
    }
    let session_id = thread
        .agent_session_id
        .clone()
        .unwrap_or_else(|| thread.id.clone());
    Ok((session_id, run_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_store::test_support::HomeGuard;
    use crate::store;

    fn seeded(label: &str) -> (HomeGuard, store::ThreadRecord) {
        let home = HomeGuard::new(label);
        crate::store::initialize_app_store().expect("init store");
        let ws = crate::store::create_workspace(store::CreateWorkspaceInput {
            name: Some("WS".into()),
            path: std::env::temp_dir()
                .join(format!("futureos-queue-ws-{}", std::process::id()))
                .display()
                .to_string(),
            description: None,
            create_directory: Some(true),
        })
        .expect("create workspace");
        let thread = crate::store::create_thread(store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Queue".into()),
            workspace_id: Some(ws.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("agent-session".into()),
        })
        .expect("create thread");
        (home, thread)
    }

    /// The row a goal note or a CLI prompt leaves behind has no local run; the
    /// conversation the panel names is still enough to address it.
    #[test]
    fn a_queued_run_without_a_local_row_resolves_through_its_conversation() {
        let (_home, thread) = seeded("queue-no-local-run");
        let (session_id, run_id) = queued_run_session(&thread.id, "run_from_elsewhere")
            .expect("the named conversation can address the row");
        assert_eq!(session_id, "agent-session");
        assert_eq!(run_id, "run_from_elsewhere");
    }

    /// The local row, when there is one, still says which conversation the run
    /// belongs to — and a pair that disagrees is refused rather than acted on.
    #[test]
    fn a_run_recorded_in_another_conversation_is_refused() {
        let (_home, thread) = seeded("queue-foreign-run");
        let other = store::create_thread(store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Other".into()),
            workspace_id: Some(thread.workspace_id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("other-session".into()),
        })
        .expect("create second thread");
        store::create_run(store::CreateRunInput {
            id: Some("run_foreign".into()),
            thread_id: other.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create run");

        let error = queued_run_session(&thread.id, "run_foreign")
            .expect_err("a run from another conversation must not be cancelled through this one")
            .to_string();
        assert!(error.contains("another conversation"), "{error}");
    }

    /// Starting a waiting message now is a decision the staleness rule does not
    /// take away: the Agent is asked to run it, and the same conversation/session
    /// addressing as every other queue verb applies.
    #[tokio::test]
    async fn starting_a_waiting_message_now_reaches_the_agent_for_that_session() {
        let (_home, thread) = seeded("queue-release");
        let mock = crate::agent_bridge::test_support::mock_agent();

        release_queued_run(&thread.id, "run_waiting")
            .await
            .expect("the waiting row starts now");

        let sent = mock.requests_of("release_queued_run");
        assert_eq!(sent.len(), 1, "one release reached the Agent");
        assert_eq!(sent[0].run_id, "run_waiting");
        assert_eq!(
            sent[0].session_id, "agent-session",
            "in the conversation's own session, not the thread id"
        );
    }

    /// A correction changes the words where the row waits: it is not a removal
    /// and a re-send, which would enter at the back of the queue, after messages
    /// the reader wrote later. The answer the row already carries is left alone
    /// when the caller restates only the words.
    #[tokio::test]
    async fn a_correction_reaches_the_agent_in_place_and_keeps_the_accepted_answer() {
        let (_home, thread) = seeded("queue-edit");
        let mock = crate::agent_bridge::test_support::mock_agent();

        edit_queued_run(&thread.id, "run_waiting", "the corrected words")
            .await
            .expect("the waiting row takes the new words");

        let sent = mock.requests_of("edit_queued_run");
        assert_eq!(sent.len(), 1, "one edit reached the Agent");
        assert_eq!(sent[0].run_id, "run_waiting");
        assert_eq!(sent[0].session_id, "agent-session");
        assert_eq!(
            sent[0].message, "the corrected words",
            "the words travel unchanged"
        );
        assert!(
            sent[0].choice.is_none(),
            "a words-only correction does not touch the answer: {:?}",
            sent[0].choice
        );
    }

    /// Changing the pick on a waiting row sends the answer the new words state —
    /// and only the answer is news, so a message carrying nothing but a choice
    /// is a legitimate edit rather than an empty one.
    #[tokio::test]
    async fn restating_the_answer_on_a_waiting_row_sends_the_new_choice() {
        let (_home, thread) = seeded("queue-edit-choice");
        let mock = crate::agent_bridge::test_support::mock_agent();

        edit_queued_run_with_choice(
            &thread.id,
            "run_waiting",
            "picked b",
            Some(future_rpc::payloads::QueuedRunChoice {
                mode: "single".into(),
                title: "Which one?".into(),
                options: vec![
                    future_rpc::payloads::QueuedRunChoiceOption {
                        id: "a".into(),
                        label: "Option A".into(),
                    },
                    future_rpc::payloads::QueuedRunChoiceOption {
                        id: "b".into(),
                        label: "Option B".into(),
                    },
                ],
                selected_ids: vec!["b".into()],
            }),
        )
        .await
        .expect("the waiting row takes the new answer");

        let sent = mock.requests_of("edit_queued_run");
        assert_eq!(sent.len(), 1, "one edit reached the Agent");
        assert_eq!(sent[0].run_id, "run_waiting");
        assert_eq!(sent[0].message, "picked b");
        let choice = sent[0].choice.as_ref().expect("the new answer travels");
        assert_eq!(choice.mode, "single");
        assert_eq!(choice.title, "Which one?");
        assert_eq!(
            choice.options.len(),
            2,
            "the whole card travels, so the row can still switch again"
        );
        assert_eq!(
            choice.selected_ids,
            vec!["b".to_string()],
            "and the pick is the one the new words state"
        );
    }

    /// A conversation that has no agent session yet (a draft) shows an empty
    /// queue rather than an error: the window draws the same panel it draws for
    /// a session that has sent nothing.
    #[tokio::test]
    async fn a_conversation_that_is_not_there_reads_as_an_empty_queue() {
        let (_home, _thread) = seeded("queue-draft");
        let queue = session_queue("thread_that_does_not_exist")
            .await
            .expect("a missing conversation is an empty queue, not a failure");
        assert_eq!(queue["activeRunId"], serde_json::Value::Null);
        assert_eq!(queue["queued"], serde_json::json!([]));
        assert_eq!(queue["recentTerminalAcks"], serde_json::json!([]));
    }

    /// What the window draws comes from the Agent, normalised here: camelCase
    /// from a current Agent, snake_case from an older one, and the rows that
    /// merely say a finished turn settled are dropped — a client that announced
    /// them would report a waiting message that never existed.
    #[tokio::test]
    async fn the_queue_read_normalises_what_the_agent_sent() {
        let (_home, thread) = seeded("queue-read");
        let mock = crate::agent_bridge::test_support::mock_agent();
        mock.script(
            "get_state",
            true,
            serde_json::json!({
                "activeRun": { "runId": "run_live" },
                "queuedRuns": [
                    {
                        "runId": "run_a",
                        "queuePosition": 1,
                        "acceptedAt": "2026-12-10T00:00:00Z",
                        "displayText": "first",
                        "attachments": [],
                        "choice": null
                    },
                    {
                        "run_id": "run_b",
                        "queue_position": 2,
                        "accepted_at": "2026-12-10T00:00:01Z",
                        "display_text": "second"
                    }
                ],
                "recentTerminalAcks": [
                    { "runId": "run_merged", "reason": "merged" },
                    { "runId": "run_settled", "reason": "settled" }
                ]
            }),
            "",
        );

        let queue = session_queue(&thread.id).await.expect("queue");
        assert_eq!(queue["activeRunId"], serde_json::json!("run_live"));
        let queued = queue["queued"].as_array().expect("queued rows");
        assert_eq!(queued.len(), 2, "{queue}");
        assert_eq!(queued[0]["runId"], serde_json::json!("run_a"));
        assert_eq!(queued[0]["position"], serde_json::json!(1));
        assert_eq!(queued[0]["text"], serde_json::json!("first"));
        assert_eq!(queued[0]["state"], serde_json::json!("queued"));
        // The snake_case spelling of an older Agent lands in the same fields.
        assert_eq!(queued[1]["runId"], serde_json::json!("run_b"));
        assert_eq!(queued[1]["position"], serde_json::json!(2));
        assert_eq!(queued[1]["text"], serde_json::json!("second"));
        assert_eq!(
            queued[1]["attachments"],
            serde_json::json!([]),
            "an Agent that sends no files reads as a message with none"
        );
        let acks = queue["recentTerminalAcks"].as_array().expect("acks");
        let ids: Vec<&str> = acks
            .iter()
            .filter_map(|row| row["runId"].as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["run_merged"],
            "a settled turn is not an ack: {queue}"
        );
    }

    /// The cancel button has to reach the Agent *and* settle the local row: the
    /// run never starts, so no `agent_end` will arrive to settle it, and a row
    /// left running keeps the composer blocked.
    #[tokio::test]
    async fn taking_a_waiting_message_back_reaches_the_agent_and_settles_its_row() {
        let (_home, thread) = seeded("queue-cancel");
        let mock = crate::agent_bridge::test_support::mock_agent();
        store::create_run(store::CreateRunInput {
            id: Some("run_waiting".into()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create run");

        cancel_queued_run(&thread.id, "run_waiting")
            .await
            .expect("the queue entry is taken back");

        let sent = mock.requests_of("cancel_queued_run");
        assert_eq!(sent.len(), 1, "one cancel reached the Agent");
        assert_eq!(
            sent[0].run_id, "run_waiting",
            "the Agent is asked about this row"
        );
        assert_eq!(
            sent[0].session_id, "agent-session",
            "and in the conversation's own session"
        );

        let settled = store::get_run("run_waiting")
            .expect("read the row")
            .expect("the row survives");
        assert_eq!(settled.status, "cancelled", "{settled:?}");
        assert_eq!(
            settled.error_message.as_deref(),
            Some("Removed from the send queue."),
            "{settled:?}"
        );
    }

    /// Without the panel's conversation and without a row there is nothing to
    /// address: say so instead of guessing a session.
    #[test]
    fn an_unknown_row_with_no_conversation_is_an_error() {
        let (_home, _thread) = seeded("queue-unaddressable");
        let error = queued_run_session("", "run_unknown")
            .expect_err("an unaddressable row must not be guessed at")
            .to_string();
        assert!(error.contains("could not be found"), "{error}");
    }
}
