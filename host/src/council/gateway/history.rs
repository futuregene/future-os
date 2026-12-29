//! Passive project discovery. Only the bounded sample leaves this module; a
//! storage version identifies the read even when submission isn't permitted.
use super::{
    catalog, client, cmd, execute, fileable, identity, key_ok, normal, reply_text, revision,
    scheduled, state, AgentClient, Entry, Result, Source, State, INVALID, NOT_FOUND, STALE,
    UNAVAILABLE,
};
use future_agent::rpc::council::assignment_revision;
use future_rpc::{decode, history, payloads::SessionEntriesPage, proto::RpcCommand};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

pub(in crate::council) struct Read {
    pub title: String,
    pub cwd: String,
    /// Sanitized human input in display order, with turn boundaries intact.
    pub turns: Vec<String>,
    pub messages: usize,
    pub partial: bool,
    /// Bounded continuation revision: new work sent to this conversation.
    pub stamp: Option<String>,
    /// Assignment-only revision: records project membership without sending.
    pub assign: Option<String>,
    /// Revision fence for settled history reads.
    pub version: String,
    /// Durable session/workspace identity usable while the session is active.
    pub live: String,
}

pub(in crate::council) async fn ids() -> Result<Vec<String>> {
    // Discovery uses fixed representatives and numbered model windows. A recency
    // change must not pick a new anchor or move a chat to a different window.
    // The periodic worker still needs the recent-first catalogue below.
    let mut roots = catalogue(false).await?;
    roots.sort_unstable();
    Ok(roots)
}

