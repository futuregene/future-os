use super::*;
use crate::llm::schema::{FinishReason, ModelRequest, ModelStreamEvent};
use crate::models::{Model, Registry};
use std::sync::Arc;
use tokio_stream::wrappers::ReceiverStream;

/// Sends a write even when the Agent advertised no tools. This checks the
/// execution gate as well as the actual request, not just the prompt text.
#[derive(Default)]
struct Probe(
    parking_lot::Mutex<Vec<Vec<String>>>,
    parking_lot::Mutex<Vec<crate::types::AgentMessage>>,
);

#[async_trait::async_trait]
impl crate::types::LLMProvider for Probe {
    async fn stream_model(
        &self,
        request: ModelRequest,
    ) -> Result<ReceiverStream<ModelStreamEvent>> {
        use ModelStreamEvent::*;
        if let Some(user) = request.messages.iter().rev().find(|m| m.role == "user") {
            self.1.lock().push(user.clone());
        }
        let mut calls = self.0.lock();
        calls.push(request.tools.into_iter().map(|t| t.function.name).collect());
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        if calls.len() == 1 {
            tx.try_send(ToolInputStart {
                index: 0,
                id: "attempt".into(),
                name: "write".into(),
                arguments: Some(json!({"path":"guard-test.txt","content":"unexpected"})),
                provider_metadata: Default::default(),
            })
            .unwrap();
            tx.try_send(ToolInputEnd {
                index: 0,
                id: String::new(),
                name: String::new(),
                arguments: Value::Null,
                provider_metadata: Default::default(),
            })
            .unwrap();
        } else {
            tx.try_send(TextDelta {
                id: "text".into(),
                text: "done".into(),
            })
            .unwrap();
        }
        tx.try_send(Finish {
            reason: FinishReason::Stop,
            usage: None,
        })
        .unwrap();
        Ok(ReceiverStream::new(rx))
    }
}

fn registry(id: &str) -> Registry {
    Registry::from_models_and_auth(
        vec![Model {
            id: id.into(),
            provider: "test".into(),
            api_key: "fixture".into(),
            context_window: 64000,
            input: vec!["text".into(), "image".into()],
            output: vec!["text".into()],
            ..Default::default()
        }],
        "{}",
    )
}

fn ready(text: &str, created_by: &str) -> (AppState, RpcCommand, Arc<Probe>) {
    let state = with_reply(text, RUN_STATE_COMPLETED);
    *state.model_registry.write() = registry("selected");
    let probe = Arc::new(Probe::default());
    {
        let session = state.get_session("default").unwrap();
        let mut sess = session.write();
        sess.model = "test/selected".into();
        sess.created_by = created_by.into();
        if created_by == "council" {
            sess.source_meta = json!({"initialModel":sess.model});
        }
        sess.set_tools(&["write".into()]);
        let mut agent = sess.agent_loop.try_write().unwrap();
        agent.model_ref = sess.model.clone();
        agent.model = "selected".into();
        agent.provider = probe.clone();
    }
    let mut cmd = submission(&state);
    cmd.busy_policy = READ_ONLY_V2.into();
    (state, cmd, probe)
}

#[tokio::test]
async fn read_only_submit_cannot_skip_a_question_even_outside_council() {
    for created_by in ["", "council"] {
        let (state, cmd, probe) = ready(CARD, created_by);
        rejected(&state, cmd);
        assert!(probe.0.lock().is_empty());
    }
}

#[tokio::test]
async fn tool_free_snapshot_resists_unrequested_writes_without_mutating_chat() {
    let (state, cmd, probe) = ready("Done", "council");
    assert_tool_free(&state, cmd, &probe, "workspace").await;
}

