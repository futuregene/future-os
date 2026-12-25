//! Local Agent boundary for Council. Neither the desktop mirror nor a client's
//! copy of a card is authority for an answer. The ledger owns admission and
//! retries; this module never resubmits to find out what happened.
mod choice;
#[cfg(test)]
mod tests;

use crate::agent_client::{connect_agent, AgentClient};
use crate::{agent_bridge, agent_commands as cmd, store};
use future_rpc::decode;
use future_rpc::payloads::{
    GetStatePayload as State, SessionEntryPayload as Entry, SessionSummaryPayload as Summary,
};
use future_rpc::proto::{RpcCommand, RpcResponse};
use futures::{stream, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

const INVALID: &str = "COUNCIL_INVALID";
const STALE: &str = "COUNCIL_STALE";
const UNAVAILABLE: &str = "COUNCIL_AGENT_UNAVAILABLE";
const UNKNOWN: &str = "COUNCIL_UNKNOWN";
const NOT_FOUND: &str = "COUNCIL_NOT_FOUND";
const MODEL: &str = "COUNCIL_MODEL_UNAVAILABLE";
const SESSION_LIMIT: usize = future_rpc::session_deletion::MAX_DELETE_SESSIONS; // One presence batch.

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

fn key_ok(id: &str) -> bool {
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
    rows.retain(|s| {
        let first = s.first_message.as_deref().unwrap_or_default();
        key_ok(&s.id)
            && !first.contains("future_goal_turn_envelope")
            && !first.contains("future_tasks_run_envelope")
    });
    Ok(rows)
}

struct Source {
    database: String,
    generation: String,
}

// A session may belong to a non-GUI client and have no mirror. When a mirror
// exists, respect its lifecycle and database binding without creating a row.
fn visible(id: &str, source: &Source) -> std::result::Result<bool, crate::Error> {
    if store::is_agent_session_tombstoned(id)? {
        return Ok(false);
    }
    let Some(thread) = store::find_thread_by_agent_session(id)? else {
        return Ok(true);
    };
    if thread.status != "active"
        || thread.readonly
        || thread.deleted_at.is_some()
        || thread.archived_at.is_some()
    {
        return Ok(false);
    }
    if let Some((database, _)) = store::thread_source(&thread.id)? {
        if database != source.database {
            return Ok(false);
        }
    }
    Ok(store::get_workspace(&thread.workspace_id)?
        .is_some_and(|w| w.archived_at.is_none() && w.deleted_at.is_none()))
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

fn bounded(state: &State) -> bool {
    state.permission_level == "none"
        || (state.permission_level == "workspace"
            && matches!(
                state.sandbox_tier.as_deref(),
                Some("manual" | "sandbox" | "auto")
            ))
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
    let reply = execute(agent, command(total - 1)).await?;
    let mut page = decode::decode_session_entries_page(&reply).ok_or(UNAVAILABLE)?;
    if page.total != Some(total)
        || page.next_offset != total
        || page.has_more
        || page.fragment.is_some()
        || page.truncated
        || page.entries.len() != 1
    {
        return Err(STALE.into());
    }
    Ok(page.entries.pop())
}

fn reply_text(entry: &Entry) -> Option<String> {
    if entry.role != "assistant"
        || entry.kind != "assistant"
        || entry
            .blocks
            .iter()
            .any(|b| !matches!(b.kind.as_str(), "text" | "reasoning"))
    {
        return None;
    }
    let mut text = String::new();
    for block in entry.blocks.iter().filter(|b| b.kind == "text") {
        text.push_str(block.text.as_deref()?);
    }
    (!text.trim().is_empty()).then_some(text)
}

fn question(source: &Source, state: &State, entry: &Entry, text: &str) -> Option<choice::Question> {
    if !idle(state)
        || !bounded(state)
        || state.interrupted_run.is_some()
        || state.event_journal_error.is_some()
        || entry.run.as_ref()?.status.as_deref() != Some("completed")
        || !key_ok(&entry.id)
    {
        return None;
    }
    let run = entry.run_id.as_deref().filter(|id| key_ok(id))?;
    // Same words on another host, after a restore or even one run later are
    // not the same question. Include the complete reply, not a title preview.
    let revision = identity(
        "q",
        &[
            &source.database,
            &source.generation,
            state.session_id.as_deref()?,
            &state.cwd,
            &state.model,
            // Also fence a new user turn that finished between the last-row
            // read and get_state, leaving the session idle again.
            &state.query_count.to_string(),
            run,
            &entry.id,
            text,
        ],
    );
    choice::parse(text, revision)
}

async fn project(mut agent: AgentClient, source: &Source, row: Summary) -> Result<Option<Value>> {
    if !visible(&row.id, source).map_err(|_| UNAVAILABLE)? {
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
            Err(_) => return Ok(Some(value)),
        };
        if let Some(run) = &entry.run_id {
            value["runId"] = json!(run);
        }
        value["status"] = json!(match entry.run.as_ref().and_then(|r| r.status.as_deref()) {
            Some("completed") => "completed",
            Some("failed" | "interrupted" | "cancelled") => "failed",
            _ if entry.kind == "session_info" => "idle",
            _ => "unknown",
        });
        if let Some(text) = reply_text(&entry) {
            if let Some(q) = question(source, &current, &entry, &text) {
                value["summary"] = json!(q.title.chars().take(320).collect::<String>());
                value["question"] = json!(q);
                value["status"] = json!("waiting");
            } else {
                value["summary"] = json!(text.trim().chars().take(320).collect::<String>());
            }
        }
    }
    Ok(Some(value))
}

pub(crate) async fn sessions() -> Result<Vec<Value>> {
    let mut agent = client().await?;
    let mut rows = catalog(&mut agent).await?;
    rows.sort_by_key(|s| std::cmp::Reverse((s.is_streaming, s.updated_at_ms)));
    rows.truncate(SESSION_LIMIT);
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let presence = agent_bridge::session_presence_with_client(
        &mut agent,
        rows.iter().map(|s| s.id.clone()).collect(),
    )
    .await
    .map_err(|_| UNAVAILABLE)?;
    let source = Source {
        database: presence.database_id,
        generation: presence.restore_generation,
    };
    rows.retain(|s| {
        presence
            .sessions
            .iter()
            .any(|p| p.session_id == s.id && p.status == "present")
    });
    let mut reads = stream::iter(rows)
        .map(|row| project(agent.clone(), &source, row))
        .buffered(4);
    let mut sessions = Vec::new();
    let mut failure = None;
    while let Some(result) = reads.next().await {
        match result {
            Ok(Some(session)) => sessions.push(session),
            Ok(None) => (),
            // A single corrupt or unavailable session must not take the
            // entire inbox down, nor may we publish it without verification.
            Err(e) => failure = Some(e),
        }
    }
    if sessions.is_empty() {
        if let Some(error) = failure {
            return Err(error);
        }
    }
    Ok(sessions)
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
    let found = s.requested_run.as_ref().is_some_and(|r| r["runId"] == run)
        || s.active_run
            .iter()
            .chain(&s.interrupted_run)
            .any(|r| r.run_id == run)
        || s.queued_runs
            .iter()
            .any(|r| r.run_id == run && r.client_request_id == run)
        || s.recent_terminal_acks
            .iter()
            .any(|r| r.run_id == run && r.client_request_id == run);
    Ok(found.then_some(run))
}

pub(crate) async fn submit(
    session_id: &str,
    request_id: &str,
    text: &str,
    answer: Option<&Value>,
) -> Result<String> {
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
    let source = source_for(&mut agent, session_id).await?;
    if !visible(session_id, &source).map_err(|_| UNAVAILABLE)? {
        return Err(NOT_FOUND.into());
    }
    let entry = if answer.is_some() {
        last_entry(&mut agent, session_id).await?
    } else {
        None
    };
    // Last RPC before prompt: never queue an old decision against a visibly
    // busy session. Agent has no compare-and-prompt primitive; Council's
    // ledger serializes competing Council clients, not other Agent callers.
    let current = state(&mut agent, session_id, "").await?;
    if !normal(&current) {
        return Err(NOT_FOUND.into());
    }
    if !bounded(&current) {
        return Err("COUNCIL_PERMISSION".into());
    }
    // Creation and first dispatch are separate calls. Never proceed on a
    // changed target in that interval, or reconfigure it to match our plan.
    if current.created_by == "council"
        && current.query_count == 0
        && (current.source_meta["initialModel"] != current.model
            || current.source_meta["initialCwd"].as_str().map(Path::new)
                != Some(Path::new(&current.cwd)))
    {
        return Err(STALE.into());
    }
    if current.event_journal_error.is_some() {
        return Err(UNAVAILABLE.into());
    }
    let (message, choice) = if let Some(input) = answer {
        let entry = entry.ok_or(STALE)?;
        let reply = reply_text(&entry).ok_or(STALE)?;
        let q = question(&source, &current, &entry, &reply).ok_or(STALE)?;
        let (message, choice) = q.answer(input, text)?;
        (message, Some(choice))
    } else {
        if !current.pending_approvals.is_empty() {
            return Err("COUNCIL_BUSY".into());
        }
        (text.into(), None)
    };
    let run = run_key(&source, session_id, request_id);
    let mut prompt = cmd::prompt_command_with_choice(
        message,
        String::new(),
        session_id.into(),
        vec![],
        Some(run.clone()),
        "enqueue_if_busy",
        choice,
    );
    prompt.client_request_id = run.clone();
    let receipt = execute(&mut agent, prompt).await?;
    decode::decode_prompt_ack(&receipt)
        .filter(|ack| ack.run_id == run)
        .map(|ack| ack.run_id)
        .ok_or_else(|| UNKNOWN.into())
}

pub(crate) async fn create(cwd: &str, name: &str, model: Option<&str>) -> Result<String> {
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
    let mut agent = client().await?;
    let models = execute(&mut agent, cmd::get_available_models_command()).await?;
    let catalog = decode::decode_list_models(&models).ok_or(MODEL)?;
    let selected = model.unwrap_or(&catalog.default_model);
    if !catalog.models.iter().any(|m| {
        !m.provider.is_empty() && !m.id.is_empty() && format!("{}/{}", m.provider, m.id) == selected
    }) {
        return Err(MODEL.into());
    }
    // Empty session_id *only*: passing a caller-selected id to new_session
    // would ask the Agent to reopen and reconfigure an existing session.
    let marker = json!({"councilCreation": uuid::Uuid::new_v4().to_string(), "initialModel": selected, "initialCwd": cwd});
    let mut command = cmd::new_session_command(
        String::new(),
        cwd.into(),
        "council",
        String::new(),
        marker.clone(),
        Some(selected.into()),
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
    // The Agent's new_session defaults to unrestricted access. Initialize
    // only this proven-fresh, empty session with the normal GUI boundary.
    // Never widen a configured `none` or change any existing session.
    match fresh.permission_level.as_str() {
        "all" => {
            execute(
                &mut agent,
                cmd::set_permission_level_command("workspace".into(), id.into()),
            )
            .await?;
        }
        "workspace" | "none" => (),
        _ => return Err("COUNCIL_PERMISSION".into()),
    }
    agent_bridge::set_agent_sandbox_policy_tier(&mut agent, id, "manual")
        .await
        .map_err(|_| "COUNCIL_PERMISSION")?;
    if store::get_app_settings()
        .map_err(|_| UNAVAILABLE)?
        .choice_cards
    {
        execute(&mut agent, cmd::set_choice_cards_command(true, id.into())).await?;
    }
    Ok(id.into())
}