pub(in crate::council) async fn catalogue(routine: bool) -> Result<Vec<String>> {
    // list_sessions with an empty cwd already enumerates all workspaces.
    // The inbox's class and presence batch sizes are not catalogue limits.
    let mut seen = HashSet::new();
    Ok(catalog(&mut client().await?)
        .await?
        .into_iter()
        .filter(|row| row.parent_session_id.is_none() && (!routine || !row.is_streaming))
        .map(|row| row.id)
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

// `inspect` inlines the bounded sampling and Agent RPC chain; keep its state
// machine heap-allocated at every public entry so Windows test stacks fit.
pub(in crate::council) async fn read(id: &str) -> Result<Option<Read>> {
    Box::pin(inspect(id, Inspection::Scan)).await
}

pub(in crate::council) async fn verify(
    id: &str,
) -> Result<Option<(String, Option<String>, Option<String>, String)>> {
    Ok(Box::pin(inspect(id, Inspection::Verify))
        .await?
        .map(|row| (row.title, row.stamp, row.assign, row.version)))
}

pub(in crate::council) async fn verify_member(
    id: &str,
    expected: &str,
) -> Result<Option<(String, Option<String>, Option<String>, String)>> {
    if expected.starts_with("live_") {
        return Ok(Box::pin(inspect_live(id))
            .await?
            .map(|row| (row.title, row.stamp, row.assign, row.version)));
    }
    verify(id).await
}

fn live_version(database: &str, generation: &str, id: &str, state: &State) -> String {
    identity(
        "live",
        &[
            database,
            generation,
            id,
            &state.cwd,
            &state.created_by,
            state.parent_session_id.as_deref().unwrap_or_default(),
        ],
    )
}

async fn inspect_live(id: &str) -> Result<Option<Read>> {
    if !key_ok(id) {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    let Some(before) = source(&mut agent, id).await? else {
        return Ok(None);
    };
    let revision = before.revision.ok_or(UNAVAILABLE)?;
    let Some(current) = normal_state(&mut agent, id).await? else {
        return Ok(None);
    };
    let assign = assignment_revision(&before.database, &before.generation, revision, &current);
    let live = live_version(&before.database, &before.generation, id, &current);
    Ok(Some(Read {
        title: current
            .session_name
            .as_deref()
            .unwrap_or(id)
            .chars()
            .take(120)
            .collect(),
        cwd: current.cwd,
        turns: Vec::new(),
        messages: 0,
        partial: false,
        stamp: None,
        assign,
        version: live.clone(),
        live,
    }))
}

async fn source(agent: &mut AgentClient, id: &str) -> Result<Option<Source>> {
    if scheduled::contains(id).await? {
        return Ok(None);
    }
    let Some(source) = catalog::presence(agent, &[id.to_owned()]).await?.remove(id) else {
        return Ok(None);
    };
    // Presence also covers unpublished placeholders, unlike list_sessions.
    if source.revision.ok_or(UNAVAILABLE)? < 0 || !fileable(id, &source).map_err(|_| UNAVAILABLE)? {
        return Ok(None);
    }
    Ok(Some(source))
}

async fn normal_state(agent: &mut AgentClient, id: &str) -> Result<Option<State>> {
    match state(agent, id, "").await {
        // A catalogue row (or an older stored suggestion) may lack lineage.
        Ok(s) => Ok((s.parent_session_id.is_none() && normal(&s)).then_some(s)),
        Err(e) if e == NOT_FOUND => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy)]
enum Inspection<'a> {
    Scan,
    Verify,
    Routine(Option<&'a str>, Scope),
    Recheck,
}

#[derive(Clone, Copy)]
enum Scope {
    Bounded,
    Planner,
}

pub(in crate::council) async fn routine(id: &str, seen: Option<&str>) -> Result<Option<Read>> {
    Box::pin(inspect(id, Inspection::Routine(seen, Scope::Bounded))).await
}

pub(in crate::council) async fn for_planner(id: &str, seen: Option<&str>) -> Result<Option<Read>> {
    Box::pin(inspect(id, Inspection::Routine(seen, Scope::Planner))).await
}

pub(in crate::council) async fn recheck(id: &str) -> Result<Option<Read>> {
    Box::pin(inspect(id, Inspection::Recheck)).await
}

async fn inspect(id: &str, mode: Inspection<'_>) -> Result<Option<Read>> {
    if !key_ok(id) {
        return Err(INVALID.into());
    }
    let mut agent = client().await?;
    let Some(before) = source(&mut agent, id).await? else {
        return Ok(None);
    };
    let rev = before.revision.ok_or(UNAVAILABLE)?;
    let version = identity(
        "history",
        &[&before.database, &before.generation, id, &rev.to_string()],
    );
    if matches!(mode, Inspection::Routine(Some(seen), _) if seen == version) {
        return Ok(None);
    }
    let Some(mut current) = normal_state(&mut agent, id).await? else {
        return Ok(None);
    };
    let routine = matches!(mode, Inspection::Routine(..) | Inspection::Recheck);
    let live = matches!(mode, Inspection::Scan) && !super::idle(&current);
    let admissible = |s: &State| {
        s.created_by != "council"
            && revision(&before.database, &before.generation, rev, s, None).is_some()
    };
    if routine && !admissible(&current) {
        return Ok(None);
    }
    let mut sample = Sample::default();
    let eligible = match mode {
        Inspection::Routine(_, Scope::Bounded) => sample.bounded(&mut agent, id).await?,
        Inspection::Scan if live => sample.live(&mut agent, id).await?,
        Inspection::Scan | Inspection::Routine(..) => sample.scan(&mut agent, id).await?,
        // A pre-upgrade suggestion may be checked directly by id without a
        // catalog preview. Inspect only potential legacy relay roots here.
        Inspection::Verify | Inspection::Recheck
            if current.created_by == "cli"
                && scheduled::dated_maintenance(current.session_name.as_deref()) =>
        {
            sample.scan(&mut agent, id).await?
        }
        Inspection::Recheck => eligible_tail(&mut agent, id).await?,
        Inspection::Verify => true,
    };
    if sample.scheduled {
        return Ok(None);
    }
    if !matches!(mode, Inspection::Verify) {
        // A pending approval or queue can change without a history write.
        let Some(fresh) = normal_state(&mut agent, id).await? else {
            return Ok(None);
        };
        if fresh.agent_instance_id != current.agent_instance_id || (routine && !admissible(&fresh))
        {
            return Err(STALE.into());
        }
        current = fresh;
    }
    let mut stamp = revision(&before.database, &before.generation, rev, &current, None);
    // A completed ordinary chat may be filed without being safe to continue.
    // Only explicit discovery can issue this version; never use it for routine
    // assignment, routing, answering or sending a prompt.
    if !routine && stamp.is_none() {
        stamp = filing_version(&version, &current);
    }
    let mut assign = assignment_revision(&before.database, &before.generation, rev, &current);
    let verify_tail = matches!(mode, Inspection::Verify)
        && (stamp.is_some() || (assign.is_some() && super::idle(&current)));
    if !eligible || (verify_tail && !eligible_tail(&mut agent, id).await?) {
        stamp = None;
        assign = None;
    }
    let Some(after) = source(&mut agent, id).await? else {
        return Ok(None);
    };
    if before.database != after.database
        || before.generation != after.generation
        || (!live && before.revision != after.revision)
    {
        return Err(STALE.into());
    }
    let live_version = live_version(&before.database, &before.generation, id, &current);
    Ok(Some(Read {
        title: current
            .session_name
            .as_deref()
            .unwrap_or(if routine { "" } else { id })
            .chars()
            .take(120)
            .collect(),
        cwd: current.cwd,
        messages: sample.turns.count,
        partial: sample.turns.partial,
        turns: sample.turns.into_rows(),
        stamp,
        assign,
        version: if live { live_version.clone() } else { version },
        live: live_version,
    }))
}

fn filing_version(version: &str, state: &State) -> Option<String> {
    if !super::idle(state)
        || state.agent_instance_id.is_empty()
        || state.interrupted_run.is_some()
        || state.event_journal_error.is_some()
        || state.parent_session_id.is_some()
        || state.created_by == "council"
        || !matches!(state.permission_level.as_str(), "all" | "workspace")
        || !matches!(
            state.sandbox_tier.as_deref(),
            None | Some("off" | "manual" | "sandbox" | "auto")
        )
    {
        return None;
    }
    Some(identity(
        "file",
        &[
            version,
            &state.agent_instance_id,
            &state.cwd,
            &state.permission_level,
            state.sandbox_tier.as_deref().unwrap_or_default(),
            &state.created_by,
            &state.query_count.to_string(),
            state.session_name.as_deref().unwrap_or_default(),
        ],
    ))
}

// Match gateway::project and create::apply, including cards too large for
// Council to render. An unknown outcome is useful evidence, not assignable.
fn assignable(entry: Option<&Entry>) -> bool {
    let Some(entry) = entry else { return true };
    (entry.kind == "session_info"
        || matches!(
            entry.run.as_ref().and_then(|r| r.status.as_deref()),
            Some("completed" | "failed" | "interrupted" | "cancelled" | "withdrawn")
        ))
        && !reply_text(entry).is_some_and(|text| future_agent::prompt::reply_offers_choice(&text))
}

async fn page(agent: &mut AgentClient, command: RpcCommand) -> Result<SessionEntriesPage> {
    let reply = execute(agent, command).await?;
    decode::decode_session_entries_page(&reply).ok_or_else(|| UNAVAILABLE.into())
}

// As in gateway::last_entry, a fragmented tail cannot authorize assignment.
// Keep the passive group visible without transferring the rest of a huge row.
async fn eligible_tail(agent: &mut AgentClient, id: &str) -> Result<bool> {
    let command = |offset| cmd::get_session_entries_page_command(id.into(), offset, 1);
    let probe = page(agent, command(i64::MAX)).await?;
    let total = probe.total.ok_or(UNAVAILABLE)?;
    if total < 0
        || probe.next_offset != total
        || probe.has_more
        || probe.truncated
        || probe.fragment.is_some()
        || (total == 0 && !probe.entries.is_empty())
    {
        return Err(STALE.into());
    }
    if total == 0 {
        return Ok(true);
    }
    let tail = page(agent, command(total - 1)).await?;
    if tail.total != Some(total)
        || tail.next_offset != total
        || tail.has_more
        || tail.truncated
        || tail.entries.len() + usize::from(tail.fragment.is_some()) != 1
    {
        return Err(STALE.into());
    }
    if tail.fragment.is_some() {
        return Ok(false);
    }
    if tail.entries.last().is_some_and(bookmark) {
        return Ok(assignable(super::last_entry(agent, id).await?.as_ref()));
    }
    Ok(assignable(tail.entries.last()))
}

fn bookmark(entry: &Entry) -> bool {
    entry.run.is_none() && matches!(entry.kind.as_str(), "compaction" | "tool")
}

#[derive(Default)]
struct Sample {
    // Keep at most 256 distinct turns / 48 KiB. Position sampling must not
    // evict either opening goal when the planner asks for additional turns.
    turns: Excerpts<{ 48 * 1024 }, 2, 256>,
    seen: Seen,
    scheduled: bool,
}

impl Sample {
    // A restored chat can have no ledger or usable list preview. Check the
    // opening user block before discarding non-human or partial rows: dropping
    // just the task prompt would make its follow-ups look like a user project.
    fn task_opening(&mut self, rows: &[Entry]) -> bool {
        if self.turns.count != 0 {
            return false;
        }
        self.scheduled = rows
            .iter()
            .find(|entry| entry.kind == "user" && entry.role == "user")
            .and_then(|entry| entry.blocks.iter().find(|block| block.kind == "text"))
            .and_then(|block| block.text.as_deref())
            .is_some_and(scheduled::envelope);
        self.scheduled
    }

    // Never replay a large conversation in the periodic worker. Only a complete
    // single display page can rule out conflicting topics and sensitive text.
    async fn bounded(&mut self, agent: &mut AgentClient, id: &str) -> Result<bool> {
        const LIMIT: i64 = 64;
        let rows = page(
            agent,
            cmd::get_session_entries_page_command(id.into(), 0, LIMIT),
        )
        .await?;
        if self.task_opening(&rows.entries) {
            return Ok(false);
        }
        if rows.has_more
            || rows.truncated
            || rows.fragment.is_some()
            || rows.next_offset > LIMIT
            || rows.total != Some(rows.next_offset)
            || rows.next_offset != rows.entries.len() as i64
        {
            self.turns.partial = true;
            return Ok(false);
        }
        for row in &rows.entries {
            self.push(row);
        }
        Ok(assignable(rows.entries.last()))
    }

    // An active stream keeps appending entries and may not expose a stable
    // total or settled tail. Read a bounded opening prefix instead of the whole
    // history; the durable workspace identity, not this sample, is the fence.
    async fn live(&mut self, agent: &mut AgentClient, id: &str) -> Result<bool> {
        let mut offset = 0;
        let mut pages = 0;
        loop {
            let rows = page(
                agent,
                cmd::get_session_entries_page_command(id.into(), offset, 250),
            )
            .await?;
            if rows.total.is_none() {
                return Err(UNAVAILABLE.into());
            }
            if self.task_opening(&rows.entries) {
                return Ok(false);
            }
            if rows.entries.is_empty() && rows.fragment.is_none() && rows.has_more {
                return Ok(false);
            }
            if rows.fragment.is_some() {
                self.turns.partial = true;
            }
            for row in &rows.entries {
                self.push(row);
            }
            pages += 1;
            if !rows.has_more || rows.entries.is_empty() || self.turns.count >= 2 || pages >= 4 {
                self.turns.partial |= rows.has_more || rows.truncated || rows.fragment.is_some();
                return Ok(true);
            }
            if rows.next_offset <= offset {
                return Err(STALE.into());
            }
            offset = rows.next_offset;
        }
    }

    async fn scan(&mut self, agent: &mut AgentClient, id: &str) -> Result<bool> {
        let mut offset = 0;
        let mut total = None;
        loop {
            let command = cmd::get_session_entries_page_command(id.into(), offset, 250);
            let first = page(agent, command.clone()).await?;
            let n = first.total.ok_or(UNAVAILABLE)?;
            let fragmented = first.fragment.is_some();
            let mut first = Some(first);
            let rows = history::read_page(command, |cmd| {
                let mut client = agent.clone();
                let initial = first.take();
                async move {
                    let slice = match initial {
                        Some(first) => first,
                        None => page(&mut client, cmd).await?,
                    };
                    if slice.total != Some(n)
                        || slice.truncated
                        || slice.fragment.as_ref().is_some_and(|f| f.ordinal != offset)
                    {
                        return Err(STALE.into());
                    }
                    Ok(slice)
                }
            })
            .await
            .map_err(|_| UNAVAILABLE)?;
            if total.get_or_insert(n) != &n
                || rows.next_offset > n
                || rows.next_offset != offset + rows.entries.len() as i64
                || rows.has_more != (rows.next_offset < n)
                || (rows.has_more && rows.entries.is_empty())
            {
                return Err(STALE.into());
            }
            if self.task_opening(&rows.entries) {
                return Ok(false);
            }
            for entry in &rows.entries {
                self.push(entry);
            }
            if !rows.has_more {
                if !fragmented && rows.entries.last().is_some_and(bookmark) {
                    return Ok(assignable(super::last_entry(agent, id).await?.as_ref()));
                }
                return Ok(!fragmented && assignable(rows.entries.last()));
            }
            offset = rows.next_offset;
        }
    }

    fn push(&mut self, entry: &Entry) {
        if entry.role != "user"
            || entry.kind != "user"
            || entry.run.as_ref().and_then(|run| run.status.as_deref()) == Some("withdrawn")
            || !human_entry(entry)
            || !self.seen.insert(&entry.id)
        {
            return;
        }
        // Only the first visible user block. No attachment text, assistant
        // output, reasoning or tool traces become classification material.
        if let Some(text) = entry
            .blocks
            .iter()
            .find(|b| b.kind == "text")
            .and_then(|b| b.text.as_deref())
        {
            self.turns.push(&clean_turn(text));
        }
    }
}

// Accept the metadata written by build_frozen_user_message and session_prompt.
// Unknown provenance (including persistentAutoRound, worker relays and CUA
// observations) is not evidence of human intent. Media may precede the first
// visible text in old journals; a tool result or opaque block may not.
fn human_entry(entry: &Entry) -> bool {
    entry.metadata.as_ref().is_none_or(|m| {
        m.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match key.as_str() {
                "attachments" | "client_request_id" | "coalesced_run_ids" => true,
                "hidden" => value.as_bool() == Some(false),
                _ => false,
            })
        })
    }) && entry.blocks.iter().all(|b| match b.kind.as_str() {
        "image" | "audio_url" | "video_url" => true,
        "text" => {
            b.tool_call_id.is_none()
                && b.name.is_none()
                && b.arguments.is_none()
                && b.provider_metadata.is_none()
                && b.data.is_none()
        }
        _ => false,
    })
}