async fn assert_tool_free(state: &AppState, cmd: RpcCommand, probe: &Probe, level: &str) {
    let session = state.get_session("default").unwrap();
    let response = send(state, cmd);
    assert_eq!(response["data"]["accepted_state"], "running", "{response}");
    {
        let sess = session.read();
        assert_eq!(sess.permission_level, level);
        assert_eq!(sess.custom_tool_names, Some(vec!["write".into()]));
        assert_eq!(sess.effective_run_tools(true).len(), 1);
        assert_eq!(sess.agent_loop.try_read().unwrap().tools.len(), 1);
    }
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while session.read().runtime.snapshot().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("synthetic run must terminate");
    let sess = session.read();
    assert_eq!(*probe.0.lock(), [Vec::<String>::new(), Vec::new()]);
    assert!(!std::path::Path::new(&sess.cwd)
        .join("guard-test.txt")
        .exists());
    assert!(sess
        .messages
        .read()
        .iter()
        .any(|m| m.role == "tool" && m.text().contains("denied")));
}

#[tokio::test]
async fn submit_attachments_reach_model_without_unlocking_tools_or_answers() {
    use crate::types::{Attachment, ContentBlock};
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("look.png");
    image::RgbImage::new(2, 2).save(&image).unwrap();
    let file = dir.path().join("note.txt");
    std::fs::write(&file, "file contents").unwrap();
    let files = vec![
        Attachment {
            path: image.display().to_string(),
            name: "look.png".into(),
            kind: "image".into(),
            thumbnail: None,
        },
        Attachment {
            path: file.display().to_string(),
            name: "note.txt".into(),
            kind: "file".into(),
            thumbnail: None,
        },
    ];
    let (state, mut cmd, probe) = ready("Done", "council");
    cmd.attachments = files.clone();
    let mut invalid = cmd.clone();
    invalid.attachments[0].path = "relative.png".into();
    rejected(&state, invalid);
    assert_tool_free(&state, cmd, &probe, "workspace").await;
    let messages = probe.1.lock();
    let user = &messages[0];
    assert!(user.content.iter().any(|b| matches!(b, ContentBlock::Image { image_url } if image_url.url.as_deref().is_some_and(|s| s.starts_with("data:image/")))));
    assert!(user.text().contains("note.txt"));
    assert!(!user.text().contains("file contents"));
    let (state, _, _) = ready(CARD, "council");
    let mut cmd = answer(&state);
    cmd.attachments = files;
    rejected(&state, cmd.clone());
    cmd.busy_policy = READ_ONLY_V2.into();
    rejected(&state, cmd);
}

#[tokio::test]
async fn a_restricted_answer_keeps_its_card_guard_and_cannot_downgrade() {
    let (state, _, probe) = ready(CARD, "council");
    state
        .get_session("default")
        .unwrap()
        .write()
        .set_permission_level("none");
    let mut cmd = answer(&state);
    rejected(&state, cmd.clone());
    cmd.busy_policy = READ_ONLY_V2.into();
    let mut missing = cmd.clone();
    missing.choice = None;
    rejected(&state, missing);
    assert_tool_free(&state, cmd, &probe, "none").await;
}

#[test]
fn no_tool_injection_or_model_fallback_before_admission() {
    let (state, cmd, probe) = ready("Done", "council");
    let mut fusion = cmd.clone();
    fusion.message = "  /fusion examine".into();
    rejected(&state, fusion);
    for model in [
        "codex-cli/x",
        "agy-cli/x",
        "opencode-cli/opencode-go/x",
        "bare",
    ] {
        assert!(!tool_free_model(model));
    }
    let session = state.get_session("default").unwrap();
    session.write().source_meta["initialModel"] = json!("test/other");
    // Even rebuilding the guard after an intervening turn cannot replace the
    // identity the host selected when creating a Council session.
    rejected(&state, submission(&state));
    session.write().source_meta["initialModel"] = json!("test/selected");
    session.read().agent_loop.try_write().unwrap().model_ref = "test/other".into();
    rejected(&state, cmd.clone());
    session.read().agent_loop.try_write().unwrap().model_ref = "test/selected".into();
    *state.model_registry.write() = registry("other");
    rejected(&state, cmd);
    assert!(probe.0.lock().is_empty());
}
