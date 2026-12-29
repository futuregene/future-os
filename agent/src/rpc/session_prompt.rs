use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::prompt_helpers::{
    approve_tool_path_if_present, build_frozen_user_message, prepare_session_tool_call,
    run_event_to_sse_for_storage,
};
#[cfg(test)]
use super::prompt_helpers::{build_user_message, build_user_message_with_model_context};
use super::ServerSession;
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScheduledPromptPayload {
    message: String,
    #[serde(default)]
    model_context: String,
    images: Vec<crate::types::ImageContent>,
    attachments: Vec<crate::types::Attachment>,
    /// The answer a `futureos-choice` card gave this prompt, if any.
    ///
    /// Kept with the acceptance rather than only in `message`, because the
    /// sentence that is sent names the picked options and not the ones the
    /// reader could still switch to — and a waiting row offers that switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice: Option<future_rpc::payloads::QueuedRunChoice>,
    settings: ScheduledSettingsSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScheduledSettingsSnapshot {
    settings_schema_version: u32,
    #[serde(default)]
    fusion_enabled: bool,
    model: String,
    thinking_level: String,
    cwd: String,
    auto_compaction: bool,
    auto_retry: bool,
    #[serde(default)]
    no_context_files: bool,
    permission_level: String,
    sandbox_tier: Option<String>,
}

mod image_snapshots;
use image_snapshots::FrozenMedia;

pub(super) struct AcceptedRunSnapshot {
    frozen_media: FrozenMedia,
    pub(super) automatic_persistent: bool,
    run_loop: crate::agent::Loop,
    settings: ScheduledSettingsSnapshot,
}

/// O(1) admission identity for the session cache. Later queued inputs must not
/// change which message prefix a background run snapshots for its first turn.
struct RunInputBoundary {
    length: usize,
    tail: Option<String>,
}
impl RunInputBoundary {
    fn capture(messages: &[crate::types::AgentMessage]) -> Self {
        Self {
            length: messages.len(),
            tail: messages
                .last()
                .and_then(|message| message.journal_entry_id())
                .map(str::to_owned),
        }
    }
    fn snapshot(
        &self,
        messages: &[crate::types::AgentMessage],
        interrupt: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<crate::types::AgentMessage>> {
        anyhow::ensure!(
            messages.len() == self.length
                && messages
                    .last()
                    .and_then(|message| message.journal_entry_id())
                    == self.tail.as_deref(),
            "accepted run input changed before its model snapshot was prepared"
        );
        let mut snapshot = Vec::with_capacity(messages.len());
        for message in messages {
            anyhow::ensure!(
                !interrupt.load(std::sync::atomic::Ordering::Relaxed),
                "run cancelled while preparing its input context"
            );
            snapshot.push(message.clone());
        }
        Ok(snapshot)
    }
}

/// Textual parts of one user turn. `message` is the exact user-authored text;
/// `model_context` is a non-display sidecar that remains at user-role trust.
///
/// `choice` is the answer a `futureos-choice` card gave this turn. It is
/// borrowed from the submission rather than owned here: the payload that
/// outlives this call copies it (see `ScheduledPromptPayload::choice`), and a
/// turn without a card carries none.
#[derive(Clone, Copy)]
pub(super) struct PromptText<'a> {
    automatic_persistent: bool,
    message: &'a str,
    model_context: &'a str,
    choice: Option<&'a future_rpc::payloads::QueuedRunChoice>,
}

impl<'a> PromptText<'a> {
    pub(super) fn new(message: &'a str, model_context: &'a str) -> Self {
        Self {
            message,
            model_context,
            choice: None,
            automatic_persistent: false,
        }
    }

    /// The same turn, carrying the answer a choice card gave it.
    pub(super) fn with_choice(
        mut self,
        choice: Option<&'a future_rpc::payloads::QueuedRunChoice>,
    ) -> Self {
        self.choice = choice;
        self
    }

    pub(super) fn continuation(message: &'a str) -> Self {
        Self {
            automatic_persistent: true,
            ..Self::new(message, "")
        }
    }

    fn user_only(message: &'a str) -> Self {
        Self::new(message, "")
    }
}

/// Test-only hook fired by `start_next_scheduled` right after it peeks the
/// front queued run, keyed on that run id, so a test can reorder/drain the
/// queue before `prompt_internal` calls `start_next` (FIFO-mismatch / empty
/// dequeue defensive arms). One slot per run id: parallel tests with
/// distinct run ids never overwrite or consume each other's hook (a single
/// shared `Option` slot would race — the last test to arm it wins and the
/// other test's peek finds nothing).
/// Whether this run's sandbox policy is "完全访问" (fully open, no approval
/// sandbox): the user has authorized the agent to act on this desktop, so a
/// per-app Computer Use consent card must not be raised for every app.
///
/// Requires a resolved Off policy without the model reviewer; a run without
/// any sandbox policy (dormant legacy sandbox) and the `auto`/model-reviewed
/// modes still go through the ordinary per-app consent gate.
pub(super) fn computer_use_full_access_policy(
    policy: Option<&crate::sandbox::SandboxPolicy>,
) -> bool {
    matches!(policy, Some(policy)
        if !policy.model_reviewer && policy.tier == crate::sandbox::SandboxTier::Off)
}

fn computer_use_full_access(
    policy: Option<&crate::sandbox::SandboxPolicy>,
    sandbox: &crate::sandbox::ResolvedSandbox,
) -> bool {
    computer_use_full_access_policy(policy) && sandbox.tier == crate::sandbox::SandboxTier::Off
}

#[cfg(test)]
mod computer_use_full_access_tests {
    use super::computer_use_full_access;
    use crate::sandbox::{ResolvedSandbox, SandboxPolicy, SandboxTier};

    fn resolved(workspace: &std::path::Path, mode: &str) -> ResolvedSandbox {
        ResolvedSandbox::resolve_with_session(
            &SandboxPolicy::from_mode(mode),
            &workspace.to_string_lossy(),
            std::sync::Arc::new(parking_lot::Mutex::new(Vec::new())),
        )
    }

    #[test]
    fn only_the_unreviewed_off_tier_skips_the_per_app_consent() {
        let workspace = std::env::temp_dir();
        let off = SandboxPolicy::from_mode("off");
        // 完全访问: no sandbox, no model review, no per-app consent card.
        assert!(computer_use_full_access(
            Some(&off),
            &resolved(&workspace, "off")
        ));

        // Manual / sandbox tiers keep the explicit per-app consent card.
        for mode in ["manual", "sandbox"] {
            let policy = SandboxPolicy::from_mode(mode);
            assert!(!computer_use_full_access(
                Some(&policy),
                &resolved(&workspace, mode)
            ));
        }
        // 自动审批 never skips consent: the model reviewer decides, not the user.
        let auto = SandboxPolicy::from_mode("auto");
        assert!(auto.model_reviewer);
        assert!(!computer_use_full_access(
            Some(&auto),
            &resolved(&workspace, "auto")
        ));

        // No policy (non-GUI clients): the legacy sandbox is dormant; keep the
        // consent gate there too.
        let dormant = resolved(&workspace, "off");
        assert!(!computer_use_full_access(None, &dormant));
        assert_eq!(dormant.tier, SandboxTier::Off);
    }
}

#[cfg(test)]
type ScheduledDequeueHook = Box<dyn Fn(&mut ServerSession) + Send>;

#[cfg(test)]
static SCHEDULED_DEQUEUE_HOOK: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, ScheduledDequeueHook>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

/// Test-only hook fired by `prompt_internal` right before `runtime.spawn`,
/// keyed on the accepted run id, so a test can occupy the task slot and
/// reach the spawn double-occupancy error arm. Single-slot `Option`: exactly
/// one test uses it, so no cross-test arm/consume race exists.
#[cfg(test)]
type SessionHook = Option<(String, Box<dyn Fn(&mut ServerSession) + Send>)>;

#[cfg(test)]
static RUN_SPAWN_HOOK: parking_lot::Mutex<SessionHook> = parking_lot::Mutex::new(None);

/// Test-only flag: when set to a run id, `prompt_internal` fails right after
/// `start_next` made that run active (without finishing it), so the enqueue
/// error arm's `finish_active` branch is reachable.
#[cfg(test)]
static POST_START_FAIL_RUN: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

#[cfg(test)]
fn take_post_start_failure(run_id: &str) -> Option<String> {
    let mut slot = POST_START_FAIL_RUN.lock();
    if matches!(slot.as_deref(), Some(run) if run == run_id) {
        slot.take()
    } else {
        None
    }
}

/// Test-only registry of the run callbacks `prompt_internal` built for a
/// session, so a test can invoke the *production* closures with production
/// inputs and assert what they do. Two of them cannot run at runtime on a host
/// without a working sandbox backend (`escalation`, `on_sandboxed`), and the
/// third (`on_checkpoint`) is shadowed by the compaction ticket whenever a
/// compaction journal is present — which, in this wiring, is exactly when the
/// callback is installed. Keyed by session id: tests use distinct session ids
/// and never consume each other's capture. Absent from non-test builds.
#[cfg(test)]
struct RunCallbacksForTest {
    on_checkpoint: crate::agent::CheckpointCallback,
    escalation: crate::sandbox::EscalationRequester,
    on_sandboxed: crate::tools::SandboxedNotifier,
}

#[cfg(test)]
static RUN_CALLBACKS_FOR_TEST: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, RunCallbacksForTest>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn capture_run_callbacks_for_test(
    session_id: &str,
    on_checkpoint: crate::agent::CheckpointCallback,
    escalation: crate::sandbox::EscalationRequester,
    on_sandboxed: crate::tools::SandboxedNotifier,
) {
    RUN_CALLBACKS_FOR_TEST.lock().insert(
        session_id.to_string(),
        RunCallbacksForTest {
            on_checkpoint,
            escalation,
            on_sandboxed,
        },
    );
}

impl ServerSession {
    #[cfg(test)]
    pub(super) fn scheduled_setting_summary(
        &self,
        run_id: &str,
    ) -> Option<(String, String, bool, String)> {
        self.scheduled_snapshots.get(run_id).map(|snapshot| {
            (
                snapshot.settings.model.clone(),
                snapshot.settings.thinking_level.clone(),
                snapshot.settings.auto_retry,
                snapshot.settings.permission_level.clone(),
            )
        })
    }

    #[cfg(test)]
    pub(super) fn scheduled_attachments(
        &self,
        run_id: &str,
    ) -> Option<Vec<crate::types::Attachment>> {
        let request = self
            .scheduler
            .queued()
            .into_iter()
            .find(|run| run.run_id == run_id)?;
        let payload: ScheduledPromptPayload = serde_json::from_value(request.payload).ok()?;
        Some(payload.attachments)
    }

    pub fn enqueue_prompt(
        &mut self,
        msg: &str,
        images: &[crate::types::ImageContent],
        attachments: &[crate::types::Attachment],
        requested_run_id: Option<&str>,
        client_request_id: &str,
        busy_policy: crate::runtime::BusyPolicy,
    ) -> Result<crate::runtime::RunAck> {
        self.enqueue_prompt_with_model_context(
            PromptText::user_only(msg),
            images,
            attachments,
            requested_run_id,
            client_request_id,
            busy_policy,
        )
    }

    pub(super) fn enqueue_prompt_with_model_context(
        &mut self,
        prompt: PromptText<'_>,
        images: &[crate::types::ImageContent],
        attachments: &[crate::types::Attachment],
        requested_run_id: Option<&str>,
        client_request_id: &str,
        busy_policy: crate::runtime::BusyPolicy,
    ) -> Result<crate::runtime::RunAck> {
        // Provider and model configuration is deliberately NOT copied into the
        // session or scheduled payload. The accepted run freezes user/session
        // choices, while every actual LLM request resolves the selected
        // provider/model reference from the Agent's latest authoritative
        // Registry snapshot (key, base URL, protocol, headers, modalities,
        // context window, and token limits).
        if self.deleting {
            return Err(crate::runtime::RunQueueError::Deleting.into());
        }
        if self
            .history_reset_in_progress
            .load(std::sync::atomic::Ordering::Acquire)
        {
            anyhow::bail!("session history reset is in progress");
        }
        let persistence_unavailable = |error: anyhow::Error| {
            crate::runtime::RunQueueError::PersistenceUnavailable(format!("{error:#}"))
        };
        if !self.ephemeral {
            self.session_manager
                .ensure_execution_allowed(&self.session_id)
                .map_err(persistence_unavailable)?;
        }
        let fingerprint_input = serde_json::json!({
            "message":prompt.message,"modelContext":prompt.model_context,"images":images,"attachments":attachments
        });
        let receipt_fingerprint =
            crate::session::compaction_ops::canonical_hash(&fingerprint_input)?;
        if !self.ephemeral && !self.scheduler.knows_request(client_request_id) {
            if let Some((run, sequence, fingerprint)) = self
                .session_manager
                .queued_receipt(&self.session_id, client_request_id)
                .map_err(persistence_unavailable)?
            {
                anyhow::ensure!(
                    fingerprint == receipt_fingerprint
                        && requested_run_id.is_none_or(|id| id.is_empty() || id == run),
                    "client request id already belongs to another accepted input"
                );
                return Ok(crate::runtime::RunAck {
                    run_id: run,
                    run_epoch: 0,
                    accepted_state: crate::runtime::RunAcceptedState::Existing,
                    run_sequence: Some(u64::try_from(sequence)?),
                    queue_position: None,
                });
            }
        }
        if !self.scheduler.knows_request(client_request_id) {
            if let Some(run_id) = requested_run_id.filter(|run_id| !run_id.is_empty()) {
                let journal_exists = self
                    .session_manager
                    .storage()
                    .map_err(persistence_unavailable)?
                    .has_events(&self.session_id, run_id)
                    .map_err(persistence_unavailable)?;
                let transcript_exists = if self.broadcaster.uses_segmented_storage() {
                    self.session_manager
                        .storage()
                        .map_err(persistence_unavailable)?
                        .has_transcript_run(&self.session_id, run_id)
                        .map_err(persistence_unavailable)?
                } else {
                    self.session_manager
                        .load(&self.session_id)
                        .ok()
                        .is_some_and(|session| {
                            session.entries.iter().any(|entry| {
                                entry
                                    .content
                                    .as_ref()
                                    .and_then(|content| content.get("run_id"))
                                    .and_then(serde_json::Value::as_str)
                                    == Some(run_id)
                            })
                        })
                };
                let admitted = self
                    .session_manager
                    .has_queued_receipt_run(&self.session_id, run_id)
                    .map_err(persistence_unavailable)?;
                if journal_exists || transcript_exists || admitted {
                    return Err(
                        crate::runtime::RunQueueError::DuplicateRunId(run_id.to_string()).into(),
                    );
                }
            }
        }
        if let Some(error) = self
            .broadcaster
            .persistence_error()
            .or_else(|| self.persistence.last_error())
        {
            return Err(crate::runtime::RunQueueError::PersistenceUnavailable(error).into());
        }
        let fusion_enabled = future_fusion::fusion_prompt(prompt.message).is_some();
        if fusion_enabled {
            anyhow::ensure!(
                crate::fusion::settings_enabled()?,
                "Fusion is disabled in settings"
            );
            anyhow::ensure!(
                self.created_by != "fusion",
                "Recursive Fusion is prohibited"
            );
            anyhow::ensure!(
                !future_fusion::fusion_prompt(prompt.message)
                    .unwrap_or_default()
                    .is_empty(),
                "Use /fusion followed by a task"
            );
            anyhow::ensure!(
                crate::fusion::available(),
                "Fusion is unavailable: start or upgrade the FutureOS host"
            );
        }
        let settings = ScheduledSettingsSnapshot {
            settings_schema_version: 1,
            fusion_enabled,
            model: self.model.clone(),
            thinking_level: self.thinking_level.clone(),
            cwd: self.cwd.clone(),
            auto_compaction: self.auto_compaction,
            auto_retry: self.auto_retry,
            no_context_files: self.no_context_files,
            permission_level: self.permission_level.clone(),
            sandbox_tier: self
                .sandbox_policy
                .as_ref()
                .map(|policy| policy.mode().to_string()),
        };
        // Freeze the provider, model, tools and AgentConfig before accepting.
        // A queued run must not observe a later set_model/set_thinking/tools
        // command merely because it starts after that command.
        let run_loop = self
            .agent_loop
            .try_read()
            .map_err(|_| anyhow::anyhow!("session run configuration is busy"))?
            .independent_copy();
        // A transport retry returns the original acceptance even after the
        // source file has disappeared. Never re-snapshot it on replay.
        let frozen_media = if self.scheduler.knows_request(client_request_id) {
            FrozenMedia::default()
        } else {
            self.freeze_media(attachments, &settings.model, prompt)?
        };
        let payload = serde_json::to_value(ScheduledPromptPayload {
            message: prompt.message.to_string(),
            model_context: prompt.model_context.to_string(),
            images: images.to_vec(),
            // Display paths stay intact. Media snapshots live outside the scheduler JSON.
            attachments: attachments.to_vec(),
            // The card's answer travels with the acceptance. Whatever the
            // message says is still what a run sends (the sentence is built on
            // the client, §7 of the design); this copy is what lets a waiting
            // row re-offer the card's other options before it runs.
            choice: prompt.choice.cloned(),
            settings: settings.clone(),
        })?;
        // Keep an explicitly authorized PDF in its own queue row. Follow-ups
        // must neither acquire its authorization nor replace the selected model.
        let busy_policy = if busy_policy.coalesces()
            && settings.model.starts_with("agy-cli/")
            && image_snapshots::pdf_command(prompt.message)
        {
            crate::runtime::BusyPolicy::EnqueueIfBusy
        } else {
            busy_policy
        };
        let durable_payload = payload.clone();
        let queue_only = self.runtime.snapshot().is_some()
            || self.runtime.has_owned_task()
            || self.scheduler.active().is_some();
        // A manual compaction settles the queue question before the busy policy
        // can. A superseding prompt means "drop what is waiting, run mine" —
        // but while the fence is up there is no active run to interrupt, and the
        // messages already queued are not stale leftovers to cancel: they have
        // waited exactly as long as this one does, behind the same summary.
        // Interrupting anything there would be a claim the session cannot honour
        // (the transcript is being replaced, so no run may start), and it would
        // throw away a peer's acceptance for nothing. The prompt is therefore
        // accepted as a plain append — `replace_queued: false` — and runs in
        // arrival order once the checkpoint lands.
        //
        // The fence is read *before* the acceptance because it decides the
        // operation, and it cannot miss the compaction's own wake: that wake is
        // delivered under this session's write guard, which this call holds for
        // its whole body, so it either ran already — the flag is clear and this
        // is an ordinary prompt — or it waits for the lock and finds this one
        // queued.
        let fence_up = self
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire);
        let supersede = busy_policy == crate::runtime::BusyPolicy::SupersedeSession;
        let replace_queued = supersede && !fence_up;
        let (ack, superseded, superseded_active) = if supersede {
            let (ack, cancelled, active) = self.scheduler.supersede(
                client_request_id,
                requested_run_id,
                payload,
                replace_queued,
            )?;
            (ack, cancelled, active)
        } else {
            (
                self.scheduler
                    .accept(client_request_id, requested_run_id, busy_policy, payload)?,
                Vec::new(),
                None,
            )
        };
        if ack.accepted_state == crate::runtime::RunAcceptedState::Existing {
            return Ok(ack);
        }
        // A manual compaction owns the transcript until it commits. A prompt
        // written into it is still accepted — that is a message, not a change to
        // the conversation the summary reads — but it must not start: the run
        // would append to the very transcript being replaced, and the summary's
        // commit would then disagree with it. It waits exactly like a prompt
        // written behind a run, and `on_compaction_finished` starts it when the
        // fence opens.
        //
        // The fence is read *after* the acceptance, so a compaction that settled
        // in between cannot be missed: its wake runs under this session's lock
        // (`on_compaction_finished` takes the write guard), so it either ran
        // before this point — its flag is already clear and this prompt starts
        // itself — or it runs after this insertion and finds the prompt waiting.
        let compacting = self
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire);
        let queue_only = queue_only || compacting;
        if queue_only && !self.ephemeral {
            let mut message =
                frozen_media.message(prompt, images, attachments, FrozenMedia::RECEIPT_INPUTS);
            let metadata = message.metadata.get_or_insert_with(serde_json::Map::new);
            metadata.insert("run_id".into(), ack.run_id.clone().into());
            metadata.insert("client_request_id".into(), client_request_id.into());
            let user = crate::session::agent_message_to_entry(&message);
            if let Err(error) = self.session_manager.record_queued_receipt(
                &self.session_id,
                client_request_id,
                &ack,
                &receipt_fingerprint,
                &durable_payload,
                &user,
            ) {
                let _ = self.scheduler.cancel_queued(
                    &ack.run_id,
                    crate::runtime::QueuedCancellationReason::Cancelled,
                );
                return Err(persistence_unavailable(error).into());
            }
        }
        for request in superseded {
            if !self.ephemeral {
                if let Err(error) = self
                    .session_manager
                    .cancel_queued_receipt(&self.session_id, &request.run_id)
                {
                    let _ = self.scheduler.cancel_queued(
                        &ack.run_id,
                        crate::runtime::QueuedCancellationReason::Cancelled,
                    );
                    let _ = self
                        .session_manager
                        .cancel_queued_receipt(&self.session_id, &ack.run_id);
                    return Err(persistence_unavailable(error).into());
                }
            }
            self.scheduled_snapshots.remove(&request.run_id);
        }
        self.scheduled_snapshots.insert(
            ack.run_id.clone(),
            AcceptedRunSnapshot {
                frozen_media,
                run_loop,
                settings,
                automatic_persistent: prompt.automatic_persistent,
            },
        );
        // Only a supersede that actually replaced the queue asked for the
        // interruption this delivers: an append (the compaction case) leaves any
        // run alone.
        if replace_queued && (superseded_active.is_some() || self.runtime.snapshot().is_some()) {
            if let Some(active) = self.runtime.snapshot() {
                let _ = self.runtime.request_abort(Some(&active.run_id));
            }
        }
        if compacting {
            // Held, at its place in the queue, with its durable acceptance
            // written above: a session that restarts mid-compaction still
            // restores it.
            return Ok(ack);
        }
        if self.runtime.snapshot().is_none() {
            if self.runtime.has_owned_task() || self.scheduler.active().is_some() {
                // Completion delivery can lag behind BOTH control and task-slot
                // cleanup. Only the completion worker releases scheduler.active.
                // The prior run has finalized its control lease but its task
                // monitor still owns the slot. Keep both the request and its
                // accepted execution snapshot queued; the completion wake will
                // start it after the task is fully gone.
                return Ok(ack);
            }
            return match self.start_next_scheduled() {
                Ok(running) => Ok(running),
                Err(error) => {
                    if self
                        .scheduler
                        .active()
                        .is_some_and(|(active, _)| active.run_id == ack.run_id)
                    {
                        let _ = self.scheduler.finish_active(&ack.run_id);
                    } else {
                        let _ = self.scheduler.cancel_queued(
                            &ack.run_id,
                            crate::runtime::QueuedCancellationReason::Cancelled,
                        );
                    }
                    self.scheduled_snapshots.remove(&ack.run_id);
                    Err(error)
                }
            };
        }
        Ok(ack)
    }

    /// Correct the words of one waiting prompt, keeping where it waits.
    ///
    /// The queue moves the row in place (see `InMemoryRunQueue::edit_queued`), and
    /// this is the half that has to follow it: a queued prompt also owns a durable
    /// acceptance, and that copy is what a restart restores. Left alone, it would
    /// replay the message as it was written rather than as it was corrected —
    /// losing the reader's fix at the one moment it is all that survives.
    ///
    /// The acceptance's identity is deliberately *not* rewritten: the run id, its
    /// sequence and the fingerprint stay the ones the submission was accepted as,
    /// so a client retrying that request id is still answered as a duplicate of
    /// the same acceptance and not as a conflict with a different one.
    ///
    /// The in-memory queue is the visible truth and is already changed when the
    /// durable copy is written, so a storage failure here is reported loudly and
    /// not thrown back at the reader: their row says what they just typed, and
    /// only a restart would reveal the older words.
    pub fn edit_queued_run(&mut self, run_id: &str, message: &str) -> Result<()> {
        self.edit_queued_run_with_choice(run_id, message, None)
    }

    /// Correct one waiting prompt, optionally restating the answer it sends.
    ///
    /// `choice` is `None` for a words-only correction: the accepted answer stays
    /// exactly as it was, so fixing a typo cannot silently drop which option the
    /// reader picked. When it is `Some`, it is the answer the new words state —
    /// the caller derives both together, because a row whose chip and text
    /// disagreed about what will be sent would be worse than either alone.
    pub fn edit_queued_run_with_choice(
        &mut self,
        run_id: &str,
        message: &str,
        choice: Option<future_rpc::payloads::QueuedRunChoice>,
    ) -> Result<()> {
        self.edit_queued_run_with_attachments(run_id, message, choice, Vec::new())
    }

    /// The same in-place edit, also carrying files the reader just added.
    ///
    /// `attachments` are appended to the ones the prompt was accepted with, never
    /// substituted for them: a client adding one photo to a waiting message does
    /// not hold the paths of the files it already carried, so "add these" is the
    /// only statement it can honestly make. The row keeps its place in the queue
    /// — which is the point, because the cancel-and-send-again this replaces sent
    /// the amended message to the back of an order the reader chose by hand.
    pub fn edit_queued_run_with_attachments(
        &mut self,
        run_id: &str,
        message: &str,
        choice: Option<future_rpc::payloads::QueuedRunChoice>,
        attachments: Vec<crate::types::Attachment>,
    ) -> Result<()> {
        let snapshot = self
            .scheduled_snapshots
            .get(run_id)
            .ok_or_else(|| crate::runtime::RunQueueError::RunNotQueued(run_id.to_owned()))?;
        // An edit cannot silently authorize the old row's attachments, or
        // retain an upload after the user removed the opt-in command.
        let adding_pdf = snapshot.settings.model.starts_with("agy-cli/")
            && image_snapshots::pdf_command(message);
        anyhow::ensure!(
            snapshot.frozen_media.pdfs.is_empty() && !adding_pdf,
            "Cancel and resend /agy-pdf with the intended attachments instead of editing a queued upload"
        );
        let added = self.freeze_media(
            &attachments,
            &snapshot.settings.model,
            PromptText::user_only(message),
        )?;
        let appended: Vec<serde_json::Value> = attachments
            .iter()
            .map(|attachment| serde_json::to_value(attachment).unwrap_or(serde_json::Value::Null))
            .collect();
        let edited = self
            .scheduler
            .edit_queued_with_choice(run_id, message, choice, appended)?;
        let snapshot = self
            .scheduled_snapshots
            .get_mut(run_id)
            .expect("checked before editing");
        snapshot.frozen_media.append(added);
        if self.ephemeral {
            return Ok(());
        }
        let payload: ScheduledPromptPayload = serde_json::from_value(edited.payload)?;
        let mut user = snapshot.frozen_media.message(
            PromptText::new(&payload.message, &payload.model_context),
            &payload.images,
            &payload.attachments,
            FrozenMedia::RECEIPT_INPUTS,
        );
        let metadata = user.metadata.get_or_insert_with(serde_json::Map::new);
        metadata.insert("run_id".into(), edited.run_id.clone().into());
        metadata.insert(
            "client_request_id".into(),
            edited.client_request_id.clone().into(),
        );
        let user = crate::session::agent_message_to_entry(&user);
        if let Err(error) =
            self.session_manager
                .replace_queued_receipt_input(&self.session_id, run_id, &user)
        {
            tracing::error!(
                session_id = %self.session_id,
                run_id = %run_id,
                %error,
                "edited queued prompt: the durable acceptance keeps its older words"
            );
        }
        Ok(())
    }

    pub(super) fn start_next_scheduled(&mut self) -> Result<crate::runtime::RunAck> {
        self.start_next_scheduled_at(crate::runtime::QueueBoundary::Idle)
    }

    /// The turn boundary: a run just ended, and what waited behind it is what
    /// runs next.
    ///
    /// The distinction is the staleness rule's, not a convenience: a row queued
    /// into a long turn was waiting for *that run*, so the run's length never
    /// makes it stale (see [`crate::runtime::QueueBoundary`]).
    #[cfg(test)]
    pub(super) fn start_next_scheduled_after_run(&mut self) -> Result<crate::runtime::RunAck> {
        self.start_next_scheduled_at(crate::runtime::QueueBoundary::AfterRun)
    }

    pub(super) fn start_next_scheduled_at(
        &mut self,
        boundary: crate::runtime::QueueBoundary,
    ) -> Result<crate::runtime::RunAck> {
        let _admission = self.service_work.enter()?;
        if let Some(error) = self
            .broadcaster
            .persistence_error()
            .or_else(|| self.persistence.last_error())
        {
            return Err(crate::runtime::RunQueueError::PersistenceUnavailable(error).into());
        }
        // Anything that has waited too long stops being automatic here, at the
        // one moment it could start by itself. It stays queued and visible; a
        // person releasing it is the only way it runs.
        let parked = self.scheduler.park_stale(boundary);
        if !parked.is_empty() {
            tracing::info!(
                event = "queued_runs_parked",
                session_id = %self.session_id,
                runs = ?parked
                    .iter()
                    .map(|parked| (parked.run_id.as_str(), parked.reason.as_str()))
                    .collect::<Vec<_>>(),
                "queued prompts parked for the reader to release"
            );
        }
        let request = self
            .scheduler
            .next_startable()
            .ok_or_else(|| anyhow::anyhow!("there is no queued run to start"))?;
        let mut payload: ScheduledPromptPayload = serde_json::from_value(request.payload.clone())?;
        // Follow-up coalescing (opt-in per request via `enqueue_coalescing`):
        // the requests queued directly behind the front one fold into it, so a
        // burst of supplements is answered together in ONE run instead of one by
        // one. Their text, model-context sidecar, images and attachments are
        // appended in queue order — nothing is dropped, nothing is reordered —
        // while the EXECUTION configuration (model, thinking level, cwd,
        // permissions, sandbox) comes from the LAST folded request: the user's
        // latest instruction decides how the combined turn runs.
        // Fold before activation so the merged message is built once. If
        // activation fails, close every unstarted receipt together and retain
        // the original inputs in history without waiting for a process restart.
        let folded = self.scheduler.drain_coalescing_after_first();
        let affected: Vec<String> = std::iter::once(request.run_id.clone())
            .chain(folded.iter().map(|run| run.run_id.clone()))
            .collect();
        let activation = (|| {
            for trailing in &folded {
                let trailing_payload: ScheduledPromptPayload =
                    serde_json::from_value(trailing.payload.clone())?;
                if !payload.message.is_empty() && !trailing_payload.message.is_empty() {
                    payload.message.push_str("\n\n");
                }
                payload.message.push_str(&trailing_payload.message);
                if !payload.model_context.is_empty() && !trailing_payload.model_context.is_empty() {
                    payload.model_context.push_str("\n\n");
                }
                payload
                    .model_context
                    .push_str(&trailing_payload.model_context);
                payload.images.extend(trailing_payload.images);
                payload.attachments.extend(trailing_payload.attachments);
                payload.settings.fusion_enabled |= trailing_payload.settings.fusion_enabled;
            }
            // The front request keeps the run identity it was acknowledged with
            // (run id, sequence, client request id) — only the effective settings
            // move to the last folded request.
            let coalesced_run_ids: Vec<String> = folded
                .iter()
                .map(|trailing| trailing.run_id.clone())
                .collect();
            let missing = || anyhow::anyhow!("accepted run snapshot is unavailable");
            let mut snapshot = self
                .scheduled_snapshots
                .remove(&request.run_id)
                .ok_or_else(missing)?;
            for trailing in &folded {
                let mut next = self
                    .scheduled_snapshots
                    .remove(&trailing.run_id)
                    .ok_or_else(missing)?;
                anyhow::ensure!(
                    snapshot.frozen_media.pdfs.is_empty() && next.frozen_media.pdfs.is_empty(),
                    "Send /agy-pdf separately; coalescing could change the authorized model or attachments"
                );
                snapshot.frozen_media.append(next.frozen_media);
                next.frozen_media = snapshot.frozen_media;
                snapshot = next;
            }
            // Keep the payload's own copy of the effective settings consistent, so a
            // later reader sees the configuration this run actually uses.
            let fusion_enabled = payload.settings.fusion_enabled;
            snapshot.settings.fusion_enabled = fusion_enabled;
            payload.settings = snapshot.settings.clone();
            debug_assert_eq!(snapshot.settings.model, payload.settings.model);
            #[cfg(test)]
            {
                let mut slots = SCHEDULED_DEQUEUE_HOOK.lock();
                if let Some(hook) = slots.remove(&request.run_id) {
                    hook(self);
                }
            }
            self.prompt_internal(
                PromptText::new(&payload.message, &payload.model_context),
                &payload.images,
                &payload.attachments,
                Some(&request.run_id),
                Some(&request.client_request_id),
                Some(&request),
                Some(snapshot),
                &coalesced_run_ids,
            )
        })();
        let lease = match activation {
            Ok(lease) => lease,
            Err(error) => {
                if !self.ephemeral {
                    if crate::persistent::ENABLED {
                        if let Err(cleanup_error) =
                            crate::persistent::activation_failed(self, &request.run_id)
                        {
                            tracing::error!(%cleanup_error,"could not release failed persistent activation");
                        }
                    }
                    if let Err(storage_error) = self
                        .session_manager
                        .cancel_queued_receipts(&self.session_id, &affected)
                    {
                        tracing::error!(%storage_error,"unstarted accepted inputs retained for restart recovery");
                    }
                    self.flush_cancelled_receipts_when_idle();
                }
                return Err(error);
            }
        };
        Ok(crate::runtime::RunAck {
            run_id: lease.run_id,
            run_epoch: lease.epoch,
            accepted_state: crate::runtime::RunAcceptedState::Running,
            run_sequence: lease.run_sequence,
            queue_position: None,
        })
    }

    pub fn prompt(
        &mut self,
        msg: &str,
        images: &[crate::types::ImageContent],
        attachments: &[crate::types::Attachment],
        requested_run_id: Option<&str>,
        client_request_id: Option<&str>,
    ) -> Result<crate::runtime::RunLease> {
        self.prompt_with_model_context(
            PromptText::user_only(msg),
            images,
            attachments,
            requested_run_id,
            client_request_id,
        )
    }

    fn prompt_with_model_context(
        &mut self,
        prompt: PromptText<'_>,
        images: &[crate::types::ImageContent],
        attachments: &[crate::types::Attachment],
        requested_run_id: Option<&str>,
        client_request_id: Option<&str>,
    ) -> Result<crate::runtime::RunLease> {
        if let Some(error) = self.broadcaster.persistence_error() {
            return Err(crate::runtime::RunQueueError::PersistenceUnavailable(error).into());
        }
        self.prompt_internal(
            prompt,
            images,
            attachments,
            requested_run_id,
            client_request_id,
            None,
            None,
            // A directly-submitted prompt is never a coalescing fold target:
            // folding only happens at the run boundary for queued requests.
            &[],
        )
    }

    /// A run starts only because something submitted a prompt.
    ///
    /// There is deliberately no path that continues a run by itself: an
    /// interrupted run is left in the journal as an open marker, which is what
    /// a client renders as "this conversation was cut off", and the next run
    /// starts from a prompt the user (or a supervising conversation) actually
    /// sent. That is also what keeps `before_tool_call` from having to decide
    /// whether an unknown side effect may be replayed — nothing replays it.
    #[allow(clippy::too_many_arguments)]
    fn prompt_internal(
        &mut self,
        prompt: PromptText<'_>,
        images: &[crate::types::ImageContent],
        attachments: &[crate::types::Attachment],
        requested_run_id: Option<&str>,
        client_request_id: Option<&str>,
        scheduled: Option<&crate::runtime::ScheduledRunRequest>,
        accepted_snapshot: Option<AcceptedRunSnapshot>,
        coalesced_run_ids: &[String],
    ) -> Result<crate::runtime::RunLease> {
        if !self.ephemeral {
            self.session_manager
                .ensure_execution_allowed(&self.session_id)?;
        }
        let automatic_persistent = accepted_snapshot
            .as_ref()
            .is_some_and(|s| s.automatic_persistent);
        let accepted_settings = accepted_snapshot
            .as_ref()
            .map(|snapshot| &snapshot.settings);
        let run_cwd = accepted_settings
            .map(|settings| settings.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let run_model = accepted_settings
            .map(|settings| settings.model.clone())
            .unwrap_or_else(|| self.model.clone());
        let run_thinking_level = accepted_settings
            .map(|settings| settings.thinking_level.clone())
            .unwrap_or_else(|| self.thinking_level.clone());
        let run_auto_compaction = accepted_settings
            .map(|settings| settings.auto_compaction)
            .unwrap_or(self.auto_compaction);
        let fusion_enabled = accepted_settings
            .map(|settings| settings.fusion_enabled)
            .unwrap_or_else(|| future_fusion::fusion_prompt(prompt.message).is_some());
        let fusion_inner = self.created_by == "fusion";
        let run_no_context_files = fusion_inner
            || accepted_settings
                .map(|settings| settings.no_context_files)
                .unwrap_or(self.no_context_files);
        let run_permission_level = accepted_settings
            .map(|settings| settings.permission_level.clone())
            .unwrap_or_else(|| self.permission_level.clone());
        let run_sandbox_policy = if let Some(settings) = accepted_settings {
            settings
                .sandbox_tier
                .as_deref()
                .map(crate::sandbox::SandboxPolicy::from_mode)
        } else {
            self.sandbox_policy.clone()
        }
        .map(|policy| {
            let signed_in = !policy.model_reviewer || crate::system_one::endpoint().is_some();
            crate::approval_review::account_sandbox_policy(policy, signed_in)
        });

        // Whether the active model accepts image/audio/video input (catalog
        // modalities). Computed before the tool snapshot so Computer Use is only
        // offered to a vision-capable model; media gates drive prompt assembly.
        let model_modalities = self
            .model_registry
            .read()
            .request_model_input_modalities(&run_model);
        let model_supports_images = model_modalities.image;
        let effective_tools = self.effective_run_tools(model_supports_images);

        let cwd_path = std::path::Path::new(&run_cwd);
        crate::utils::ensure_workspace_accessible(
            cwd_path,
            crate::utils::is_future_managed_dir(cwd_path),
        )?;
        // Command admission normally loaded history already, but it drops the
        // session write lock before this handler runs. The idle-release worker
        // can clear the cache in that gap, and scheduled starts do not pass
        // through command admission at all. Restore it while this run holds the
        // write lock; otherwise an empty cache would be mistaken for a new
        // session and the initial full save could replace the old transcript.
        self.ensure_history_loaded()?;
        // A cold handle may have loaded neither history nor its checkpoint.
        // Both are no-ops on the normal hot path.
        self.ensure_checkpoint_loaded()?;
        let mut frozen_media;
        let (verbose, mut run_loop) = if let Some(snapshot) = accepted_snapshot {
            frozen_media = snapshot.frozen_media;
            let mut run_loop = snapshot.run_loop;
            run_loop.tools = self.apply_model_tool_gate(effective_tools.clone(), &run_loop.tools);
            self.swap_token_counters_into_loop(&mut run_loop);
            self.wire_auto_compaction(&mut run_loop, run_auto_compaction, &run_model);
            let (system_prompt, _) = self.build_system_prompt(
                &run_cwd,
                run_loop.tools.clone(),
                &run_model,
                &run_thinking_level,
                run_no_context_files,
            );
            run_loop.system_prompt = system_prompt.clone();
            run_loop.config.system_prompt = system_prompt.clone();
            (run_loop.verbose, run_loop)
        } else {
            frozen_media = self.freeze_media(attachments, &run_model, prompt)?;
            let mut shared = self
                .agent_loop
                .try_write()
                .map_err(|_| anyhow::anyhow!("session run configuration is busy"))?;
            // Apply session-level settings at the run boundary. Updates made
            // after this snapshot are intentionally deferred to the next run
            // and cannot partially affect the accepted run.
            let thinking_budget = crate::rpc::session::thinking_budget_for(&self.thinking_level);
            shared.config.thinking_budget = thinking_budget;
            shared
                .provider
                .update_thinking(&self.thinking_level, thinking_budget);
            self.swap_token_counters_into_loop(&mut shared);
            self.wire_auto_compaction(&mut shared, run_auto_compaction, &run_model);
            shared.tools = self.apply_model_tool_gate(effective_tools, &shared.tools);
            let (system_prompt, _) = self.build_system_prompt(
                &run_cwd,
                shared.tools.clone(),
                &run_model,
                &run_thinking_level,
                run_no_context_files,
            );
            shared.system_prompt = system_prompt.clone();
            shared.config.system_prompt = system_prompt.clone();

            // Freeze provider/tools/config in the same short critical section.
            // The shared Loop remains the next-run control plane and can be
            // updated immediately while this independent snapshot streams.
            let mut snapshot = shared.independent_copy();
            snapshot.context_manager = shared.context_manager.clone();
            snapshot.active_checkpoint = shared.active_checkpoint.clone();
            (shared.verbose, snapshot)
        };
        // Every run snapshot updates the session-owned checkpoint cell directly.
        // A queued/accepted snapshot may predate the previous run's checkpoint,
        // so reconnect it here rather than trusting its independent copy.
        run_loop.active_checkpoint = self.active_checkpoint.clone();
        run_loop.session_id = self.session_id.clone();
        let request_usage = Arc::new(parking_lot::Mutex::new(Vec::new()));
        if !self.ephemeral {
            run_loop.request_usage = Some(request_usage.clone());
        }
        let billing_model = run_model.clone();
        run_loop.cumulative_input_tokens = self.tokens_in.clone();
        run_loop.cumulative_output_tokens = self.tokens_out.clone();
        run_loop.cumulative_reasoning_tokens = self.tokens_reasoning.clone();
        run_loop.cumulative_cache_read_tokens = self.tokens_cache_r.clone();
        run_loop.cumulative_cache_write_tokens = self.tokens_cache_w.clone();
        run_loop.cumulative_cost = self.cumulative_cost.clone();
        run_loop.cumulative_cost_split = self.cumulative_cost_split.clone();
        run_loop.last_prompt_tokens = self.last_prompt_tokens.clone();
        run_loop.prompt_anchor = self.prompt_anchor.clone();
        run_loop.session_context_ceiling = self.session_context_ceiling.clone();

        let preserve_user_images = fusion_enabled && !fusion_inner;
        let mut user_images = if preserve_user_images {
            future_fusion::UserImages::from_candidates(images, |image| {
                image
                    .data
                    .as_deref()
                    .and_then(crate::utils::normalize_inline_model_image)
            })
        } else {
            future_fusion::UserImages::default()
        };
        if preserve_user_images {
            frozen_media.add_candidates(&mut user_images);
        }
        let mut user_message =
            Some(frozen_media.message(prompt, images, attachments, model_modalities));
        let pdf_files = std::mem::take(&mut frozen_media.pdfs);
        drop(frozen_media);

        // NOTE: No content-based dedup here. Idempotency for transport-level
        // retries is enforced atomically by SessionRuntime::begin.
        // A text-based dedup at this point only ever fires when NOT streaming —
        // i.e. exactly the cases that must run: retrying after a failed run,
        // or deliberately repeating a message ("continue", "yes", same text
        // with different attachments).
        let user_text = user_message
            .as_ref()
            .map(|message| message.text())
            .unwrap_or_default();
        let user_display_text = user_message
            .as_ref()
            .map(|message| message.display_text())
            .unwrap_or_default();

        // Accept the run before mutating messages or persistence. This is the
        // sole Idle -> Starting transition, so abort -> resend cannot create a
        // second task while the cancelled task is still unwinding.
        let run_lease = if let Some(request) = scheduled {
            self.runtime.begin_scheduled(
                &request.run_id,
                &request.client_request_id,
                request.run_sequence,
            )?
        } else {
            self.runtime.begin(requested_run_id, client_request_id)?
        };
        if let Some(request) = scheduled {
            match self.scheduler.start_next(run_lease.epoch) {
                Ok((started, _)) if started.run_id == request.run_id => {}
                Ok((started, _)) => {
                    let _ = self.runtime.begin_finalizing(&run_lease);
                    let _ = self.runtime.finish(&run_lease);
                    return Err(anyhow::anyhow!(
                        "scheduler FIFO mismatch: expected {}, started {}",
                        request.run_id,
                        started.run_id
                    ));
                }
                Err(error) => {
                    let _ = self.runtime.begin_finalizing(&run_lease);
                    let _ = self.runtime.finish(&run_lease);
                    return Err(error.into());
                }
            }
            self.scheduler.release_active_payload(&request.run_id);
            #[cfg(test)]
            if crate::rpc::session_prompt::take_post_start_failure(&request.run_id).is_some() {
                let _ = self.runtime.begin_finalizing(&run_lease);
                let _ = self.runtime.finish(&run_lease);
                return Err(anyhow::anyhow!("injected post-start failure"));
            }
        }
        let resolve_goal = if crate::persistent::ENABLED {
            if let Some(request) = scheduled.filter(|_| !self.ephemeral) {
                match crate::persistent::activate(
                    self,
                    &run_lease.run_id,
                    prompt.message,
                    automatic_persistent.then_some(request.client_request_id.as_str()),
                ) {
                    Ok(resolve) => resolve,
                    Err(error) => {
                        let _ = self.runtime.begin_finalizing(&run_lease);
                        let _ = self.runtime.finish(&run_lease);
                        let _ = self.scheduler.finish_active(&run_lease.run_id);
                        return Err(error);
                    }
                }
            } else {
                false
            }
        } else {
            false
        };
        let goal_source = resolve_goal.then(|| {
            (
                self.model_registry.clone(),
                self.session_manager.clone(),
                self.session_id.clone(),
                run_lease.run_id.clone(),
            )
        });
        self.broadcaster.start_run_with_sequence(
            run_lease.run_id.clone(),
            run_lease.epoch as i64,
            run_lease.run_sequence,
        );
        // This run starts with a clean persistence-error state. Compaction state
        // is durable and intentionally survives across runs via checkpoints.
        self.persistence.reset_error();
        run_loop
            .stream_incomplete
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // Reset any prior run's truncation context — it is per-run.
        *run_loop.stream_truncation.lock() = None;
        // Stamp run identity on the message itself, not just the journal
        // entry: the terminal history rewrite regenerates entries from the
        // in-memory messages, so identity injected only at the entry layer
        // would be lost there. Assistant and tool entries inherit the run id
        // at save time (see save_closure/user_msg_cb).
        let auto_round = automatic_persistent
            .then(|| crate::persistent::auto_round_number(prompt.message))
            .flatten();
        if let Some(user_message) = user_message.as_mut() {
            let metadata = user_message
                .metadata
                .get_or_insert_with(serde_json::Map::new);
            metadata.insert(
                "run_id".to_string(),
                serde_json::Value::String(run_lease.run_id.clone()),
            );
            // An automatic continuation is a real prompt for the model but not
            // something the reader wrote; display projections draw it as an
            // "Auto-continued · round N" divider instead of a user bubble.
            if let Some(round) = auto_round {
                metadata.insert(
                    crate::persistent::AUTO_ROUND_META_KEY.to_string(),
                    serde_json::Value::from(round),
                );
            }
            // Audit trail for a coalesced turn: the queued requests whose
            // content this run absorbed, in queue order. Their own runs were
            // never started (each answered terminal/`merged`), so this is what
            // records — for the history and the journal — why one answer
            // covers several submissions.
            if !coalesced_run_ids.is_empty() {
                metadata.insert(
                    "coalesced_run_ids".to_string(),
                    serde_json::Value::Array(
                        coalesced_run_ids
                            .iter()
                            .map(|run_id| serde_json::Value::String(run_id.clone()))
                            .collect(),
                    ),
                );
            }
        }
        let (user_entry_id, user_attachments) = match user_message.take() {
            Some(mut user_message) => {
                let entry_id = user_message.ensure_journal_entry_id();
                let attachments = user_message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get("attachments"))
                    .cloned();
                self.messages.write().push(user_message);
                (Some(entry_id), attachments)
            }
            None => (None, None),
        };

        // Diagnostics describe the request; conversation bodies stay in the journal.
        if verbose && !user_text.is_empty() {
            tracing::debug!(input_bytes = user_text.len(), "user input received");
        }

        // Persist immediately so the GUI can see the user message (and any
        // tool entries from earlier runs) during streaming. Without this, a
        // thread switch mid-stream loses the question until the run settles
        // because get_session_entries reads from disk.
        // Ephemeral sessions (--no-session) skip persistence entirely.
        if !self.ephemeral {
            let persisted = self.persist_user_message(&run_lease);
            if let Err(error) = persisted {
                if user_entry_id.is_some() {
                    self.messages.write().pop();
                }
                let _ = self.runtime.begin_finalizing(&run_lease);
                let full_error = format!("Failed to persist accepted user message: {error:#}");
                self.broadcaster.broadcast(crate::rpc::SseEvent {
                    event_type: "error".to_string(),
                    data: serde_json::json!({"error": &full_error}).to_string(),
                    ..Default::default()
                });
                self.broadcaster.broadcast(crate::rpc::SseEvent {
                    event_type: "agent_end".to_string(),
                    data: serde_json::json!({
                        "type": "agent_end",
                        "error": &full_error,
                    })
                    .to_string(),
                    ..Default::default()
                });
                let _ = self.runtime.finish(&run_lease);
                if scheduled.is_some() {
                    let _ = self.scheduler.finish_active(&run_lease.run_id);
                }
                return Err(error);
            }
        }

        // Broadcast only after the durability boundary succeeds. Use
        // display_text (first text block only): text() also joins the
        // agent-injected attachment manifest, which observers would render as
        // a bogus extra bubble.
        if let Some(user_entry_id) = user_entry_id.as_deref() {
            let mut event = serde_json::json!({
                "text": user_display_text,
                "entry_id": user_entry_id,
                "run_id": run_lease.run_id,
                "created_at_ms": chrono::Utc::now().timestamp_millis(),
                "attachments": user_attachments,
            });
            if let Some(round) = auto_round {
                event["persistent_auto_round"] = round.into();
            }
            self.broadcaster
                .broadcast(crate::rpc::SseEvent::new("user_message", event));
        }

        // Clone shared state for the background task
        let messages_arc = self.messages.clone();
        let input_boundary = RunInputBoundary::capture(&messages_arc.read());
        let broadcaster = self.broadcaster.clone();
        let segmented_storage = broadcaster.uses_segmented_storage();
        let runtime = self.runtime.clone();
        let task_lease = run_lease.clone();
        let session_manager = self.session_manager.clone();
        let session_persistence = self.persistence.clone();
        let session_id = self.session_id.clone();
        let session_cwd = run_cwd;
        // Session metadata remains the latest control-plane state. Execution
        // uses the accepted run snapshot above; allowing an older queued run
        // to overwrite newer session settings at terminal would be a rollback.
        let persisted_session_cwd = self.cwd.clone();
        let session_model = self.model.clone();
        let session_thinking = self.thinking_level.clone();
        let tokens_in = self.tokens_in.clone();
        let tokens_out = self.tokens_out.clone();
        let tokens_reasoning = self.tokens_reasoning.clone();
        let reasoning_start = *tokens_reasoning.lock();
        let tokens_cache_r = self.tokens_cache_r.clone();
        let tokens_cache_w = self.tokens_cache_w.clone();
        let run_input_baseline = tokens_in.load(std::sync::atomic::Ordering::Relaxed);
        let run_cache_read_baseline = tokens_cache_r.load(std::sync::atomic::Ordering::Relaxed);
        let run_cache_write_baseline = tokens_cache_w.load(std::sync::atomic::Ordering::Relaxed);
        let cumulative_cost = self.cumulative_cost.clone();
        let cumulative_cost_split = self.cumulative_cost_split.clone();
        let cost_split_complete = self.cost_split_complete.clone();
        let last_prompt = self.last_prompt_tokens.clone();
        let prompt_anchor = self.prompt_anchor.clone();
        let session_name = self.session_name.clone();
        let created_by = self.created_by.clone();
        let creator_id = self.creator_id.clone();
        let source_meta = if segmented_storage {
            serde_json::Value::Null
        } else {
            self.source_meta.clone()
        };
        let auto_compaction = self.auto_compaction;
        let computer_use_enabled = self.computer_use_enabled;
        let multi_agent_enabled = self.multi_agent_enabled;
        let append_system_prompt = if segmented_storage {
            String::new()
        } else {
            self.append_system_prompt.clone()
        };
        let custom_system_prompt = if segmented_storage {
            String::new()
        } else {
            self.custom_system_prompt.clone()
        };
        run_loop.clear_interrupt();
        let mut approval_gate = self.approval_gate.clone();
        let is_ephemeral = self.ephemeral;

        // Resolve the sandbox boundary once per run: canonicalized writable
        // roots + platform availability. Shared by the approval closure (pre-
        // execution decisions), the shell wrapper, and write/edit boundary
        // checks so all layers agree. No explicit policy (every non-GUI client)
        // → dormant sandbox = legacy behavior. Session rules are cleared at run
        // start and shared into the sandbox so same-run "allow in this
        // workspace" injections take effect immediately (docs/internals/desktop/SANDBOX/COMMON.md).
        self.session_rules.lock().clear();
        let sandbox = Arc::new(match &run_sandbox_policy {
            Some(policy) => crate::sandbox::ResolvedSandbox::resolve_with_session(
                policy,
                &session_cwd,
                self.session_rules.clone(),
            ),
            None => crate::sandbox::ResolvedSandbox::disabled(&session_cwd),
        });

        if fusion_inner {
            let execution = crate::fusion::inner_execution(
                &self.source_meta,
                &session_id,
                &run_lease.run_id,
                &run_model,
                &run_thinking_level,
            )?
            .ok_or_else(|| anyhow::anyhow!("Fusion session is missing its immutable source"))?;
            let live_window = self
                .model_registry
                .read()
                .resolve(&run_model)
                .map(|model| model.context_window)
                .unwrap_or(0);
            anyhow::ensure!(
                live_window > 0
                    && execution.settings.context_window > 0
                    && execution.settings.context_window <= live_window as usize,
                "Fusion context capacity changed or is unknown; request was not sent"
            );
            let snapshot = execution.snapshot;
            anyhow::ensure!(
                std::path::Path::new(&snapshot.root).canonicalize()?
                    == std::path::Path::new(&session_cwd).canonicalize()?,
                "Fusion session workspace differs from snapshot"
            );
            run_loop.tools = if execution.file_tools {
                crate::fusion::inner_tools()
            } else {
                Vec::new()
            };
            let user_images = if execution.include_user_images {
                let limit = if model_supports_images {
                    execution.settings.user_image_limit
                } else {
                    0
                };
                crate::fusion::UserImageContext::for_role(&snapshot, limit)?
            } else {
                crate::fusion::UserImageContext::default()
            };
            run_loop.fusion_context = Some(crate::fusion::ContextScope::Inner(Arc::new(snapshot)));
            // Phase deadline owns multi-turn work, not report size.
            run_loop.config.max_turns = 0;
            // Host owns transport retries. Agent independently controls output continuation.
            run_loop.config.max_retries = 0;
            // Enforce capacity on every request, including accumulated tool turns.
            let provider = if execution.settings.idle_timeout_ms.is_some() {
                run_loop
                    .provider
                    .snapshot_without_request_deadline()?
                    .unwrap_or_else(|| run_loop.provider.clone())
            } else {
                run_loop.provider.clone()
            };
            run_loop.provider = Arc::new(crate::fusion::ContextProvider {
                provider,
                settings: execution.settings,
                user_images,
            });
            run_loop.parallel_tools = false;
        } else if fusion_enabled {
            anyhow::ensure!(
                crate::fusion::settings_enabled()?,
                "Fusion is disabled in settings"
            );
            anyhow::ensure!(crate::fusion::available(), "Fusion host is unavailable or incompatible; start matching Host and Agent versions");
            let identity = self.session_manager.storage()?.storage_identity()?;
            run_loop
                .tools
                .retain(|tool| tool.def.function.name != "fusion");
            run_loop.tools.push(crate::fusion::main_tool());
            run_loop.parallel_tools = false;
            run_loop.fusion_context = Some(crate::fusion::ContextScope::Parent {
                parent: future_fusion::Parent {
                    database_id: format!(
                        "{}:{}",
                        identity.database_id, identity.restore_generation
                    ),
                    session_id: session_id.clone(),
                    run_id: run_lease.run_id.clone(),
                    tool_call_id: String::new(),
                },
                answer_only: run_loop.tools.len() == 1
                    && run_loop.tools[0].def.function.name == "fusion",
                parent_request: Some(
                    future_fusion::fusion_prompt(prompt.message)
                        .unwrap_or(prompt.message)
                        .to_owned(),
                ),
                user_images: Arc::new(user_images),
                workspace: std::path::PathBuf::from(&session_cwd),
                store: future_fusion::Store::existing(&crate::utils::future_home())?,
                sandbox: sandbox.clone(),
                cancelled: run_loop.interrupt_flag(),
            });
            run_loop.system_prompt.push('\n');
            run_loop
                .system_prompt
                .push_str(future_fusion::DISCUSSION_POLICY);
            run_loop.system_prompt.push('\n');
            run_loop.config.system_prompt = run_loop.system_prompt.clone();
        }

        // Persistent Mode is shelved; tools are not injected.
        if crate::persistent::ENABLED && !fusion_inner {
            run_loop.tools.retain(|tool| {
                !matches!(
                    tool.def.function.name.as_str(),
                    "persistent_finish"
                        | "persistent_wait"
                        | "persistent_pause"
                        | "persistent_update"
                )
            });
            run_loop.tools.extend(crate::persistent::tools());
        }

        // Auto is an approval reviewer, never a new OS sandbox tier. A failed
        // sandbox probe always retains the existing human Manual flow.
        let mut review_initializer = None;
        if run_sandbox_policy
            .as_ref()
            .is_some_and(|policy| policy.model_reviewer)
            && sandbox.wraps_shell()
        {
            run_loop.tool_review_annotations =
                Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new()));
            let (review_request, review_source) = (
                prompt.message.to_string(),
                user_entry_id.as_deref().unwrap_or_default(),
            );
            approval_gate = approval_gate.for_run(
                review_request,
                &[],
                review_source,
                run_loop.interrupt_flag(),
                run_loop.tool_review_annotations.clone(),
            );
            review_initializer = Some(approval_gate.clone());
        }

        // Build per-session StreamContext (callbacks) — these are session-
        // specific closures and must NOT be stored on the shared Loop.
        let save_messages = messages_arc.clone();
        let save_persistence = self.persistence.clone();
        let save_broadcaster = broadcaster.clone();
        let persisted_run_id = run_lease.run_id.clone();
        let persisted_epoch = run_lease.epoch;
        let persisted_execution_cwd = session_cwd.clone();
        let review_gate = approval_gate.clone();
        let save_closure: crate::agent::PersistCallback =
            Arc::new(move |msg: &mut crate::types::AgentMessage| {
                if save_broadcaster.uses_segmented_storage()
                    && save_broadcaster.persistence_error().is_some()
                {
                    // Recovery owns the committed prefix. A failed stream must
                    // not publish a whole in-memory body past that watermark.
                    return;
                }
                if msg.role == "tool" && msg.journal_entry_id().is_none() {
                    if let Some(tool) = msg.content.iter().find_map(|block| match block {
                        crate::types::ContentBlock::ToolResult { tool_call_id, .. } => {
                            Some(tool_call_id.as_str())
                        }
                        _ => None,
                    }) {
                        if let Some(entry_id) = save_broadcaster.take_tool_result_entry_id(tool) {
                            msg.metadata
                                .get_or_insert_with(serde_json::Map::new)
                                .insert(
                                    crate::types::AgentMessage::JOURNAL_ENTRY_ID_KEY.into(),
                                    serde_json::json!(entry_id),
                                );
                        }
                    }
                }
                msg.ensure_journal_entry_id();
                review_gate.observe_review_message(msg);
                if is_ephemeral {
                    return;
                }
                // Every entry of this run carries its run identity — not just
                // assistant entries — so a message's home run never has to be
                // re-derived from journal position. Existing ids win for
                // legacy messages that are re-saved during compaction.
                let metadata = msg.metadata.get_or_insert_with(serde_json::Map::new);
                metadata
                    .entry("run_id".to_string())
                    .or_insert_with(|| serde_json::Value::String(persisted_run_id.clone()));
                metadata
                    .entry("execution_cwd".to_string())
                    .or_insert_with(|| serde_json::Value::String(persisted_execution_cwd.clone()));
                if metadata.contains_key(crate::types::AgentMessage::STREAM_BLOCKS_KEY) {
                    metadata.insert(
                        crate::types::AgentMessage::STREAM_EPOCH_KEY.into(),
                        serde_json::json!(persisted_epoch),
                    );
                }
                if save_broadcaster.uses_segmented_storage() {
                    let result = if msg.role == "assistant" {
                        crate::session::content::stream_entry::StreamEntry::from_assistant(
                            msg,
                            &persisted_run_id,
                            persisted_epoch,
                        )
                        .and_then(|entry| save_persistence.append_stream(entry))
                    } else {
                        save_persistence
                            .append(vec![crate::session::agent_message_to_compact_entry(msg)])
                    };
                    if let Err(error) = result {
                        save_broadcaster.fail_persistence(error);
                    }
                    return;
                }
                let persisted = msg.clone();
                save_messages.write().push(persisted.clone());
                let entry = crate::session::agent_message_to_entry(&persisted);
                if let Err(error) = save_persistence.append(vec![entry]) {
                    tracing::error!("Failed to enqueue session entry: {error}");
                }
            });
        let checkpoint_persistence = self.persistence.clone();
        let checkpoint_callback: crate::agent::CheckpointCallback =
            Arc::new(move |checkpoint: &crate::compaction::ContextCheckpoint| {
                checkpoint_persistence
                    .commit_checkpoint(crate::session::checkpoint_to_entry(checkpoint))
            });
        #[cfg(test)]
        let checkpoint_callback_for_test = checkpoint_callback.clone();
        let barrier_broadcaster = broadcaster.clone();
        let barrier_persistence = self.persistence.clone();
        let durability_barrier: crate::agent::DurabilityCallback = Arc::new(move || {
            let broadcaster = barrier_broadcaster.clone();
            let persistence = barrier_persistence.clone();
            Box::pin(async move {
                broadcaster.flush_journal_async().await?;
                let result = tokio::task::spawn_blocking(move || persistence.barrier())
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                if let Err(error) = &result {
                    broadcaster.fail_persistence(error);
                }
                result
            })
        });
        let failure_messages = messages_arc.clone();
        let failure_broadcaster = broadcaster.clone();
        let on_failure_messages: crate::agent::FailureMessagesCallback =
            Arc::new(move |messages| {
                if failure_broadcaster.persistence_error().is_none() {
                    let previous = {
                        let mut current = failure_messages.write();
                        std::mem::replace(&mut *current, messages)
                    };
                    drop(previous);
                }
            });
        let persistent_prompt_manager = self.session_manager.clone();
        let persistent_prompt_session = self.session_id.clone();
        let persistent_prompt_run = run_lease.run_id.clone();
        let persistent_tools_manager = persistent_prompt_manager.clone();
        let persistent_tools_session = persistent_prompt_session.clone();
        let persistent_tools_run = persistent_prompt_run.clone();
        let persistent_credit_manager = persistent_prompt_manager.clone();
        let persistent_credit_session = persistent_prompt_session.clone();
        let persistent_credit_run = persistent_prompt_run.clone();
        let persistent_credits = self.cumulative_cost.clone();
        let dynamic_system_prompt: Option<crate::agent::DynamicSystemPromptCallback> =
            (crate::persistent::ENABLED && !fusion_inner).then(|| {
                Arc::new(move || {
                    crate::persistent::active_context(
                        &persistent_prompt_manager,
                        &persistent_prompt_session,
                        &persistent_prompt_run,
                    )
                    .ok()
                    .flatten()
                    .map(|(_, context)| context)
                    .unwrap_or_default()
                }) as crate::agent::DynamicSystemPromptCallback
            });
        let tool_filter: Option<crate::agent::ToolFilterCallback> =
            (crate::persistent::ENABLED && !fusion_inner).then(|| {
                Arc::new(move || {
                    crate::persistent::hidden_tools(
                        &persistent_tools_manager,
                        &persistent_tools_session,
                        &persistent_tools_run,
                    )
                    .unwrap_or_default()
                }) as crate::agent::ToolFilterCallback
            });
        let before_model_request: Option<crate::agent::ModelPreflightCallback> =
            (crate::persistent::ENABLED && !fusion_inner).then(|| {
                Arc::new(move |reserve_micros: u64| {
                    let cost = (*persistent_credits.lock() * 1_000_000.0).round().max(0.0) as i64;
                    crate::persistent::preflight(
                        &persistent_credit_manager,
                        &persistent_credit_session,
                        &persistent_credit_run,
                        cost,
                        reserve_micros,
                    )
                }) as crate::agent::ModelPreflightCallback
            });

        let stream_ctx = crate::agent::StreamContext {
            segmented_storage: broadcaster.uses_segmented_storage(),
            on_failure_messages:broadcaster.uses_segmented_storage().then_some(on_failure_messages),
            durability_barrier: broadcaster.uses_segmented_storage().then_some(durability_barrier),
            durability_failed: Default::default(),
            // Use the bare model ID from the Loop — the LLM API expects just
            // the model name, not the "provider/model" display format stored
            // on ServerSession.
            model: run_loop.model.clone(),
            // Include run-scoped additions (notably the Fusion discussion
            // policy) made after the initial session prompt was built.
            system_prompt: run_loop.system_prompt.clone(),
            on_tool_result: Some(save_closure.clone()),
            save_callback: Some(save_closure),
            on_checkpoint: (!is_ephemeral).then_some(checkpoint_callback),
            cua_observation: Default::default(),
            view_image: Default::default(),
            cua_program: self.cua_program.clone(),
            dynamic_system_prompt,
            tool_filter,
            before_model_request,
            compaction_journal: (!is_ephemeral).then(|| crate::compaction::CompactionJournal::new(
                self.session_manager.clone(),self.persistence.clone(),self.session_id.clone(),
                serde_json::json!({"model":run_model,"thinking":run_thinking_level,"cwd":session_cwd,
                    "tools":run_loop.tools.iter().map(|t|t.def.clone()).collect::<Vec<_>>(),
                    "protocol":self.model_registry.read().resolve(&run_model).map(|m|serde_json::json!({"api":m.api,"baseUrl":m.base_url,"compat":m.compat}))}),
            )),
        };

        // Set approval/sandbox hooks on this session's Loop config (these
        // are not callbacks — they're tool-execution hooks on AgentConfig).
        let approval_gate_hook = approval_gate.clone();
        let approval_broadcaster = broadcaster.clone();
        let approval_session_id = session_id.clone();
        let approval_cwd = session_cwd.clone();
        let approval_sandbox = sandbox.clone();
        let permission_level = run_permission_level.clone();
        let computer_use_approved_apps = self.computer_use_approved_apps.clone();
        // "完全访问" (Off tier): the user authorized the agent to act on this
        // desktop, so do not raise a per-app consent card for every new
        // application. The ordinary per-app gate (`computer_use_approved_apps`)
        // still applies in every other tier, and permission level `none` still
        // blocks the tool.
        let full_access = computer_use_full_access(run_sandbox_policy.as_ref(), &sandbox);
        self.computer_use_full_access
            .store(full_access, std::sync::atomic::Ordering::Relaxed);
        let full_access_flag = self.computer_use_full_access.clone();
        // Live session gate for old callers, replayed tool calls and a toggle
        // made while this run is already in flight.
        let computer_use_program = self.cua_program.clone();
        run_loop.config.before_tool_call = Some(Arc::new(move |tool_name, tool_id, arguments| {
            if fusion_inner {
                return (!future_fusion::INNER_TOOL_NAMES.contains(&tool_name)).then(|| {
                    crate::types::ToolCallResult {
                        result: format!("Fusion is read-only; tool `{tool_name}` is prohibited"),
                        is_error: true,
                    }
                });
            }
            if crate::computer_use::is_tool_name(tool_name) {
                // Belt-and-suspenders for old callers or replayed tool calls:
                // a direct call must fail before touching the helper or asking
                // consent when the feature is switched off.
                if !crate::computer_use::settings_enabled() {
                    return Some(crate::types::ToolCallResult {
                        result: "Computer Use is unavailable in this build.".to_string(),
                        is_error: true,
                    });
                }
                if !computer_use_program.is_enabled() {
                    return Some(crate::types::ToolCallResult {
                        result: "Computer Use is turned off for this session.".to_string(),
                        is_error: true,
                    });
                }
                let action = arguments
                    .get("action")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                // Observation and waiting on the `computer` tool have no side
                // effect on an app. `computer_run_code` can mutate at any step,
                // so it always goes through the app permission/consent gate.
                if tool_name == crate::computer_use::TOOL_NAME
                    && matches!(action.as_str(), "screenshot" | "zoom" | "wait")
                {
                    return None;
                }
                if permission_level == "none" {
                    return Some(crate::types::ToolCallResult {
                        result: "Tool call `computer` denied: permission level is set to 'none'."
                            .to_string(),
                        is_error: true,
                    });
                }
                let frontmost =
                    match crate::computer_use::call(&serde_json::json!({"command": "frontmost"})) {
                        Ok(value) => value
                            .get("frontmost")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                        Err(error) => {
                            return Some(crate::types::ToolCallResult {
                                result: format!("Computer Use helper is unavailable: {error}"),
                                is_error: true,
                            });
                        }
                    };
                let app_name = frontmost
                    .get("app")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown app")
                    .to_string();
                let bundle_id = frontmost
                    .get("bundleId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if bundle_id.starts_with("com.futureos.") || app_name == "FutureOS Computer Use" {
                    return Some(crate::types::ToolCallResult {
                        result: format!(
                            "Computer Use will not control FutureOS itself ({app_name}). Bring the target application to the front first (for example run `open -a \"<App>\"` with the shell tool if it is available, or ask the user to switch to it), then take a screenshot."
                        ),
                        is_error: true,
                    });
                }
                let consent_key = if bundle_id.is_empty() {
                    format!("name:{app_name}")
                } else {
                    bundle_id.clone()
                };
                // Read live: switching this conversation to fully open while
                // the run is in flight must lift the card immediately, not
                // only from the next run.
                if !full_access_flag.load(std::sync::atomic::Ordering::Relaxed)
                    && !computer_use_approved_apps.lock().contains(&consent_key)
                {
                    if let Some(denied) = approval_gate_hook.request_computer_use(
                        &approval_broadcaster,
                        &approval_session_id,
                        tool_id,
                        &app_name,
                        &bundle_id,
                        arguments,
                    ) {
                        return Some(denied);
                    }
                    computer_use_approved_apps.lock().insert(consent_key);
                }
                // Handled here: the ordinary sandbox gate below does not know
                // about desktop control and must not ask a second time.
                return None;
            }
            match permission_level.as_str() {
                "all" => {
                    // Legacy tool access does not grant extra OS sandbox
                    // permissions. Explicit file requests still need a
                    // command-bound approval receipt on every platform.
                    if tool_name == "shell"
                        && arguments
                            .get("additional_permissions")
                            .or_else(|| arguments.get("additionalPermissions"))
                            .is_some_and(|value| !value.is_null())
                    {
                        return approval_gate_hook.request(
                            &approval_broadcaster,
                            &approval_session_id,
                            &approval_cwd,
                            tool_name,
                            tool_id,
                            arguments,
                            &approval_sandbox,
                        );
                    }
                    approve_tool_path_if_present(&approval_cwd, tool_name, arguments);
                    None
                }
                "none" => Some(crate::types::ToolCallResult {
                    result: format!(
                        "Tool call `{tool_name}` denied: permission level is set to 'none'."
                    ),
                    is_error: true,
                }),
                _ => approval_gate_hook.request(
                    &approval_broadcaster,
                    &approval_session_id,
                    &approval_cwd,
                    tool_name,
                    tool_id,
                    arguments,
                    &approval_sandbox,
                ),
            }
        }));
        let prepare_cwd = session_cwd.clone();
        run_loop.config.prepare_tool_call = Some(Arc::new(move |tool_name, arguments| {
            prepare_session_tool_call(&prepare_cwd, tool_name, arguments)
        }));

        // agent_start is emitted inside run_streaming_with_messages via on_event.

        // Clear any stale interrupt flag copied from the next-run control
        // plane. Each run owns its snapshot after this boundary.
        let shared_interrupt_flag = run_loop.interrupt_flag();
        self.broadcaster
            .set_persistence_interrupt(shared_interrupt_flag.clone());

        // Create interrupt channel so abort() can stop the current stream
        let (interrupt_tx, interrupt_rx) = tokio::sync::mpsc::channel::<()>(1);
        // Capture both cancellation paths in the run-scoped lease. Abort can
        // now signal the task without making the session appear idle.
        let cancellation_installed = self.runtime.install_cancellation(
            &run_lease,
            interrupt_tx,
            shared_interrupt_flag.clone(),
        );
        debug_assert!(cancellation_installed);

        // Explicit pre-execution escalation channel (docs/internals/desktop/SANDBOX/COMMON.md):
        // lets run_shell raise a `sandbox_escalation` approval on model request without
        // the tools layer touching RPC internals. Blocks until the user decides.
        let escalation: crate::sandbox::EscalationRequester = {
            let gate = approval_gate.clone();
            let escalation_broadcaster = broadcaster.clone();
            let escalation_session_id = session_id.clone();
            let escalation_sandbox = sandbox.clone();
            Arc::new(move |request: &crate::sandbox::EscalationRequest| {
                gate.request_escalation(
                    &escalation_broadcaster,
                    &escalation_session_id,
                    request,
                    &escalation_sandbox,
                )
            })
        };

        // Sandboxed-execution notifier → `tool_sandboxed` run event (Run
        // Inspect shows which commands ran inside the OS sandbox).
        let on_sandboxed: crate::tools::SandboxedNotifier = {
            let sandbox_broadcaster = broadcaster.clone();
            Arc::new(move |command: &str| {
                sandbox_broadcaster.broadcast(crate::rpc::SseEvent {
                    event_type: "tool_sandboxed".to_string(),
                    data: serde_json::json!({
                        "type": "tool_sandboxed",
                        "command": command,
                    })
                    .to_string(),
                    ..Default::default()
                });
            })
        };

        // Test-only handle on the closures this run built (see
        // `RunCallbacksForTest`). Nothing is captured in a non-test build.
        #[cfg(test)]
        {
            capture_run_callbacks_for_test(
                &session_id,
                checkpoint_callback_for_test,
                escalation.clone(),
                on_sandboxed.clone(),
            );
        }

        // Build the run future; SessionRuntime owns spawning, monitoring, and
        // the task slot. Terminal persistence is committed through the
        // SessionPersistence FIFO writer below, after every mid-run append;
        // the run cannot return to Idle before that durable boundary succeeds.
        let perm = run_permission_level;
        let scope_sandbox = sandbox.clone();
        let persistent_manager = session_manager.clone();
        let persistent_session_id = session_id.clone();
        let persistent_run_id = run_lease.run_id.clone();
        let persistent_broadcaster = broadcaster.clone();
        let pdfs = (!pdf_files.is_empty()).then(|| {
            Arc::new(crate::llm::agy::protocol::PdfBatch {
                session: session_id.clone(),
                entry: user_entry_id.unwrap_or_default(),
                model: run_model.trim_start_matches("agy-cli/").to_owned(),
                files: pdf_files,
            })
        });
        let run_task = async move {
            // Anchors for per-reply metadata written at the save site: wall-clock
            // start and the session-cumulative output-token count before this
            // prompt ran. The delta/elapsed are attributed to the final assistant
            // entry so the GUI can show "time · N tokens" when reloading history.
            let run_start = std::time::Instant::now();
            let out_start = tokens_out.load(std::sync::atomic::Ordering::Relaxed);
            let result = crate::persistent::with_tool_context(
                persistent_manager,
                persistent_session_id,
                persistent_run_id,
                persistent_broadcaster,
                session_cwd.clone().into(),
                crate::tools::with_tool_scope(
                    crate::tools::ScopeOptions {
                        workspace: session_cwd.clone(),
                        permission_level: perm,
                        interrupt_flag: shared_interrupt_flag,
                        sandbox: scope_sandbox,
                        escalation: Some(escalation),
                        on_sandboxed: Some(on_sandboxed),
                    },
                    async {
                        // The accepted input's identity is frozen above, but its
                        // owned model snapshot is prepared after releasing the
                        // ServerSession command lock and off Tokio's worker threads.
                        let source = messages_arc.clone();
                        let interrupt = run_loop.interrupt_flag();
                        let child_work = crate::service::work::process_child_work();
                        let (initial_messages, proceed) = tokio::task::spawn_blocking(move || {
                            let _child_work = child_work;
                            let messages = input_boundary.snapshot(&source.read(), &interrupt)?;
                            if let Some(gate) = review_initializer {
                                gate.initialize_review_history(
                                    &messages[..messages.len().saturating_sub(1)],
                                );
                            }
                            let mut proceed = true;
                            if let Some((registry, manager, sid, run_id)) = goal_source {
                                use crate::rpc::commands::persistent_objective as goal;
                                let context = goal::build_context(&messages, None, None, None)
                                    .ok_or_else(|| {
                                        anyhow::anyhow!("No text for persistent objective")
                                    })?;
                                let proposal = goal::propose(&run_model, &registry, &context)?;
                                anyhow::ensure!(
                                    !interrupt.load(std::sync::atomic::Ordering::Relaxed),
                                    "run cancelled during objective generation"
                                );
                                proceed = crate::persistent::resolve_chat_goal(
                                    &manager, &sid, &run_id, proposal,
                                )?;
                            }
                            anyhow::Ok((messages, proceed))
                        })
                        .await
                        .map_err(|error| {
                            anyhow::anyhow!("run input preparation failed: {error}")
                        })??;
                        if !proceed {
                            return Ok(initial_messages);
                        }
                        let be = broadcaster.clone();
                        let segmented = be.uses_segmented_storage();
                        let inference = run_loop.run_streaming_with_messages(
                            initial_messages,
                            &stream_ctx,
                            |_| {},
                            move |event| {
                                if let Some(event) = run_event_to_sse_for_storage(event, segmented)
                                {
                                    if segmented {
                                        be.broadcast_deferred(event);
                                    } else {
                                        be.broadcast(event);
                                    }
                                }
                            },
                            Some(interrupt_rx),
                        );
                        crate::llm::agy::protocol::PDFS
                            .scope(pdfs, inference)
                            .await
                            .map(|(_, final_messages)| final_messages)
                    },
                ),
            )
            .await;

            // This check fences shared messages, disk commits, and terminal
            // events. A completion from an obsolete epoch is never allowed to
            // mutate a newer run.
            let stream_incomplete = run_loop
                .stream_incomplete
                .load(std::sync::atomic::Ordering::SeqCst);
            // Truncation context (how far the run progressed before the model
            // stream cut off) — surfaced on `run_terminal` / `agent_end` when
            // the run ended incomplete.
            let stream_truncation = run_loop.stream_truncation.lock().clone();
            let abandoned_tokens =
                (tokens_out.load(std::sync::atomic::Ordering::Relaxed) - out_start).max(0);
            let abandoned_ms = run_start.elapsed().as_millis() as i64;
            let run_reasoning_tokens = tokens_reasoning.lock().since(reasoning_start);
            let end_usage = |output_tokens: i64| {
                let mut usage = serde_json::json!({"output_tokens": output_tokens});
                if let Some(tokens) = run_reasoning_tokens {
                    usage["reasoning_tokens"] = tokens.into();
                }
                usage
            };
            if !is_ephemeral && broadcaster.uses_segmented_storage() {
                if let Err(error) = broadcaster.flush_journal_async().await {
                    abandon_run_for_persistence(
                        &broadcaster,
                        &runtime,
                        &task_lease,
                        &format!("{error:#}"),
                        end_usage(abandoned_tokens),
                        abandoned_ms,
                    );
                    return;
                }
            }
            if let Some(error) = broadcaster.persistence_error() {
                abandon_run_for_persistence(
                    &broadcaster,
                    &runtime,
                    &task_lease,
                    &error,
                    end_usage(abandoned_tokens),
                    abandoned_ms,
                );
                return;
            }
            if !runtime.begin_finalizing(&task_lease) {
                return;
            }
            // Finalizing freezes cancellation; read the cause after that fence
            // so a user stop racing the shutdown cannot become an auto-resume.
            let cancellation = runtime.cancellation_kind(&task_lease);
            let was_cancelled = cancellation.is_some();
            let system_interrupted =
                cancellation == Some(crate::runtime::CancellationCause::SystemShutdown);

            let run_error = match result {
                Ok(mut final_messages) => {
                    reconcile_run_identity(&mut final_messages, &task_lease.run_id);
                    // Update shared messages so next prompt includes the full context
                    let previous = {
                        let mut current = messages_arc.write();
                        std::mem::replace(&mut *current, final_messages)
                    };
                    drop(previous);
                    None
                }
                Err(error) => Some(format!("{error:#}")),
            };
            let run_output_tokens =
                (tokens_out.load(std::sync::atomic::Ordering::Relaxed) - out_start).max(0);
            let run_duration_ms = run_start.elapsed().as_millis() as i64;

            // Every terminal path reaches the same durability boundary before
            // the runtime may return to Idle.
            //
            // Append-only is the fast path: the run's user/assistant/tool
            // entries were already appended during the run, so we only add a
            // run_terminal marker plus a refreshed session_info snapshot, then
            // commit at a durable boundary — O(this run), not O(full history).
            //
            // A full rewrite is reserved for a mid-run append failure. Modern
            // compaction only changes the model-facing projection and appends a
            // checkpoint, so the complete in-memory history remains aligned with
            // the JSONL journal. commit_run reports an append failure by refusing
            // to commit, and we then heal via a full rewrite.
            let terminal_state = if system_interrupted {
                crate::session::RUN_STATE_INTERRUPTED_BY_RESTART
            } else if was_cancelled {
                crate::session::RUN_STATE_CANCELLED
            } else if run_error.is_some() {
                crate::session::RUN_STATE_ERROR
            } else if stream_incomplete {
                crate::session::RUN_STATE_INCOMPLETE
            } else {
                crate::session::RUN_STATE_COMPLETED
            };
            // Whether this run's reply closes by offering the reader a choice.
            //
            // Every list that shows a conversation badges the ones waiting on an
            // answer — the desktop rail, a phone's session list, a peer's
            // catalogue — and none of them holds the other conversations' text,
            // so the fact travels with the run (`agent_end` → the desktop's run
            // row) instead of being re-derived per client. Only a clean finish
            // can carry one: a cancelled or failed reply is not something to
            // answer, and the fence rules themselves live in
            // `crate::prompt::choice_card`.
            let reply_offers_choice = terminal_state == crate::session::RUN_STATE_COMPLETED
                && messages_arc
                    .read()
                    .iter()
                    .rev()
                    .find(|message| message.role == "assistant")
                    .is_some_and(|message| crate::prompt::reply_offers_choice(&message.text()));
            // The guard rail around the card's tolerance: a reply that spells
            // `futureos-choice` yet yields no card reaches the reader as raw
            // source — the 2026-11-24 tag-form replies did, silently. Tolerating
            // one spelling must not hide the next, so it is said out loud once
            // per run, with a phrase that greps.
            if let Some(text) = messages_arc
                .read()
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
                .map(|message| message.text())
            {
                crate::prompt::report_unrecognized_choice(&task_lease.run_id, &text);
            }
            // Clones for the blocking commit task: run_error and task_lease are
            // still needed after the task completes (terminal event dispatch).
            let commit_run_id = task_lease.run_id.clone();
            let commit_run_error = run_error.clone().or_else(|| {
                stream_truncation
                    .as_ref()
                    .map(|value| value.error_message())
            });
            let commit_truncation = stream_truncation.clone();
            let child_work = crate::service::work::process_child_work();
            // Test-only seam, read before the closure takes the writer (see
            // `SessionPersistence::cancel_next_commit`): a cancelled blocking join
            // cannot be produced by a live test runtime.
            let commit_cancelled_by_runtime = session_persistence.take_cancelled_commit();
            let persistence_task = tokio::task::spawn_blocking(move || {
                // A runtime-cancelled commit never ran (`cancel_next_commit`): write
                // nothing here, or this detached task races the deferred `agent_end`
                // below and leaves the journal with a conflicting terminal boundary.
                if commit_cancelled_by_runtime {
                    return anyhow::Ok(());
                }
                let _child_work = child_work;
                if is_ephemeral {
                    return anyhow::Ok(());
                }
                use std::sync::atomic::Ordering;

                // Preserve parent_session_id from the existing session on disk.
                let parent_session_id = session_manager
                    .parent_session_id(&session_id)
                    .ok()
                    .flatten()
                    .unwrap_or_default();

                // Build the authoritative session_info snapshot that records the
                // session's cumulative metadata at this run boundary. Auto-
                // generate session_name from the first user message when not set
                // explicitly (matches first_message in list_sessions).
                let automatic_name = session_name.is_empty();
                let resolved_name = if automatic_name {
                    messages_arc
                        .read()
                        .iter()
                        .find(|m| m.role == "user")
                        .map(|m| m.display_text())
                        .map(|s| crate::session::first_message_title(&s))
                        .unwrap_or_default()
                } else {
                    session_name
                };
                let total_cost = *cumulative_cost.lock();
                let persistent_write = if crate::persistent::ENABLED {
                    crate::persistent::prepare_terminal(
                        &session_manager,
                        &session_id,
                        &session_cwd,
                        &commit_run_id,
                        terminal_state,
                        (total_cost * 1_000_000.0).round().max(0.0) as i64,
                    )?
                } else {
                    None
                };
                let mut info = serde_json::json!({
                    "tokens_in": tokens_in.load(Ordering::Relaxed),
                    "tokens_out": tokens_out.load(Ordering::Relaxed),
                    "tokens_reasoning": tokens_reasoning.lock().total,
                    "tokens_cache_r": tokens_cache_r.load(Ordering::Relaxed),
                    "tokens_cache_w": tokens_cache_w.load(Ordering::Relaxed),
                    "last_prompt_tokens": last_prompt.load(Ordering::Relaxed),
                    // Provider/local pair for the compaction trigger; persisted so
                    // the next run starts calibrated instead of at the heuristic's
                    // inflated size.
                    "prompt_anchor": serde_json::to_value(*prompt_anchor.lock())
                        .unwrap_or(serde_json::Value::Null),
                    "total_cost": total_cost,
                    "cost_split": serde_json::to_value(*cumulative_cost_split.lock())
                        .unwrap_or(serde_json::Value::Null),
                    // Written only when the split covers the session's whole
                    // history; a load re-prices the journal otherwise.
                    "cost_split_complete": cost_split_complete
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "session_name": resolved_name,
                    // Persisted for the first run of a brand-new session; an
                    // existing session writes mid-run changes via update_info,
                    // and legacy commits merge the latest value by key.
                    "computer_use_enabled": computer_use_enabled,
                "multi_agent_enabled": multi_agent_enabled,
                });
                if segmented_storage && !automatic_name {
                    // A frozen explicit title is not a run-owned counter. A
                    // mid-run rename/clear must retain the control-plane value.
                    info.as_object_mut()
                        .expect("run metadata object")
                        .remove("session_name");
                }
                if !segmented_storage {
                    if let serde_json::Value::Object(controls) = serde_json::json!({
                        "cwd":persisted_session_cwd,"auto_compaction":auto_compaction,
                        "append_system_prompt":append_system_prompt,"system_prompt":custom_system_prompt,
                        "parent_session_id":parent_session_id,"thinking_level":session_thinking,"model":session_model,
                    }) {
                        info.as_object_mut()
                            .expect("run metadata object")
                            .extend(controls);
                    }
                    if !created_by.is_empty() {
                        info["created_by"] = serde_json::Value::String(created_by);
                    }
                    if !creator_id.is_empty() {
                        info["creator_id"] = serde_json::Value::String(creator_id);
                    }
                    if !source_meta.is_null() {
                        info["source_meta"] = source_meta;
                    }
                }
                let info_entry = crate::session::SessionEntry::session_info(
                    info,
                    session_model.clone(),
                    session_thinking.clone(),
                );
                let run_started = crate::session::SessionEntry::run_started_with_sequence(
                    &commit_run_id,
                    task_lease.epoch,
                    task_lease.run_sequence,
                );
                let mut terminal = crate::session::SessionEntry::run_terminal_with_truncation(
                    &commit_run_id,
                    terminal_state,
                    run_output_tokens,
                    run_duration_ms,
                    commit_run_error.as_deref(),
                    commit_truncation.as_ref(),
                );

                if let Some(content) = terminal
                    .content
                    .as_mut()
                    .and_then(serde_json::Value::as_object_mut)
                {
                    content.insert("model".into(), billing_model.into());
                    let records = std::mem::take(&mut *request_usage.lock());
                    if !records.is_empty() {
                        content.insert("request_usage".into(), serde_json::Value::Array(records));
                    }
                    if system_interrupted {
                        content.insert("interruption_cause".into(), "system_shutdown".into());
                    }
                    if reply_offers_choice {
                        content.insert("offers_choice".into(), serde_json::Value::Bool(true));
                    }
                    if let Some(tokens) = run_reasoning_tokens {
                        content.insert("reasoning_tokens".into(), tokens.into());
                    }
                    content.insert(
                        "input_tokens".into(),
                        tokens_in
                            .load(Ordering::Relaxed)
                            .saturating_sub(run_input_baseline)
                            .into(),
                    );
                    content.insert(
                        "cache_read_tokens".into(),
                        tokens_cache_r
                            .load(Ordering::Relaxed)
                            .saturating_sub(run_cache_read_baseline)
                            .into(),
                    );
                    content.insert(
                        "cache_write_tokens".into(),
                        tokens_cache_w
                            .load(Ordering::Relaxed)
                            .saturating_sub(run_cache_write_baseline)
                            .into(),
                    );
                }

                // Append-only fast path: terminal marker + refreshed session_info,
                // committed at a durable (fsync) boundary. commit_run is ordered
                // after every mid-run append, so it refuses if any of them failed;
                // in that case heal with a full rewrite.
                // Keep the terminal marker last. A crash before the fsync may
                // leave a missing/partial tail, but cannot expose a terminal
                // marker followed by an incomplete metadata record.
                match session_persistence.commit_run_with_persistent(
                    vec![info_entry.clone(), terminal.clone()],
                    persistent_write.clone(),
                ) {
                    Ok(()) => anyhow::Ok(()),
                    Err(commit_error) => {
                        if session_manager.storage()?.storage_format(&session_id)?
                            == crate::session::content::FORMAT_VERSION
                        {
                            return Err(commit_error.context("canonical run commit failed; committed prefix retained without full-history rewrite"));
                        }
                        tracing::warn!(
                            run_id = %commit_run_id,
                            "append-only run commit refused ({commit_error}); healing with full rewrite"
                        );
                        let messages = messages_arc.read().clone();
                        let session = Self::build_rewrite_snapshot(
                            &session_manager,
                            &session_id,
                            &session_cwd,
                            &session_model,
                            &resolved_name,
                            &parent_session_id,
                            &messages,
                            info_entry,
                            run_started,
                            terminal,
                        );
                        session_persistence
                            .rewrite_run_snapshot_with_persistent(session, persistent_write)?;
                        anyhow::Ok(())
                    }
                }
            });
            let commit_result = if commit_cancelled_by_runtime {
                Err(TerminalCommitAbort::Cancelled(
                    "terminal commit task was cancelled".to_string(),
                ))
            } else {
                persistence_task
                    .await
                    .map_err(TerminalCommitAbort::from_join)
            };
            let persistence_error = match commit_result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(format!("{error:#}")),
                // A cancelled join means the runtime shut down under the task, so
                // the terminal marker never ran because the process is exiting —
                // not because the store failed. When this run was interrupted by
                // that same shutdown, the honest verdict is the one startup
                // recovery reaches from the journal anyway: the run is
                // interrupted, not degraded, and nothing needs operator
                // intervention. A real failure (a refused commit, a panicked
                // task, or a cancelled join without a shutdown interruption)
                // keeps the fail-closed path below untouched.
                Err(TerminalCommitAbort::Cancelled(reason)) if system_interrupted => {
                    tracing::warn!(
                        run_id = %task_lease.run_id,
                        reason,
                        "run interrupted by Agent shutdown; its terminal record was not written, \
                         so the journal keeps the run unfinished and the next start settles it as \
                         {}",
                        terminal_state
                    );
                    broadcaster.broadcast_deferred(crate::rpc::SseEvent {
                        event_type: "agent_end".to_string(),
                        data: serde_json::json!({
                            "type": "agent_end",
                            "state": terminal_state,
                            "error": "Agent shut down before the run's terminal record was written; \
                                      the next start settles the run as interrupted.",
                            "usage": end_usage(run_output_tokens),
                            "duration_ms": run_duration_ms
                        })
                        .to_string(),
                        ..Default::default()
                    });
                    return;
                }
                Err(
                    TerminalCommitAbort::Cancelled(reason) | TerminalCommitAbort::Panicked(reason),
                ) => Some(format!("persistence task failed: {reason}")),
            };
            if let Some(error) = persistence_error {
                tracing::error!(
                    run_id = %task_lease.run_id,
                    "Session persistence commit failed: {error}"
                );
                // The journal may already be failed, in which case an ordinary
                // broadcast would be dropped before any subscriber sees it —
                // the same silent stop as the admission path above.
                abandon_run_for_persistence(
                    &broadcaster,
                    &runtime,
                    &task_lease,
                    &error,
                    end_usage(run_output_tokens),
                    run_duration_ms,
                );
                return;
            }

            if !is_ephemeral && broadcaster.uses_segmented_storage() {
                if let Err(error) = broadcaster.publish_committed_terminal().await {
                    let _ = runtime.mark_persistence_degraded(&task_lease, &format!("{error:#}"));
                    tracing::error!(%error, "could not publish the durably committed terminal");
                }
                let settled_broadcaster = broadcaster.clone();
                match tokio::task::spawn_blocking(move || {
                    settled_broadcaster.retire_journal_writer()
                })
                .await
                {
                    Ok(Ok(())) => {}
                    error => tracing::warn!(?error, "could not retire the settled event worker"),
                }
                return;
            }

            match run_error {
                None => {
                    // Carry this run's output-token total, wall-clock duration,
                    // and terminal state on the event so clients (notably the IM
                    // channel bridges and remote mobile/web clients) can show the
                    // stats and distinguish a cancellation from a clean completion
                    // the instant the run settles — without depending on having
                    // seen every streamed event (a late-joining client may only
                    // have the tail of the run's event ring).
                    let mut data = serde_json::json!({
                        "type": "agent_end",
                        "state": terminal_state,
                        "usage": end_usage(run_output_tokens),
                        "duration_ms": run_duration_ms
                    });
                    if stream_incomplete {
                        data["reason"] = serde_json::Value::String("incomplete".to_string());
                        if let Some(t) = &stream_truncation {
                            data["error"] = serde_json::Value::String(t.error_message());
                        }
                    }
                    if let Some(t) = &stream_truncation {
                        data["truncation"] = serde_json::json!({
                            "turns_so_far": t.turns_so_far,
                            "output_len": t.output_len,
                            "tool_calls_so_far": t.tool_calls_so_far,
                            "detected_by": t.detected_by,
                        });
                    }
                    broadcaster.broadcast_deferred(crate::rpc::SseEvent {
                        event_type: "agent_end".to_string(),
                        data: data.to_string(),
                        ..Default::default()
                    });
                }
                Some(full_error) => {
                    tracing::error!("Agent loop error: {}", full_error);
                    broadcaster.broadcast_deferred(crate::rpc::SseEvent {
                        event_type: "error".to_string(),
                        data: serde_json::json!({"error": &full_error}).to_string(),
                        ..Default::default()
                    });
                    broadcaster.broadcast_deferred(crate::rpc::SseEvent {
                        event_type: "agent_end".to_string(),
                        data: serde_json::json!({
                            "type": "agent_end",
                            "state": terminal_state,
                            "error": &full_error,
                            "usage": end_usage(run_output_tokens),
                            "duration_ms": run_duration_ms
                        })
                        .to_string(),
                        ..Default::default()
                    });
                }
            }
            // Persist the admitted tail, with no completion-time snapshot,
            // body scan, token deletion or background compaction request.
            if !is_ephemeral && broadcaster.persistence_error().is_none() {
                if let Err(error) = broadcaster.flush_journal_async().await {
                    tracing::warn!(%error,"could not drain the event journal at completion");
                }
            }
        };
        #[cfg(test)]
        {
            let mut slot = RUN_SPAWN_HOOK.lock();
            if matches!(slot.as_ref(), Some((sid, _)) if sid == &run_lease.run_id) {
                if let Some((_, hook)) = slot.take() {
                    hook(self);
                }
            }
        }
        if let Err(error) = self.runtime.spawn(run_lease.clone(), run_task) {
            let _ = self.runtime.begin_finalizing(&run_lease);
            let full_error = format!("Failed to start accepted run task: {error:#}");
            self.broadcaster.broadcast(crate::rpc::SseEvent {
                event_type: "error".to_string(),
                data: serde_json::json!({"error": &full_error}).to_string(),
                ..Default::default()
            });
            self.broadcaster.broadcast(crate::rpc::SseEvent {
                event_type: "agent_end".to_string(),
                data: serde_json::json!({
                    "type": "agent_end",
                    "error": &full_error,
                })
                .to_string(),
                ..Default::default()
            });
            let _ = self.runtime.finish(&run_lease);
            if scheduled.is_some() {
                let _ = self.scheduler.finish_active(&run_lease.run_id);
            }
            return Err(error);
        }

        Ok(run_lease)
    }
    /// Point the agent loop's cumulative token/cost counters at this session's
    /// shared atomics so streaming updates are tracked per-session.
    pub(super) fn swap_token_counters_into_loop(&self, r#loop: &mut crate::agent::Loop) {
        r#loop.cumulative_input_tokens = self.tokens_in.clone();
        r#loop.cumulative_output_tokens = self.tokens_out.clone();
        r#loop.cumulative_reasoning_tokens = self.tokens_reasoning.clone();
        r#loop.cumulative_cache_read_tokens = self.tokens_cache_r.clone();
        r#loop.cumulative_cache_write_tokens = self.tokens_cache_w.clone();
        r#loop.cumulative_cost = self.cumulative_cost.clone();
        r#loop.cumulative_cost_split = self.cumulative_cost_split.clone();
        r#loop.last_prompt_tokens = self.last_prompt_tokens.clone();
        r#loop.prompt_anchor = self.prompt_anchor.clone();
        r#loop.session_context_ceiling = self.session_context_ceiling.clone();
    }

    /// Install the journal-aware context manager and restore the latest durable
    /// checkpoint. Provider-limit recovery uses the same manager even when
    /// automatic threshold compaction is disabled.
    fn wire_auto_compaction(&self, r#loop: &mut crate::agent::Loop, enabled: bool, model: &str) {
        let context_window = self
            .model_registry
            .read()
            .resolve(model)
            .map(|m| m.context_window)
            .unwrap_or(1_000_000);
        let (reserve_tokens, keep_recent_tokens) =
            crate::compaction::context_token_budgets(context_window);
        // The session model is canonical `provider/id` for persistence and
        // registry lookup, while provider requests require the Loop's bare ID.
        let summarizer_model = r#loop.model.clone();
        r#loop.context_manager = Some(crate::compaction::ContextManager {
            enabled,
            reserve_tokens,
            keep_recent_tokens,
            context_window,
            model: summarizer_model,
        });
        // Always validate the selected model's window at the actual execution
        // boundary. This guard is separate from optional automatic mid-run
        // compaction and, because it lives on the per-run snapshot, cannot
        // affect an already streaming response.
        r#loop.preflight_context_check = true;
    }
}