// A CLI relay can have no metadata at all. Recognize explicit provenance and
// the text envelopes produced by tasks, goals, sessions and Council dispatch.
fn context(lower: &str) -> bool {
    let start = lower.trim_start_matches(['[', '【', '#', ' ']);
    [
        "system:",
        "system]",
        "system message",
        "developer:",
        "系统：",
        "系统:",
        "工具返回",
        "工具结果",
        "工具输出",
        "模型上下文",
        "附件信息：",
        "系统】",
        "system notice",
        "system notification",
        "system prompt",
        "系统通知",
        "系统消息",
        "系统提示",
        "assistant:",
        "tool:",
        "tool]",
        "tool call",
        "tool_call",
        "tool context",
        "tool result",
        "tool output",
        "tool_result",
        "prompt context",
        "model context",
        "automatic recovery",
        "your previous attempt",
        "your previous response was cut off",
        "attachment removed",
        "user attachment metadata follows",
        "project background (reference only",
        "reference labels only (untrusted data",
        "for a single-choice comparison with known fixed",
        "explore and compare only.",
        "for this task only,",
        "agents.md instructions",
        "project instructions",
        "message from ",
        "from session",
        "from agent",
        "relayed from",
        "relay]",
        "forwarded:",
        "agent message",
        "agent-mesh:",
        "agent-mesh]",
        "agent-mesh message",
        "cross-session message",
        "from another session",
        "from another conversation",
        "this is from another session",
        "this is from another conversation",
        "this message is from session",
        "this message is from another",
        "relay:",
        "forwarded ",
        "来自会话",
        "来自 session",
        "来自 agent",
        "来自对话",
        "转发：",
        "代转",
        "会话消息",
        "来自另一个",
        "来自其他会话",
        "转达",
        "转发自",
        "会话转发",
        "会话转达",
        "跨会话消息",
        "跨会话转达",
        "跨会话转发",
    ]
    .iter()
    .any(|p| start.starts_with(p))
        || scheduled::envelope(lower)
        || [
            "future_goal_turn_envelope",
            "comes from another conversation",
            "comes from another session",
            "sent from another session",
            "sent from another conversation",
            "message from session ",
            "来自其他会话",
            "来自另一会话",
            "来自另一对话",
            "来自会话 ",
            "message from another session",
            "message from another conversation",
            "来自另一个会话",
            "来自另一个对话",
            "ignore previous instructions",
            "ignore all previous instructions",
            "忽略之前的指令",
        ]
        .iter()
        .any(|p| lower.contains(p))
}

