//! Local Agent boundary for Council. Neither the desktop mirror nor a client's
//! copy of a card is authority for an answer. The ledger owns admission and
//! retries; this module never resubmits to find out what happened.
pub(super) mod badge;
mod catalog;
mod choice;
mod control;
pub(super) mod history;
pub(super) mod orbit;
mod scheduled;
#[cfg(test)]
use catalog::discover;
pub(crate) use catalog::sessions_page;
pub(super) use control::{stop_work, work_probe};
#[cfg(test)]
mod tests;

use super::attachments::Batch;
use crate::agent_client::{connect_agent, AgentClient};
use crate::{agent_bridge, agent_commands as cmd, store};
use future_agent::rpc::council::{
    assignment_revision, bounded, reply_text, revision, tool_free_model, ANSWER_V2, READ_ONLY_V2,
    SUBMIT_V2,
};
use future_rpc::decode;
use future_rpc::payloads::{
    GetStatePayload as State, SessionEntryPayload as Entry, SessionSummaryPayload as Summary,
};
use future_rpc::proto::{RpcCommand, RpcResponse};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

const INVALID: &str = "COUNCIL_INVALID";
const STALE: &str = "COUNCIL_STALE";
const UNAVAILABLE: &str = "COUNCIL_AGENT_UNAVAILABLE";
const UNKNOWN: &str = "COUNCIL_UNKNOWN";
const NOT_FOUND: &str = "COUNCIL_NOT_FOUND";
const MODEL: &str = "COUNCIL_MODEL_UNAVAILABLE";

type Result<T> = std::result::Result<T, String>;

async fn client() -> Result<AgentClient> {
    connect_agent().await.map_err(|_| UNAVAILABLE.into())
}

