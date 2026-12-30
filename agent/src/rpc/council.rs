//! Conditional Council prompt admission. `busy_policy` is deliberately a
//! discriminator, not an optional hint: an older Agent's BusyPolicy::parse
//! rejects it before enqueue. Never register these as generic queue policies.
use super::{AppState, RpcCommand, ServerSession};
use crate::models::{CliAdapter, CliAdapterExt};
use anyhow::{ensure, Context, Result};
use future_rpc::payloads::{
    GetStatePayload as State, SessionEntriesPage, SessionEntryPayload as Entry,
};
use serde_json::json;

#[cfg(test)]
mod tests;

// Keep the presence probe and displayed card identities stable. Prompt admission
// uses new discriminators: a v1 Agent could queue a submit even after a host
// observed idle, and has no way to enforce a tool-free request.
pub const ANSWER_V1: &str = "council_answer_v1";
pub const ANSWER_V2: &str = "council_answer_v2";
pub const SUBMIT_V2: &str = "council_submit_v2";
pub const READ_ONLY_V2: &str = "council_read_only_v2";
/// A project-assignment revision carries no send authority and is valid for
/// idle conversations whose permission boundary cannot accept new work.
pub const ASSIGN_V1: &str = "council_assign_v1";

/// A separate CLI process isn't covered by the Agent's in-process tool gate.
pub fn tool_free_model(model: &str) -> bool {
    model
        .split_once('/')
        .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
        && CliAdapter::for_reference(model).is_none()
}

/// Council chat uses the adapter's restricted inference transport, not a
/// read-only worker session. Only a fresh Agent catalogue can authorize a CLI
/// target. Never take a command, endpoint or token from a model response.
pub fn chat_cli_target(
    reference: &str,
    catalog: &future_rpc::payloads_ext::ListModelsPayload,
) -> Option<crate::llm::schema::ResolvedModelTarget> {
    let adapter = CliAdapter::for_reference(reference)?;
    let (provider, id) = reference.split_once('/')?;
    let row = catalog
        .models
        .iter()
        .find(|r| r.provider == provider && r.id == id)?;
    adapter
        .validate("set_models", Some(std::slice::from_ref(&row.id)))
        .ok()?;
    let model = crate::models::Model {
        provider: provider.into(),
        id: id.into(),
        base_url: adapter.endpoint().into(),
        api: match adapter {
            CliAdapter::Codex => "openai-responses",
            _ => "openai-completions",
        }
        .into(),
        input: vec!["text".into()],
        output: vec!["text".into()],
        context_window: row.context_window.try_into().ok()?,
        max_tokens: row.max_tokens.unwrap_or(crate::models::MAX_OUTPUT_TOKENS),
        reasoning: row.reasoning.unwrap_or(false),
        ..Default::default()
    };
    crate::llm::schema::ResolvedModelTarget::from_model(&model, String::new(), None, None).ok()
}

pub fn bounded(state: &State) -> bool {
    state.permission_level == "none"
        || (state.permission_level == "workspace"
            && matches!(
                state.sandbox_tier.as_deref(),
                Some("manual" | "sandbox" | "auto")
            ))
}