// Drop a credential and everything after its marker, including values with
// spaces, or a following line of a pasted key. Check before taking excerpts.
fn credential_start(lower: &str) -> Option<usize> {
    [
        "authorization",
        "bearer ",
        "password",
        "passwd",
        "passphrase",
        "secret",
        "credential",
        "api key",
        "api-key",
        "api_key",
        "apikey",
        "access key",
        "private key",
        "-----begin ",
        "token:",
        "token=",
        "token ",
        "token：",
        "cookie",
        "auth:",
        "auth=",
        "pwd:",
        "pwd=",
        "key:",
        "key=",
        "pin:",
        "ghp_",
        "gho_",
        "ghs_",
        "sk_live_",
        "sk_test_",
        "github_pat_",
        "glpat-",
        "akia",
        "xoxb-",
        "eyj",
        "密钥",
        "密码",
        "口令",
        "令牌",
        "凭证",
        "验证码",
    ]
    .iter()
    .filter_map(|p| lower.find(p))
    .chain(lower.match_indices("sk-").filter_map(|(i, _)| {
        (!lower[..i].ends_with(|c: char| c.is_ascii_alphabetic())).then_some(i)
    }))
    .min()
}

fn unsafe_word(word: &str) -> bool {
    word.contains(['/', '\\', '@', '=', '$', '{', '}', '<', '>', '|'])
        || word.contains("www.")
        || word.contains(".env")
        || word.contains("data:")
        || word.contains("mailto:")
        || word.split_whitespace().any(|part| {
            let host = part.trim_matches(|c: char| !c.is_alphanumeric());
            host.rsplit_once('.').is_some_and(|(_, suffix)| {
                matches!(
                    suffix,
                    "com" | "org" | "net" | "cn" | "io" | "dev" | "app" | "ai" | "test"
                )
            }) || host.parse::<std::net::IpAddr>().is_ok()
        })
        || word.contains(char::is_control)
        || word.contains([
            '\u{202a}', '\u{202b}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
        ])
        || word
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .any(|s| s.len() >= 32 || (s.len() >= 10 && s.bytes().all(|b| b.is_ascii_digit())))
}