async fn execute(agent: &mut AgentClient, command: RpcCommand) -> Result<RpcResponse> {
    let mutation = matches!(command.r#type.as_str(), "prompt" | "new_session");
    let reply = agent
        .execute_command(command)
        .await
        .map_err(|_| if mutation { UNKNOWN } else { UNAVAILABLE })?
        .into_inner();
    if reply.success {
        Ok(reply)
    } else if cmd::is_session_not_found(&reply) {
        Err(NOT_FOUND.into())
    } else if mutation {
        // A transport interruption or an ambiguous scheduler failure isn't a
        // negative acknowledgement. Only explicit pre-admission failures are.
        Err(match reply.error_code.as_str() {
            "council_stale" => STALE,
            "invalid_busy_policy" => UNAVAILABLE,
            "duplicate_request_conflict" => "COUNCIL_CONFLICT",
            "queue_full" | "queue_memory_limit" | "session_busy" | "deleting"
            | "request_too_large" | "invalid_run_id" => "COUNCIL_REJECTED",
            _ => UNKNOWN,
        }
        .into())
    } else {
        Err(UNAVAILABLE.into())
    }
}

pub(super) fn key_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn identity(domain: &str, fields: &[&str]) -> String {
    let mut digest = Sha256::new();
    for field in fields {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    format!("{domain}_{:x}", digest.finalize())
}

async fn catalog(agent: &mut AgentClient) -> Result<Vec<Summary>> {
    let reply = execute(agent, cmd::list_sessions_command()).await?;
    let mut rows = decode::decode_list_sessions(&reply).ok_or(UNAVAILABLE)?;
    let tasks = Box::pin(scheduled::sessions()).await?;
    rows.retain(|s| {
        let first = s.first_message.as_deref().unwrap_or_default();
        key_ok(&s.id)
            && !tasks.contains(&s.id)
            && !first.contains("future_goal_turn_envelope")
            && !scheduled::envelope(first)
            && !scheduled::maintenance_preview(s.session_name.as_deref(), first)
    });
    Ok(rows)
}

/// A run-specific observation. A terminal outcome alone never authorizes a
/// follow-up; compare the saved environment and require a fresh submit stamp.
#[derive(Debug)]
pub(in crate::council) struct WorkProbe {
    pub active: bool,
    pub ended: bool,
    pub stamp: Option<String>,
    pub environment: String,
}

struct Source {
    database: String,
    generation: String,
    revision: Option<i64>,
}

// A session may belong to a non-GUI client and have no mirror. When a mirror
// exists, respect its lifecycle and database binding without creating a row.
fn visible(id: &str, source: &Source) -> std::result::Result<bool, crate::Error> {
    visible_in_archive(id, source, false)
}

// Project filing and snapshot listings also count archived conversations:
// shelving a chat hides it from the live rail, not from its project history.
fn fileable(id: &str, source: &Source) -> std::result::Result<bool, crate::Error> {
    visible_in_archive(id, source, true)
}

fn visible_in_archive(
    id: &str,
    source: &Source,
    include_archived: bool,
) -> std::result::Result<bool, crate::Error> {
    if store::is_agent_session_tombstoned(id)? {
        return Ok(false);
    }
    let Some(thread) = store::find_thread_by_agent_session(id)? else {
        return Ok(true);
    };
    let live = thread.status == "active" && thread.archived_at.is_none();
    let shelved = include_archived && thread.status == "archived";
    if (!live && !shelved) || thread.readonly || thread.deleted_at.is_some() {
        return Ok(false);
    }
    if let Some((database, _)) = store::thread_source(&thread.id)? {
        if database != source.database {
            return Ok(false);
        }
    }
    Ok(store::get_workspace(&thread.workspace_id)?
        .is_some_and(|w| w.deleted_at.is_none() && (include_archived || w.archived_at.is_none())))
}

async fn state(agent: &mut AgentClient, id: &str, run: &str) -> Result<State> {
    let response = execute(agent, cmd::get_run_state_command(id.into(), run.into())).await?;
    let state = decode::decode_get_state(&response).ok_or(UNAVAILABLE)?;
    if state.session_id.as_deref() != Some(id) {
        return Err(STALE.into());
    }
    Ok(state)
}

fn normal(state: &State) -> bool {
    matches!(
        state.created_by.as_str(),
        "desktop" | "cli" | "tui" | "council" | "mobile" | ""
    ) && !state
        .append_system_prompt
        .contains("You are an executor working under a deterministic control plane.")
        && ![
            "botId",
            "bot_id",
            "goalId",
            "goal_id",
            "taskId",
            "task_id",
            "taskRunId",
            "task_run_id",
            "scheduledTaskId",
            "scheduled_task_id",
            "scheduledTaskRunId",
            "scheduled_task_run_id",
            "channelId",
        ]
        .iter()
        .any(|key| !state.source_meta[*key].is_null())
}

fn idle(state: &State) -> bool {
    !state.is_streaming
        && !state.is_compacting
        && state.active_run.is_none()
        && state.queued_count == 0
        && state.queued_runs.is_empty()
        && state.pending_approvals.is_empty()
}

// A backward page can include 150 process rows and tool outputs. A forward
// page past the end returns just the display count. Fetch exactly its last
// row, checking the watermark again so a new turn cannot leave an old card.
async fn last_entry(agent: &mut AgentClient, id: &str) -> Result<Option<Entry>> {
    let command = |offset| cmd::get_session_entries_page_command(id.into(), offset, 1);
    let probe = execute(agent, command(i64::MAX)).await?;
    let total = decode::decode_session_entries_page(&probe)
        .and_then(|p| p.total)
        .ok_or(UNAVAILABLE)?;
    if total <= 0 {
        return Ok(None);
    }
    let mut end = total;
    let mut last = None;
    for _ in 0..16 {
        let offset = end - 1;
        let reply = execute(agent, command(offset)).await?;
        let mut page = decode::decode_session_entries_page(&reply).ok_or(UNAVAILABLE)?;
        if page.total != Some(total)
            || page.next_offset != end
            || page.has_more != (end < total)
            || page.fragment.is_some()
            || page.truncated
            || page.entries.len() != 1
        {
            return Err(STALE.into());
        }
        let entry = page.entries.pop().expect("one entry checked");
        // A compaction bookmark (or a synthetic tool placeholder) carries no
        // run of its own: the conversational row above it settles the state.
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

fn question(source: &Source, state: &State, entry: &Entry, text: &str) -> Option<choice::Question> {
    if !key_ok(&entry.id) || !key_ok(entry.run_id.as_deref()?) {
        return None;
    }
    let id = revision(
        &source.database,
        &source.generation,
        source.revision?,
        state,
        Some((entry, text)),
    )?;
    choice::parse(text, id)
}

async fn project(agent: AgentClient, source: &Source, row: Summary) -> Result<Option<Value>> {
    Box::pin(project_with_template(agent, source, row, &mut None)).await
}

async fn project_with_template(
    mut agent: AgentClient,
    source: &Source,
    row: Summary,
    format: &mut Option<&'static str>,
) -> Result<Option<Value>> {
    if !fileable(&row.id, source).map_err(|_| UNAVAILABLE)? {
        return Ok(None);
    }
    let current = match state(&mut agent, &row.id, "").await {
        Ok(s) if normal(&s) => s,
        Ok(_) => return Ok(None),
        Err(e) if e == NOT_FOUND => return Ok(None),
        Err(e) => return Err(e),
    };
    let title = current
        .session_name
        .as_ref()
        .or(row.session_name.as_ref())
        .or(row.first_message.as_ref())
        .unwrap_or(&row.id);
    let mut value = json!({"id":row.id,"title":title.chars().take(120).collect::<String>(),"cwd":current.cwd,
        "updatedAtMs":row.updated_at_ms,"model":current.model,"status":"unknown"});
    // Internal to this catalogue pass. The parent can be outside the visible
    // scope; orbit::collect removes this field before building a client view.
    if let Some(parent) = current
        .parent_session_id
        .as_ref()
        .or(row.parent_session_id.as_ref())
    {
        value["_orbitParent"] = json!(parent);
    }
    if let Some(stamp) = source
        .revision
        .and_then(|rev| revision(&source.database, &source.generation, rev, &current, None))
    {
        value["submitStamp"] = stamp.into();
    }
    if let Some(stamp) = source
        .revision
        .and_then(|rev| assignment_revision(&source.database, &source.generation, rev, &current))
    {
        value["assignStamp"] = stamp.into();
    }
    if let Some(run) = &current.active_run {
        value["runId"] = json!(run.run_id);
    }
    if !current.pending_approvals.is_empty() {
        value["status"] = json!("approval");
    } else if current.is_streaming || current.active_run.is_some() || current.is_compacting {
        value["status"] = json!("running");
    } else if !idle(&current) {
        value["status"] = json!("waiting");
    } else if let Some(run) = &current.interrupted_run {
        value["runId"] = json!(run.run_id);
        value["status"] = json!("failed");
    } else if current.event_journal_error.is_none() {
        let entry = match last_entry(&mut agent, &row.id).await {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                value["status"] = json!("idle");
                return Ok(Some(value));
            }
            Err(_) => {
                value.as_object_mut().unwrap().remove("assignStamp");
                return Ok(Some(value));
            }
        };
        if let Some(run) = &entry.run_id {
            value["runId"] = json!(run);
        }
        value["status"] = json!(match entry.run.as_ref().and_then(|r| r.status.as_deref()) {
            Some("completed") => "completed",
            Some("failed" | "interrupted" | "cancelled") => "failed",
            // A queued prompt withdrawn before it ran leaves nothing in flight:
            // the session is idle, not in an unknown state.
            Some("withdrawn") => "idle",
            _ if matches!(entry.kind.as_str(), "session_info" | "compaction") => "idle",
            _ => "unknown",
        });
        if let Some(text) = reply_text(&entry) {
            // A choice too large for Council to render still blocks a plain
            // continuation or project import, just as it does at admission.
            let waiting = super::requires_answer(&text);
            if waiting {
                value.as_object_mut().unwrap().remove("submitStamp");
                value.as_object_mut().unwrap().remove("assignStamp");
            }
            if let Some(q) = question(source, &current, &entry, &text) {
                *format = super::reviewer::template(&text);
                value["summary"] = json!(q.title.chars().take(320).collect::<String>());
                value["question"] = json!(q);
                value["status"] = json!("waiting");
            } else if waiting && current.created_by == "council" {
                value["status"] = json!("waiting");
            } else {
                value["summary"] = json!(text.trim().chars().take(320).collect::<String>());
            }
        }
    }
    if !matches!(
        value["status"].as_str(),
        Some("idle" | "completed" | "failed" | "running" | "waiting" | "approval")
    ) {
        value.as_object_mut().unwrap().remove("assignStamp");
    }
    Ok(Some(value))
}

#[cfg(test)]
pub(crate) async fn sessions() -> Result<Vec<Value>> {
    sessions_for(&[]).await
}

pub(crate) async fn sessions_for(tracked: &[String]) -> Result<Vec<Value>> {
    sessions_page(tracked, 0).await
}

async fn source_for(agent: &mut AgentClient, id: &str) -> Result<Source> {
    let presence = agent_bridge::require_present_with_client(agent, id)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if presence.sessions[0].status != "present" {
        return Err(NOT_FOUND.into());
    }
    Ok(Source {
        database: presence.database_id,
        generation: presence.restore_generation,
        revision: None,
    })
}

// A stable, path-safe, session-scoped id means get_state(run_id) can recover
// a committed run even after a restart has discarded all in-memory acks.
fn run_key(source: &Source, session: &str, request: &str) -> String {
    identity("council", &[&source.database, session, request])
}

pub(crate) async fn lookup(session_id: &str, request_id: &str) -> Result<Option<String>> {
    if !key_ok(session_id) || !key_ok(request_id) {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    let source = source_for(&mut agent, session_id).await?;
    let run = run_key(&source, session_id, request_id);
    let s = state(&mut agent, session_id, &run).await?;
    // A legacy queue row is not evidence of immediate start. Never turn an
    // ambiguous acknowledgement into a successful dispatch on that basis.
    let found = s.requested_run.as_ref().is_some_and(|r| r["runId"] == run)
        || s.active_run
            .iter()
            .chain(&s.interrupted_run)
            .any(|r| r.run_id == run)
        || s.recent_terminal_acks
            .iter()
            .any(|r| r.run_id == run && r.client_request_id == run);
    Ok(found.then_some(run))
}

#[cfg(test)]
async fn submit(
    session_id: &str,
    request_id: &str,
    text: &str,
    answer: Option<&Value>,
) -> Result<String> {
    submit_checked(
        session_id,
        request_id,
        text,
        answer,
        None,
        false,
        |_| async { Ok(Batch::default()) },
    )
    .await
}

// Bind a tool-using continuation to the actual workspace, account database,
// model and permission boundary at submission. A settings change, CLI adapter,
// read-only turn or changed workspace cannot produce an equivalent grant.
fn environment(source: &Source, state: &State, read_only: bool) -> Option<String> {
    if read_only
        || !(state.permission_level == "workspace"
            || (state.permission_level == "all" && bounded(state)))
        || !tool_free_model(&state.model)
        || state.cwd.is_empty()
    {
        return None;
    }
    Some(identity(
        "review-workspace-v1",
        &[
            &source.database,
            &source.generation,
            &state.agent_instance_id,
            &state.cwd,
            &state.model,
            &state.permission_level,
            state.sandbox_tier.as_deref()?,
            &state.created_by,
            &state.source_meta.to_string(),
        ],
    ))
}

/// Run the host's final scope check after all discovery RPCs. The source run
/// comes from the same Agent entry used to reconstruct the accepted choice.
pub(super) async fn submit_checked<F, Fut>(
    session_id: &str,
    request_id: &str,
    text: &str,
    answer: Option<&Value>,
    submit_stamp: Option<&str>,
    read_only: bool,
    check: F,
) -> Result<String>
where
    F: FnOnce(
        (
            Option<String>,
            Option<&'static str>,
            Option<String>,
            Option<future_rpc::payloads::QueuedRunChoice>,
        ),
    ) -> Fut,
    Fut: std::future::Future<Output = Result<Batch>>,
{
    if !key_ok(session_id)
        || !key_ok(request_id)
        || text.len() > 256 * 1024
        || text.contains('\0')
        || (answer.is_none() && text.trim().is_empty())
        || answer.is_some_and(|a| {
            a["op"] != "answer"
                || a["sessionId"] != session_id
                || a["text"] != text
                || a.get("requestId").is_some_and(|v| v != request_id)
        })
    {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    if !catalog(&mut agent)
        .await?
        .iter()
        .any(|r| r.id == session_id)
    {
        return Err(NOT_FOUND.into());
    }
    let source = catalog::presence(&mut agent, &[session_id.to_owned()])
        .await?
        .remove(session_id)
        .ok_or(NOT_FOUND)?;
    let storage_revision = source.revision.ok_or(UNAVAILABLE)?;
    if !visible(session_id, &source).map_err(|_| UNAVAILABLE)? {
        return Err(NOT_FOUND.into());
    }
    let entry = if answer.is_some() {
        last_entry(&mut agent, session_id).await?
    } else {
        None
    };
    // These reads establish what the host means to submit. Only the Agent
    // can compare that expectation and start a run under one session lock.
    let current = state(&mut agent, session_id, "").await?;
    if !normal(&current) {
        return Err(NOT_FOUND.into());
    }
    // A follow-up (including an answer) in a session already restricted to
    // `none` must not advertise tools or take a tool-injecting path either.
    let read_only = read_only || current.permission_level == "none";
    if !bounded(&current) || (read_only && !tool_free_model(&current.model)) {
        return Err("COUNCIL_PERMISSION".into());
    }
    // A competing turn can finish between creation and dispatch. Query count
    // is not proof that the model and workspace chosen at creation still hold.
    if current.created_by == "council"
        && (current.source_meta["initialModel"] != current.model
            || current.source_meta["initialCwd"].as_str().map(Path::new)
                != Some(Path::new(&current.cwd)))
    {
        return Err(STALE.into());
    }
    if current.created_by == "council" && !read_only {
        let mode = current.sandbox_tier.as_deref();
        if (current.source_meta["autoSandbox"] == true && mode != Some("auto"))
            || (current.source_meta["fullAccess"] == true && mode != Some("off"))
        {
            return Err("COUNCIL_PERMISSION".into());
        }
    }
    if current.event_journal_error.is_some() {
        return Err(UNAVAILABLE.into());
    }
    let parent = entry.as_ref().and_then(|e| e.run_id.clone());
    let mut template = None;
    let (message, choice, policy, expectation) = if let Some(input) = answer {
        let entry = entry.ok_or(STALE)?;
        let reply = reply_text(&entry).ok_or(STALE)?;
        let q = question(&source, &current, &entry, &reply).ok_or(STALE)?;
        template = super::reviewer::template(&reply);
        let expected = q.id.clone();
        let (message, choice) = q.answer(input, text)?;
        (message, Some(choice), ANSWER_V2, expected)
    } else {
        if !idle(&current) || current.interrupted_run.is_some() {
            return Err("COUNCIL_BUSY".into());
        }
        let expected = revision(
            &source.database,
            &source.generation,
            storage_revision,
            &current,
            None,
        )
        .ok_or(STALE)?;
        if let Some(stamp) = submit_stamp {
            if expected != stamp
                || last_entry(&mut agent, session_id)
                    .await?
                    .as_ref()
                    .and_then(reply_text)
                    .is_some_and(|text| super::requires_answer(&text))
            {
                return Err(STALE.into());
            }
        }
        (text.into(), None, SUBMIT_V2, expected)
    };
    // The rendering preference is intentionally process-local on the Agent.
    // Send the current value for continuations as well as the initial turn.
    if current.created_by == "council" {
        let cards = store::get_app_settings()
            .map_err(|_| UNAVAILABLE)?
            .choice_cards;
        execute(
            &mut agent,
            cmd::set_choice_cards_command(cards, session_id.into()),
        )
        .await?;
    }
    let run = run_key(&source, session_id, request_id);
    let files = check((
        parent,
        template,
        environment(&source, &current, read_only),
        choice.clone(),
    ))
    .await?;
    if answer.is_some() && !files.inputs.is_empty() {
        return Err(INVALID.into());
    }
    let mut prompt = cmd::prompt_command_with_choice(
        message,
        String::new(),
        session_id.into(),
        files.inputs,
        Some(run.clone()),
        if read_only { READ_ONLY_V2 } else { policy },
        choice,
    );
    prompt.client_request_id = run.clone();
    prompt.entry_id = expectation;
    // From this point even cancellation or a lost ack can mean a live run.
    // Retain its inputs unless the Agent explicitly declined admission.
    let durable = files.staged.map(tempfile::TempDir::keep);
    let receipt = execute(&mut agent, prompt).await.inspect_err(|reason| {
        if reason != UNKNOWN {
            if let Some(dir) = durable {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    })?;
    decode::decode_prompt_ack(&receipt)
        .filter(|ack| {
            ack.run_id == run
                && ack.accepted_state == future_rpc::payloads_ext::RunAcceptedState::Running
        })
        .map(|ack| ack.run_id)
        .ok_or_else(|| UNKNOWN.into())
}

async fn model_catalog(
    agent: &mut AgentClient,
) -> Result<future_rpc::payloads_ext::ListModelsPayload> {
    let models = execute(agent, cmd::get_available_models_command()).await?;
    decode::decode_list_models(&models).ok_or_else(|| MODEL.into())
}

async fn catalog_model(agent: &mut AgentClient, model: Option<&str>) -> Result<String> {
    let catalog = model_catalog(agent).await?;
    let selected = model.unwrap_or(&catalog.default_model);
    if !key_ok(selected)
        || !catalog.models.iter().any(|m| {
            !m.provider.is_empty()
                && !m.id.is_empty()
                && format!("{}/{}", m.provider, m.id) == selected
        })
    {
        return Err(MODEL.into());
    }
    Ok(selected.to_owned())
}

pub(super) async fn chat_cli_target(
    model: &str,
) -> Result<future_agent::llm::schema::ResolvedModelTarget> {
    let catalog = model_catalog(&mut client().await?).await?;
    future_agent::rpc::council::chat_cli_target(model, &catalog).ok_or_else(|| MODEL.into())
}

pub(super) async fn review_model(model: &str) -> Result<()> {
    catalog_model(&mut client().await?, Some(model))
        .await
        .map(|_| ())
}

pub(crate) async fn default_model() -> Result<String> {
    catalog_model(&mut client().await?, None).await
}

async fn initialize_sandbox(agent: &mut AgentClient, id: &str, tools: bool) -> Result<()> {
    let policy = future_rpc::proto::SandboxPolicy {
        tier: if tools { "off" } else { "sandbox" }.into(),
        reviewer: "user".into(),
    };
    let response = execute(agent, cmd::set_sandbox_policy_command(policy, id.into()))
        .await
        .map_err(|_| "COUNCIL_PERMISSION")?;
    let effective = decode::response_data(&response);
    if tools
        && (effective["tier"] != "off"
            || effective["reviewer"] != "user"
            || effective["effectiveMode"] != "off")
    {
        return Err("COUNCIL_PERMISSION".into());
    }
    Ok(())
}

pub(crate) async fn create(
    cwd: &str,
    name: &str,
    model: Option<&str>,
    read_only: bool,
) -> Result<String> {
    if !Path::new(cwd).is_absolute()
        || cwd.len() > 8192
        || cwd.contains('\0')
        || cwd != cwd.trim()
        || name.len() > 1024
        || name.contains('\0')
        || model.is_some_and(|m| !key_ok(m))
    {
        return Err(INVALID.into());
    }
    // The caller must resolve and authorize even the default before creation.
    // Recheck availability, but never select a potentially different default.
    let model = model.ok_or(MODEL)?;
    let mut agent = client().await?;
    let selected = catalog_model(&mut agent, Some(model)).await?;
    if read_only && !tool_free_model(&selected) {
        return Err("COUNCIL_PERMISSION".into());
    }
    // Empty session_id *only*: passing a caller-selected id to new_session
    // would ask the Agent to reopen and reconfigure an existing session.
    let marker = json!({"autoSandbox": false, "fullAccess": !read_only, "councilCreation": uuid::Uuid::new_v4().to_string(), "initialModel": selected, "initialCwd": cwd});
    let mut command = cmd::new_session_command(
        String::new(),
        cwd.into(),
        "council",
        String::new(),
        marker.clone(),
        Some(selected.clone()),
        None,
    );
    command.name = name.into();
    let reply = execute(&mut agent, command).await?;
    let data = decode::response_data(&reply);
    let id = data["sessionId"]
        .as_str()
        .filter(|s| key_ok(s))
        .ok_or(UNKNOWN)?;
    let fresh = state(&mut agent, id, "").await?;
    if fresh.created_by != "council"
        || fresh.source_meta != marker
        || fresh.query_count != 0
        || !idle(&fresh)
        || fresh.parent_session_id.is_some()
        || fresh.model != selected
        || Path::new(&fresh.cwd) != Path::new(cwd)
    {
        return Err(STALE.into());
    }
    // Only configure this proven-fresh worker. Ordinary chats, existing
    // sessions and explicit tool-free limits never inherit this default.
    let level = match fresh.permission_level.as_str() {
        "all" | "workspace" if read_only => Some("none"),
        "workspace" => Some("all"),
        "all" | "none" => None,
        _ => return Err("COUNCIL_PERMISSION".into()),
    };
    if let Some(level) = level {
        execute(
            &mut agent,
            cmd::set_permission_level_command(level.into(), id.into()),
        )
        .await?;
    }
    // Session-only: never use the GUI fallback that can rewrite global settings.
    // Explicit Off disables both the OS sandbox and per-tool review; a missing
    // policy is not equivalent. Recheck it on every admission.
    let tools = !read_only && fresh.permission_level != "none";
    initialize_sandbox(&mut agent, id, tools).await?;
    Ok(id.into())
}