/// The session-owned half of a system prompt.
///
/// `build_prompt` mixes two kinds of input: the session's own identity (who is
/// asking, what the reader appended, whether a card may be drawn) and the run's
/// surroundings (cwd, tools, model, context files). A manual compaction runs
/// *outside* the session's lock, so it cannot read the identity from
/// `ServerSession` when it builds its summary request; it captures this small
/// owned copy first instead. Every field is a `String`/`bool` clone, which is
/// what lets [`super::standalone_compaction::StandaloneCompaction`] hold it
/// permanently without keeping the session alive.
#[derive(Debug, Clone)]
pub(crate) struct PromptIdentity {
    session_id: String,
    append_prompt: String,
    custom_prompt: String,
    is_subsession: bool,
    choice_cards: bool,
}

impl PromptIdentity {
    pub(super) fn of(session: &ServerSession) -> Self {
        Self {
            session_id: session.session_id.clone(),
            append_prompt: if session.multi_agent_enabled && session.parent_session_id.is_empty() {
                format!(
                    "{}\n\n{}",
                    session.append_system_prompt,
                    include_str!("multi_agent.md")
                )
            } else {
                session.append_system_prompt.clone()
            },
            custom_prompt: session.custom_system_prompt.clone(),
            // A session with a parent already sits in a lineage, and the agent
            // refuses a deeper chain (`reject_deep_parent`). Reading the field
            // rather than walking the chain keeps this O(1) on every run and
            // matches the guard: both answer "may this session start one?".
            is_subsession: !session.parent_session_id.is_empty(),
            choice_cards: session.choice_cards,
        }
    }