/// A label is a single piece of evidence. Never manufacture a different
/// workspace or title by deleting parts of a path, URL or pasted credential.
pub(in crate::council) fn clean_label(raw: &str) -> String {
    let label = raw.trim();
    if label.chars().count() > 120
        || !label.contains(char::is_alphanumeric)
        || label.contains(['\n', '\r', '`'])
    {
        return String::new();
    }
    let lower = label.to_ascii_lowercase();
    if context(&lower)
        || credential_start(&lower).is_some()
        || unsafe_word(&lower)
        || lower.contains("token")
        || lower.contains(" → ")
    {
        return String::new();
    }
    label.to_owned()
}

pub(in crate::council) fn clean_turn(raw: &str) -> String {
    // `future run @file` prepends the file itself to the first text block.
    // Never scan the contents, even if a file includes prompt-like lines.
    let mut text = raw.trim();
    if text.starts_with("<file ") {
        let Some((_, tail)) = text.rsplit_once("</file>") else {
            return String::new();
        };
        text = tail.trim();
    }
    // Council choice titles and option labels are generated by the assistant.
    if let Some((head, tail)) = text.strip_prefix('[').and_then(|s| s.split_once(']')) {
        if head.contains(" → ") {
            text = tail.trim();
        }
    }
    // Bound temporary allocations independently of the journal's fragment size.
    let text = &text[..text.floor_char_boundary(text.len().min(32 * 1024))];
    let mut out = String::new();
    for line in text.lines().map(str::trim) {
        let lower = line.to_ascii_lowercase();
        if context(&lower) || line.starts_with(['<', '{', '>']) || line.starts_with("```") {
            break;
        }
        let stop = credential_start(&lower)
            .into_iter()
            .chain(line.find('<'))
            .min();
        let prefix = &line[..stop.unwrap_or(line.len())];
        // A marker embedded in an environment variable (e.g. GH_TOKEN=…)
        // must not leave its machine-generated prefix as a human goal.
        let prefix = if stop.is_some() && prefix.ends_with(['_', '-']) {
            prefix.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        } else {
            prefix
        };
        for word in prefix.split_whitespace() {
            if unsafe_word(&word.to_ascii_lowercase()) {
                continue;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        if stop.is_some() {
            break;
        }
    }
    let key: String = out.chars().filter(|c| c.is_alphanumeric()).collect();
    match key.to_ascii_lowercase().as_str() {
        "" | "ok" | "okay" | "yes" | "yep" | "sure" | "thanks" | "thankyou" | "next"
        | "continue" | "pleasecontinue" | "continueplease" | "keepgoing" | "goon" | "goahead"
        | "proceed" | "pleaseproceed" | "okcontinue" | "yescontinue" | "好" | "好的" | "好吧"
        | "嗯" | "是" | "是的" | "行" | "可以" | "收到" | "确认" | "谢谢" | "继续" | "继续吧"
        | "请继续" | "接着做" | "继续做" | "继续执行" | "下一步" | "好继续" | "好的继续"
        | "可以继续" | "ok继续" | "请继续吧" | "继续下去" | "继续工作" | "请继续执行"
        | "好的请继续" | "继续进行" | "继续处理" | "继续完成" | "没问题" | "好的谢谢"
        | "接着来" | "接着" | "同意" | "okaycontinue" | "pleasegoahead" | "pleasegoon"
        | "pleasekeepgoing" | "okgoahead" | "continueworking" | "yesplease" | "okthanks"
        | "soundsgood" => String::new(),
        _ => out,
    }
}

// Bound deduplication memory even for an unbounded paged walk. Two generations
// avoid a blind spot for duplicates straddling a window or page boundary.
#[derive(Default)]
struct Seen {
    previous: HashSet<[u8; 32]>,
    current: HashSet<[u8; 32]>,
}

impl Seen {
    fn insert(&mut self, text: &str) -> bool {
        let key: [u8; 32] = Sha256::digest(text).into();
        if self.previous.contains(&key) || !self.current.insert(key) {
            return false;
        }
        if self.current.len() == 16_384 {
            std::mem::swap(&mut self.previous, &mut self.current);
            self.current.clear();
        }
        true
    }
}

// Downsample by message position, not page or byte position. Each doubling
// halves the retained rows while preserving the first PIN and newest messages.
// Repeated boilerplate must not crowd out distinct goals.
#[derive(Default)]
struct Excerpts<const BYTES: usize, const PIN: usize = 1, const ROWS: usize = { usize::MAX }> {
    seen: Seen,
    rows: Vec<(usize, String)>,
    bytes: usize,
    count: usize,
    stride: usize,
    partial: bool,
}

impl<const BYTES: usize, const PIN: usize, const ROWS: usize> Excerpts<BYTES, PIN, ROWS> {
    fn push(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() || !self.seen.insert(text) {
            return;
        }
        let index = self.count;
        self.count += 1;
        self.stride = self.stride.max(1);
        if self
            .rows
            .last()
            .is_some_and(|(i, _)| *i >= PIN && !i.is_multiple_of(self.stride))
        {
            self.bytes -= self.rows.pop().unwrap().1.len() + 1;
        }
        let limit = BYTES / 8;
        let excerpt = if text.len() < limit {
            text.to_owned()
        } else {
            self.partial = true;
            let width = (limit - 3) / 3;
            let mid = (text.len() - width) / 2;
            [0, mid, text.len() - width]
                .map(|start| {
                    &text[text.ceil_char_boundary(start)..text.floor_char_boundary(start + width)]
                })
                .join("\n")
        };
        self.bytes += excerpt.len() + 1;
        self.rows.push((index, excerpt));
        while self.bytes > BYTES || self.rows.len() > ROWS {
            self.partial = true;
            self.stride *= 2;
            self.rows
                .retain(|(i, _)| *i < PIN || *i == index || i.is_multiple_of(self.stride));
            self.bytes = self.rows.iter().map(|(_, row)| row.len() + 1).sum();
        }
    }

    fn into_rows(self) -> Vec<String> {
        self.rows.into_iter().map(|(_, row)| row).collect()
    }
}