pub fn reply_text(entry: &Entry) -> Option<String> {
    if entry.role != "assistant" || entry.kind != "assistant" {
        return None;
    }
    let mut text = String::new();
    for block in &entry.blocks {
        match block.kind.as_str() {
            "text" => text.push_str(block.text.as_deref()?),
            "reasoning" => (),
            _ => return None,
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

fn completed_choice(entry: &Entry, text: &str) -> bool {
    entry.run.as_ref().and_then(|run| run.status.as_deref()) == Some("completed")
        && crate::prompt::reply_offers_choice(text)
}

fn expected(
    kind: &str,
    database: &str,
    generation: &str,
    storage_revision: i64,
    state: &State,
    tail: serde_json::Value,
) -> Option<String> {
    if database.is_empty()
        || generation.is_empty()
        || storage_revision < 0
        || state.agent_instance_id.is_empty()
        || state.event_journal_error.is_some()
        || !state.pending_approvals.is_empty()
        || state.is_streaming
        || state.is_compacting
        || state.active_run.is_some()
        || state.interrupted_run.is_some()
        || state.queued_count != 0
        || !state.queued_runs.is_empty()
    {
        return None;
    }
    let digest = crate::session::compaction_ops::canonical_hash(&json!([
        kind,
        database,
        generation,
        storage_revision,
        state.agent_instance_id,
        state.session_id.as_deref()?,
        state.parent_session_id,
        state.created_by,
        state.source_meta,
        state.cwd,
        state.model,
        state.thinking_level,
        state.query_count,
        state.permission_level,
        state.sandbox_tier,
        state.context_files_enabled,
        state.custom_system_prompt,
        state.append_system_prompt,
        tail
    ]))
    .ok()?;
    Some(format!("q_{digest}"))
}

/// Shared with the host. A revision is an expectation, not a capability:
/// only the authenticated host can decide which card and options to offer.
/// A missing answer cannot be mistaken for a free-form continuation.
pub fn revision(
    database: &str,
    generation: &str,
    storage_revision: i64,
    state: &State,
    answer: Option<(&Entry, &str)>,
) -> Option<String> {
    if !bounded(state) {
        return None;
    }
    let (kind, tail) = if let Some((entry, text)) = answer {
        if entry.id.is_empty()
            || entry.run_id.as_deref()?.is_empty()
            || !completed_choice(entry, text)
        {
            return None;
        }
        (ANSWER_V1, json!([entry.run_id, entry.id, text]))
    } else {
        (SUBMIT_V2, serde_json::Value::Null)
    };
    expected(kind, database, generation, storage_revision, state, tail)
}

/// Shared with the host. Assignment only records project membership and never
/// sends a prompt, so it does not require Council's bounded send authority.
/// The database, generation, revision and idle session configuration still
/// fence stale observations.
pub fn assignment_revision(
    database: &str,
    generation: &str,
    storage_revision: i64,
    state: &State,
) -> Option<String> {
    expected(
        ASSIGN_V1,
        database,
        generation,
        storage_revision,
        state,
        serde_json::Value::Null,
    )
}

/// Read one bounded display row, exactly as the host did. Only an empty
/// history has no row; a partial reply cannot rule out a pending choice.
fn last_entry(sess: &ServerSession) -> Result<Option<Entry>> {
    let read = |offset| {
        sess.session_manager
            .read_history_page(&sess.session_id, None, Some(offset), Some(1), None)
    };
    let total = read(i64::MAX)?["total"].as_i64().context("missing count")?;
    if total == 0 {
        return Ok(None);
    }
    ensure!(total > 0);
    let mut end = total;
    let mut last = None;
    for _ in 0..16 {
        let offset = end - 1;
        let mut page: SessionEntriesPage = serde_json::from_value(read(offset)?)?;
        ensure!(
            page.total == Some(total)
                && page.next_offset == end
                && page.has_more == (end < total)
                && page.fragment.is_none()
                && !page.truncated
                && page.entries.len() == 1
        );
        let entry = page.entries.pop().context("one entry checked")?;
        // A compaction bookmark (or a synthetic tool placeholder) carries no
        // run of its own: read the conversational row above it instead.
        let settled = offset == 0
            || entry.run.is_some()
            || !matches!(entry.kind.as_str(), "compaction" | "tool");
        last = Some(entry);
        if settled {
            break;
        }
        end = offset;
    }
    Ok(last)
}

/// Restrict only the immediate run. Its permission is copied at acceptance;
/// `effective_run_tools` and `apply_model_tool_gate` both use the explicit
/// selection while starting it. Never change the shared loop or invalidate the
/// reader's approval settings. Restore on errors and unwinding, before unlock.
pub(super) fn without_tools<T>(
    sess: &mut ServerSession,
    start: impl FnOnce(&mut ServerSession) -> T,
) -> T {
    struct Restore<'a> {
        session: &'a mut ServerSession,
        permission: String,
        customized: bool,
        names: Option<Vec<String>>,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.session.permission_level = std::mem::take(&mut self.permission);
            self.session.tools_customized = self.customized;
            self.session.custom_tool_names = self.names.take();
        }
    }
    let guard = Restore {
        permission: std::mem::replace(&mut sess.permission_level, "none".into()),
        customized: std::mem::replace(&mut sess.tools_customized, true),
        names: sess.custom_tool_names.replace(Vec::new()),
        session: sess,
    };
    start(guard.session)
}

/// Only ordinary structured path references may accompany a Council submission.
/// The host additionally checks protected paths and decodes images before it
/// reserves a receipt. Recheck readability here after model/session discovery.
pub fn valid_submit_attachments(attachments: &[crate::types::Attachment]) -> bool {
    attachments.iter().filter(|a| a.kind == "image").count() <= 4
        && attachments.iter().all(|a| {
            let path = std::path::Path::new(&a.path);
            matches!(a.kind.as_str(), "image" | "file" | "audio" | "video")
                && a.thumbnail.is_none()
                && !a.name.trim().is_empty()
                && !a.name.contains(['/', '\\'])
                && !a.name.chars().any(char::is_control)
                && path.is_absolute()
                && a.path.trim() == a.path
                && !a.path.chars().any(char::is_control)
                && path.is_file()
                && std::fs::File::open(path).is_ok()
        })
}

/// Called with the same session write guard held through enqueue and start.
/// Runtime completion and scheduler delivery are distinct: even if get_state
/// says idle, the old task or its scheduler slot can still defer a prompt.
pub(super) fn check(state: &AppState, sess: &ServerSession, cmd: &RpcCommand) -> Result<()> {
    let answering = cmd.choice.is_some();
    let read_only = cmd.busy_policy == READ_ONLY_V2;
    let expected_policy = if answering { ANSWER_V2 } else { SUBMIT_V2 };
    ensure!(read_only || (cmd.busy_policy == expected_policy && sess.permission_level != "none"));
    ensure!(
        !cmd.entry_id.is_empty()
            && cmd.model_id.is_empty()
            && cmd.model_context.is_empty()
            && cmd.images.is_empty()
            && (cmd.attachments.is_empty()
                || (!answering && valid_submit_attachments(&cmd.attachments)))
    );
    ensure!(
        sess.session_id == cmd.session_id
            && sess.history_loaded
            && !sess.ephemeral
            && !sess.deleting
    );
    ensure!(!cmd.requested_run_id.is_empty() && cmd.requested_run_id == cmd.client_request_id);
    ensure!(
        sess.runtime.snapshot().is_none()
            && !sess.runtime.has_owned_task()
            && sess.scheduler.active().is_none()
            && sess.scheduler.queued().is_empty()
            && !sess
                .compaction_in_progress
                .load(std::sync::atomic::Ordering::Acquire)
    );
    ensure!(sess
        .session_manager
        .unterminated_run_id(&sess.session_id)?
        .is_none());
    if read_only {
        // These modes inject tools *after* the normal per-session tool gate.
        ensure!(
            tool_free_model(&sess.model)
                && sess.created_by != "fusion"
                && future_fusion::fusion_prompt(&cmd.message).is_none()
                && !crate::persistent::ENABLED
        );
    }
    if sess.created_by == "council" {
        ensure!(sess.source_meta["initialModel"] == sess.model);
    }
    let snapshot = super::session_state(state, sess, None);
    // A submit revision can be current even when the last turn now needs
    // an answer. Check the display row under the enqueue lock on every path.
    let entry = last_entry(sess)?;
    let text = entry.as_ref().and_then(reply_text);
    let reply = entry.as_ref().zip(text.as_deref());
    let answer = if answering {
        Some(reply.context("not a reply")?)
    } else {
        ensure!(!reply.is_some_and(|(row, text)| completed_choice(row, text)));
        None
    };
    let source = sess
        .session_manager
        .session_presence_snapshot(std::slice::from_ref(&sess.session_id), true)?;
    let row = &source["sessions"][0];
    ensure!(row["sessionId"] == sess.session_id && row["status"] == "present");
    let expected = revision(
        source["databaseId"].as_str().context("missing database")?,
        source["restoreGeneration"]
            .as_str()
            .context("missing generation")?,
        row["revision"].as_i64().context("missing revision")?,
        &snapshot,
        answer,
    );
    ensure!(expected.as_deref() == Some(cmd.entry_id.as_str()));
    if read_only || sess.created_by == "council" {
        // An unavailable model may otherwise silently resolve to a sibling.
        // Check both the session identity and the loop actually snapshotted.
        let (model, _) = sess
            .model_registry
            .read()
            .resolve_for_request(&sess.model)
            .context("model unavailable")?;
        ensure!(format!("{}/{}", model.provider, model.id) == sess.model && !model.hide);
        let agent = sess.agent_loop.try_read()?;
        ensure!(agent.model_ref == sess.model && agent.model == model.id);
    }
    Ok(())
}