    /// Build the prompt for these surroundings, exactly as a run would.
    pub(super) fn build(
        &self,
        cwd: &str,
        tools: Vec<crate::types::AgentTool>,
        model: &str,
        thinking_level: &str,
        no_context_files: bool,
    ) -> (String, Vec<String>) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();

        // Discover skills so they appear in the system prompt's <available_skills> block.
        // Global user-level dirs only — identical for every session/cwd, which
        // keeps the skills cache correct regardless of which session refreshes it.
        let skills = crate::skills::discover_skills_cached(&crate::skills::global_skill_dirs());

        let context = crate::prompt::load_project_context(cwd, !no_context_files);
        let context_files = context.file_names();

        // Load workspace memory (FUTURE.md) — a separate layer from project
        // context, read fresh each run (cwd only; workspace-scoped). The index
        // is linted and capped at load so bloat, malformed lines, and dead
        // links surface to the model as a repairable warning.
        let memory_path = std::path::Path::new(cwd).join("FUTURE.md");
        let memory_content = crate::prompt::lint_memory_index(
            &std::fs::read_to_string(&memory_path).unwrap_or_default(),
            std::path::Path::new(cwd),
        );

        let prompt = crate::prompt::build_prompt(&crate::prompt::PromptOptions {
            working_directory: cwd.replace('\\', "/"),
            date: today,
            tools,
            skills,
            agent_content: context.content,
            memory_content,
            session_id: self.session_id.clone(),
            model: model.to_owned(),
            thinking_level: thinking_level.to_owned(),
            // The session's persistent append segment. `build_prompt` places it
            // after the project context and workspace memory so it can override
            // earlier rules, and it is re-read from the session here on every
            // run — which is exactly what the old in-memory-only append (into
            // `agent_loop.system_prompt`, overwritten at each run boundary)
            // failed to survive.
            append_prompt: self.append_prompt.clone(),
            custom_prompt: self.custom_prompt.clone(),
            // A session with a parent already sits in a lineage, and the agent
            // refuses a deeper chain (`reject_deep_parent`). Reading the field
            // rather than walking the chain keeps this O(1) on every run and
            // matches the guard: both answer "may this session start one?".
            is_subsession: self.is_subsession,
            choice_cards: self.choice_cards,
            ..Default::default()
        });
        (prompt, context_files)
    }
}

