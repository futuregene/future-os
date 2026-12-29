#![cfg(all(test, feature = "gui"))]
use super::test_support::{mock_agent, seed_run, seed_thread, seed_workspace, TestHome};
use super::*;
#[cfg(feature = "gui")]
#[tokio::test]
async fn gui_prompt_notifies_acceptance_before_stream_completion() {
    let home = TestHome::new("gui-prompt-ack");
    let mock = mock_agent();
    let workspace = seed_workspace(home.path(), "ws");
    let thread = seed_thread(&workspace.id, None);
    crate::store::rename_thread(crate::store::RenameThreadInput {
        thread_id: thread.id.clone(),
        title: "New Chat".into(),
    })
    .expect("rename");
    let run = seed_run(&thread.id);
    mock.push_data(
        "new_session",
        serde_json::json!({"sessionId": "sess-gui-ack"}),
    );
    let (message, thread_id, run_id) = (
        "hello from the test".to_string(),
        thread.id.clone(),
        run.id.clone(),
    );
    let (notified_tx, mut notified_rx) = tokio::sync::mpsc::unbounded_channel();
    let channel = tauri::ipc::Channel::new(move |_| {
        let _ = notified_tx.send(());
        Ok(())
    });
    // The mock accepts prompts but its default stream remains pending.
    let prompt = crate::commands::forward_prompt_acceptance(
        AgentPromptRequest {
            message,
            model_context: String::new(),
            attachments: None,
            thread_id,
            session_id: None,
            run_id: Some(run_id),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        },
        Some(channel),
    );
    tokio::pin!(prompt);
    // Session setup (session RPCs plus the before-snapshot git capture) can be
    // slow on a loaded Windows CI runner. Wait for the acceptance notification
    // itself instead of a fixed budget that would have to cover both setup and
    // the still-pending stream.
    let reached = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::select! {
            biased;
            notified = notified_rx.recv() => notified.is_some(),
            _ = &mut prompt => false,
        }
    })
    .await;
    assert_eq!(
        reached.as_ref().ok().copied(),
        Some(true),
        "the acceptance notification must arrive before the stream completes; commands reached: {:?}",
        mock.requests()
            .iter()
            .map(|request| &request.r#type)
            .collect::<Vec<_>>()
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut prompt)
            .await
            .is_err(),
        "the response must still be streaming"
    );
}