impl ServerSession {
    /// Read cwd-scoped context fresh for a run or explicit config reload.
    /// Return the actual selected file names alongside the assembled prompt.
    /// Default tool list for this run after applying the Computer Use gate.
    /// With the setting off this is exactly the historical four coding tools,
    /// so prompt construction and wire tool definitions are unchanged.
    pub(super) fn effective_run_tools(
        &self,
        model_supports_images: bool,
    ) -> Vec<crate::types::AgentTool> {
        let cua_enabled = crate::computer_use::settings_enabled()
            && self.computer_use_enabled
            && model_supports_images;
        if self.tools_customized {
            if let Some(names) = &self.custom_tool_names {
                return crate::tools::all_tools_for(cua_enabled, model_supports_images)
                    .into_iter()
                    .filter(|tool| names.contains(&tool.def.function.name))
                    .collect();
            }
            self.agent_loop
                .try_read()
                .map(|loop_| {
                    loop_
                        .tools
                        .iter()
                        .filter(|tool| {
                            let name = &tool.def.function.name;
                            (!crate::computer_use::is_tool_name(name) || cua_enabled)
                                && (!crate::tools::view_image::is_tool_name(name)
                                    || model_supports_images)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_else(|_| crate::tools::all_tools_for(cua_enabled, model_supports_images))
        } else {
            crate::tools::coding_tools_for(cua_enabled, model_supports_images)
        }
    }

    /// Merge the globally computed default tools into a run snapshot while
    /// keeping a custom session tool list authoritative (except stripping
    /// model-gated tools when the model does not qualify).
    fn apply_model_tool_gate(
        &self,
        effective_default: Vec<crate::types::AgentTool>,
        current: &[crate::types::AgentTool],
    ) -> Vec<crate::types::AgentTool> {
        if self.tools_customized {
            if self.custom_tool_names.is_some() {
                return effective_default;
            }
            let enabled = |tool: &crate::types::AgentTool| {
                let name = &tool.def.function.name;
                if crate::computer_use::is_tool_name(name) {
                    return crate::computer_use::settings_enabled()
                        && self.computer_use_enabled
                        && current
                            .iter()
                            .any(|t| crate::computer_use::is_tool_name(&t.def.function.name))
                        && effective_default
                            .iter()
                            .any(|t| crate::computer_use::is_tool_name(&t.def.function.name));
                }
                if crate::tools::view_image::is_tool_name(name) {
                    return effective_default
                        .iter()
                        .any(|t| crate::tools::view_image::is_tool_name(&t.def.function.name));
                }
                true
            };
            current
                .iter()
                .filter(|tool| enabled(tool))
                .cloned()
                .collect()
        } else {
            effective_default
        }
    }

    pub(super) fn build_system_prompt(
        &self,
        cwd: &str,
        tools: Vec<crate::types::AgentTool>,
        model: &str,
        thinking_level: &str,
        no_context_files: bool,
    ) -> (String, Vec<String>) {
        // Prompt and wire schema must agree: with either the global or this
        // session's switch off, no Computer Use section is injected even if a
        // caller passed an unfiltered/stale tool list (e.g. the live-loop
        // fallback in current_system_prompt).
        let mut tools = tools;
        if !(crate::computer_use::settings_enabled() && self.computer_use_enabled) {
            tools.retain(|tool| !crate::computer_use::is_tool_name(&tool.def.function.name));
        }
        PromptIdentity::of(self).build(cwd, tools, model, thinking_level, no_context_files)
    }

    /// The system prompt this session's next run would send, built exactly the
    /// way the run path builds it (same context files, skills and append
    /// segment). Read-only: builds a throwaway string and mutates nothing.
    ///
    /// Falls back to the full tool set when the live loop is momentarily
    /// write-locked, so a concurrent run cannot make this read fail.
    pub(super) fn current_system_prompt(&self) -> String {
        let tools = self
            .agent_loop
            .try_read()
            .map(|loop_| loop_.tools.clone())
            .unwrap_or_else(|_| crate::tools::all_tools());
        let (prompt, _) = self.build_system_prompt(
            &self.cwd,
            tools,
            &self.model,
            &self.thinking_level,
            self.no_context_files,
        );
        prompt
    }

    /// Persist the just-pushed user message so the GUI sees it mid-stream.
    /// Appends transactionally to existing sessions; creates the initial
    /// snapshot for a new session. The session_info (token counts, model, name) stays
    /// at its last-completed-run values — the final save at run end refreshes
    /// it. A failure rejects StartRun so memory and SQLite cannot diverge before
    /// the model begins producing side effects.
    fn persist_user_message(&self, run_lease: &crate::runtime::RunLease) -> Result<()> {
        // Use in-memory parent_session_id — avoids reading the entire session
        // file from disk just to get one field.
        let parent_session_id = self.parent_session_id.clone();
        let msgs = self.messages.read();
        // The run_started marker is persisted together with the user message so
        // the journal durably records that this run began. A run_started with no
        // matching run_terminal identifies a run interrupted by crash/restart.
        let run_started = crate::session::SessionEntry::run_started_with_sequence(
            &run_lease.run_id,
            run_lease.epoch,
            run_lease.run_sequence,
        );

        // Fast path: an existing session atomically closes any run left open by
        // a prior process restart and appends this run's user/start records.
        // Refuse the new run if that durability boundary fails: allowing the new
        // run_started through would hide the older open marker.
        if let Some(last_msg) = msgs.last() {
            let entry = crate::session::agent_message_to_entry(last_msg);
            if self.session_manager.contains(&self.session_id)? {
                self.session_manager.append_run_start(
                    &self.session_id,
                    entry,
                    run_started.clone(),
                )?;
                return Ok(());
            }
        }

        // Slow path: full save for a brand-new session.
        let mut entries: Vec<crate::session::SessionEntry> = msgs
            .iter()
            .map(crate::session::agent_message_to_entry)
            .collect();
        // Prepend session_info so token counts and other metadata survive
        // a crash — without this, a restarted session starts with zeroed
        // token counters and may skip needed compaction.
        {
            use std::sync::atomic::Ordering;
            let session_name = if !self.session_name.is_empty() {
                self.session_name.clone()
            } else {
                entries
                    .iter()
                    .find(|e| e.role == "user")
                    .and_then(|e| e.content.as_ref())
                    .map(|c| {
                        // agent_message_to_entry always serializes content as
                        // an array, so the legacy plain-string arm is
                        // unreachable here — handle the array shape directly.
                        c.as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                                    .next()
                                    .unwrap_or("")
                                    .to_string()
                            })
                            .unwrap_or_default()
                    })
                    .map(|s| crate::session::first_message_title(&s))
                    .unwrap_or_default()
            };
            let mut info = serde_json::json!({
                "cwd": self.cwd,
                "tokens_in": self.tokens_in.load(Ordering::Relaxed),
                "tokens_out": self.tokens_out.load(Ordering::Relaxed),
                "tokens_reasoning": self.tokens_reasoning.lock().total,
                "tokens_cache_r": self.tokens_cache_r.load(Ordering::Relaxed),
                "tokens_cache_w": self.tokens_cache_w.load(Ordering::Relaxed),
                "last_prompt_tokens": self.last_prompt_tokens.load(Ordering::Relaxed),
                "prompt_anchor": serde_json::to_value(*self.prompt_anchor.lock())
                    .unwrap_or(serde_json::Value::Null),
                "total_cost": *self.cumulative_cost.lock(),
                "cost_split": serde_json::to_value(*self.cumulative_cost_split.lock())
                    .unwrap_or(serde_json::Value::Null),
                // Only true when it covers the whole history; see the run-end
                // write above.
                "cost_split_complete": self
                    .cost_split_complete
                    .load(std::sync::atomic::Ordering::Relaxed),
                "session_name": session_name,
                "auto_compaction": self.auto_compaction,
                "computer_use_enabled": self.computer_use_enabled,
            "multi_agent_enabled": self.multi_agent_enabled,
                "append_system_prompt": self.append_system_prompt.clone(),
                "system_prompt": self.custom_system_prompt.clone(),
                "parent_session_id": parent_session_id,
                "thinking_level": self.thinking_level.clone(),
                "model": self.model.clone(),
            });
            if !self.created_by.is_empty() {
                info["created_by"] = serde_json::Value::String(self.created_by.clone());
            }
            if !self.creator_id.is_empty() {
                info["creator_id"] = serde_json::Value::String(self.creator_id.clone());
            }
            if !self.source_meta.is_null() {
                info["source_meta"] = self.source_meta.clone();
            }
            let info_entry = crate::session::SessionEntry::session_info(
                info,
                self.model.clone(),
                self.thinking_level.clone(),
            );
            entries.insert(0, info_entry);
        }
        // Record the run_started marker after the user message so the brand-new
        // session's journal also bounds this run (matches the fast path).
        entries.push(run_started);
        let session = crate::session::Session::snapshot(
            self.session_id.clone(),
            self.cwd.clone(),
            self.model.clone(),
            self.session_name.clone(),
            parent_session_id,
            entries,
        );
        self.session_manager.save(&session)?;
        Ok(())
    }

    /// Rebuild the complete session snapshot from the in-memory message list for
    /// a full rewrite. This is the O(history) repair path for a mid-run append
    /// failure; normal runs and committed checkpoints remain append-only.
    ///
    /// `info_entry` is the authoritative session_info snapshot (prepended).
    /// On-disk timestamps and prior-run token stats are preserved by index so a
    /// rewrite doesn't reset every message to "just now"; this run's output
    /// tokens and duration are attached to the final assistant entry.
    #[allow(clippy::too_many_arguments)]
    fn build_rewrite_snapshot(
        session_manager: &crate::session::Manager,
        session_id: &str,
        session_cwd: &str,
        session_model: &str,
        resolved_name: &str,
        parent_session_id: &str,
        messages: &[crate::types::AgentMessage],
        info_entry: crate::session::SessionEntry,
        run_started: crate::session::SessionEntry,
        terminal: crate::session::SessionEntry,
    ) -> crate::session::Session {
        use crate::session::SessionEntry;
        let mut entries: Vec<SessionEntry> = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .collect();

        // The whole session is rebuilt from the in-memory message list, and
        // agent_message_to_entry re-stamps `now()` with zero token/duration.
        // Without preserving them, every reload shows all messages at the
        // current time ("just now") and drops earlier replies' token counts.
        // Messages only grow by appending, so the on-disk message entries align
        // by index with this prefix. Filter the old side to message entries only
        // (matching what the rebuild produces) so interleaved label/model_change
        // /run-marker entries can't shift the alignment.
        let is_message_entry = |t: &str| {
            matches!(
                t,
                crate::session::ENTRY_TYPE_USER
                    | crate::session::ENTRY_TYPE_ASSISTANT
                    | crate::session::ENTRY_TYPE_TOOL
                    | crate::session::ENTRY_TYPE_SYSTEM
            )
        };
        let old_session = session_manager.load(session_id).ok();
        let old_msg_entries: std::collections::HashMap<String, SessionEntry> = old_session
            .as_ref()
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter(|e| is_message_entry(&e.entry_type))
                    .map(|entry| (entry.id.clone(), entry.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for new_entry in &mut entries {
            if let Some(old_entry) = old_msg_entries.get(&new_entry.id) {
                new_entry.timestamp = old_entry.timestamp;
            }
            // NOTE: run output tokens + duration live in the run_terminal
            // marker's content (see the markers section below), not in an
            // assistant entry's block-array content — so there is nothing to
            // preserve/attach here (the old object-content arms were dead).
        }

        // Healing a failed append must retain every durable checkpoint. Insert
        // them in journal order immediately after their cutoff; chained
        // checkpoints may reference an earlier checkpoint entry. Legacy
        // checkpoints have no cutoff because their prefix was already removed.
        let checkpoints: Vec<SessionEntry> = old_session
            .as_ref()
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter(|entry| entry.entry_type == crate::session::ENTRY_TYPE_COMPACTION)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for checkpoint in checkpoints {
            let cutoff = checkpoint
                .content
                .as_ref()
                .and_then(|content| content.get("cutoff_entry_id"))
                .and_then(serde_json::Value::as_str);
            let insertion = cutoff
                .and_then(|cutoff| entries.iter().position(|entry| entry.id == cutoff))
                .map_or(0, |index| index + 1);
            entries.insert(insertion, checkpoint);
        }

        // A rewrite is a journal compaction/repair, not permission to erase run
        // history. Preserve existing lifecycle markers, ensure the current
        // start marker exists, and make the current terminal marker the final
        // durable record. Markers remain projection-invisible.
        let current_run_id = run_started
            .content
            .as_ref()
            .and_then(|content| content.get("run_id"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let mut markers: Vec<SessionEntry> = old_session
            .as_ref()
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter(|entry| crate::session::is_run_marker(&entry.entry_type))
                    .filter(|entry| {
                        // Compute both legs eagerly: the content chain is pure,
                        // and eager evaluation keeps both the terminal and
                        // non-terminal filter arms line-covered.
                        let is_current_terminal =
                            entry.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL;
                        let other_run = entry
                            .content
                            .as_ref()
                            .and_then(|content| content.get("run_id"))
                            .and_then(serde_json::Value::as_str)
                            != Some(current_run_id);
                        !is_current_terminal || other_run
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let has_current_start = markers.iter().any(|entry| {
            entry.entry_type == crate::session::ENTRY_TYPE_RUN_STARTED
                && entry
                    .content
                    .as_ref()
                    .and_then(|content| content.get("run_id"))
                    .and_then(serde_json::Value::as_str)
                    == Some(current_run_id)
        });
        if !has_current_start {
            markers.push(run_started);
        }

        entries.insert(0, info_entry);
        entries.extend(markers);
        entries.push(terminal);

        crate::session::Session::snapshot(
            session_id.to_string(),
            session_cwd.to_string(),
            session_model.to_string(),
            resolved_name.to_string(),
            parent_session_id.to_string(),
            entries,
        )
    }
}

/// Why a run's terminal commit task did not return a result.
///
/// The distinction matters because only one of them is about storage: the
/// runtime cancels a queued `spawn_blocking` task when it shuts down, and a
/// process that is exiting owes the run an interruption, not a
/// `persistence_degraded` verdict that reads as "restart or intervene".
enum TerminalCommitAbort {
    /// The runtime cancelled the task before it ran. Carries the join error's
    /// own text, which the fail-closed path reports verbatim.
    Cancelled(String),
    /// Any other join failure (a panicked task), with the same text contract.
    Panicked(String),
}

impl TerminalCommitAbort {
    fn from_join(error: tokio::task::JoinError) -> Self {
        let detail = error.to_string();
        if error.is_cancelled() {
            Self::Cancelled(detail)
        } else {
            Self::Panicked(detail)
        }
    }
}

/// Abandon a run whose journal can no longer accept events, telling the client.
///
/// The run stays `persistence_degraded`: a settled outcome has to be recorded
/// durably, and durability is exactly what failed, so it must not be invented
/// here. What this fixes is the failure being **silent**. The append path drops
/// every event once the journal is failed — including the `agent_end` the
/// normal completion path would send — so a run stopped by storage went quiet
/// mid-stream and only a client-side timeout noticed. Measured 2026-10-31
/// 20:04:58Z: `run_ebdcad4959…` hit the admission age limit, its durability
/// barrier failed 16 ms later, and nothing ever reached the client.
///
/// The terminal is published live and explicitly not durable
/// (`broadcast_unpersisted`); the alternative is a subscriber waiting for an
/// ending that can never be written.
fn abandon_run_for_persistence(
    broadcaster: &crate::rpc::SseBroadcaster,
    runtime: &crate::runtime::SessionRuntime,
    lease: &crate::runtime::RunLease,
    error: &str,
    usage: serde_json::Value,
    duration_ms: i64,
) {
    let _ = runtime.mark_persistence_degraded(lease, error);
    broadcaster.broadcast_unpersisted(crate::rpc::SseEvent {
        event_type: "persistence_error".to_string(),
        data: serde_json::json!({"error": error}).to_string(),
        ..Default::default()
    });
    broadcaster.broadcast_unpersisted(crate::rpc::SseEvent {
        event_type: "agent_end".to_string(),
        data: serde_json::json!({
            "type": "agent_end",
            "state": crate::session::RUN_STATE_ERROR,
            "error": format!("Session persistence failed: {error}"),
            "usage": usage,
            "duration_ms": duration_ms
        })
        .to_string(),
        ..Default::default()
    });
}

/// Reconcile run identity across a run's final in-memory history before it
/// replaces the shared session messages (and before any terminal rewrite
/// regenerates journal entries from it). The run loop builds its own
/// un-stamped message copies (assistant/tool results), while the journal
/// entries persisted mid-run were stamped at save time — without this pass
/// the rewrite would diverge from them.
///
/// The sweep covers only this run's messages: it starts at the run's opening
/// user message, which was stamped before the run began, and never touches
/// earlier runs — their entries carry their own run identities (or, for
/// legacy journals, none at all, and they must stay that way). Existing ids
/// win: a message first journaled with a run id keeps it.
fn reconcile_run_identity(messages: &mut [crate::types::AgentMessage], run_id: &str) {
    let start = messages
        .iter()
        .position(|message| {
            message.role == "user"
                && message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get("run_id"))
                    .and_then(|value| value.as_str())
                    == Some(run_id)
        })
        .unwrap_or(messages.len());
    for message in &mut messages[start..] {
        let metadata = message.metadata.get_or_insert_with(serde_json::Map::new);
        metadata
            .entry("run_id".to_string())
            .or_insert_with(|| serde_json::Value::String(run_id.to_string()));
    }
    // The run's final assistant reply is always attributable to it, even when
    // a compaction rewrite cost the opening user message its stamp.
    if let Some(last_assistant) = messages
        .iter_mut()
        .rev()
        .find(|message| message.role == "assistant")
    {
        last_assistant
            .metadata
            .get_or_insert_with(serde_json::Map::new)
            .entry("run_id".to_string())
            .or_insert_with(|| serde_json::Value::String(run_id.to_string()));
    }
}

#[cfg(test)]
mod build_user_message_tests;
#[cfg(test)]
mod tests;
