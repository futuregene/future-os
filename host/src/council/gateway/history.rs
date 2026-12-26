//! Passive project discovery. Only the bounded sample leaves this module; a
//! storage version identifies the read even when submission isn't permitted.
use super::{
    catalog, client, cmd, execute, identity, key_ok, normal, reply_text, revision, state, visible,
    AgentClient, Entry, Result, Source, State, INVALID, NOT_FOUND, STALE, UNAVAILABLE,
};
use future_rpc::{decode, history, payloads::SessionEntriesPage, proto::RpcCommand};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

pub(in crate::council) struct Read {
    pub title: String,
    pub cwd: String,
    pub user: String,
    pub assistant: String,
    pub messages: usize,
    pub partial: bool,
    pub stamp: Option<String>,
    pub version: String,
}

pub(in crate::council) async fn ids() -> Result<Vec<String>> {
    catalogue(false).await
}

pub(in crate::council) async fn catalogue(routine: bool) -> Result<Vec<String>> {
    // list_sessions with an empty cwd already enumerates all workspaces.
    // The inbox's class and presence batch sizes are not catalogue limits.
    let mut seen = HashSet::new();
    Ok(catalog(&mut client().await?)
        .await?
        .into_iter()
        .filter(|row| !routine || (!row.is_streaming && row.parent_session_id.is_none()))
        .map(|row| row.id)
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

pub(in crate::council) async fn read(id: &str) -> Result<Option<Read>> {
    inspect(id, Inspection::Scan).await
}

pub(in crate::council) async fn verify(
    id: &str,
) -> Result<Option<(String, Option<String>, String)>> {
    Ok(inspect(id, Inspection::Verify)
        .await?
        .map(|row| (row.title, row.stamp, row.version)))
}

async fn source(agent: &mut AgentClient, id: &str) -> Result<Option<Source>> {
    let Some(source) = catalog::presence(agent, &[id.to_owned()]).await?.remove(id) else {
        return Ok(None);
    };
    // Presence also covers unpublished placeholders, unlike list_sessions.
    if source.revision.ok_or(UNAVAILABLE)? < 0 || !visible(id, &source).map_err(|_| UNAVAILABLE)? {
        return Ok(None);
    }
    Ok(Some(source))
}

async fn normal_state(agent: &mut AgentClient, id: &str) -> Result<Option<State>> {
    match state(agent, id, "").await {
        Ok(s) => Ok(normal(&s).then_some(s)),
        Err(e) if e == NOT_FOUND => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy)]
enum Inspection<'a> {
    Scan,
    Verify,
    Routine(Option<&'a str>, bool),
    Recheck,
}

pub(in crate::council) async fn routine(id: &str, seen: Option<&str>) -> Result<Option<Read>> {
    inspect(id, Inspection::Routine(seen, false)).await
}

pub(in crate::council) async fn for_planner(id: &str, seen: Option<&str>) -> Result<Option<Read>> {
    inspect(id, Inspection::Routine(seen, true)).await
}

pub(in crate::council) async fn recheck(id: &str) -> Result<Option<Read>> {
    inspect(id, Inspection::Recheck).await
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
    let admissible = |s: &State| {
        s.created_by != "council"
            && s.parent_session_id.is_none()
            && revision(&before.database, &before.generation, rev, s, None).is_some()
    };
    if routine && !admissible(&current) {
        return Ok(None);
    }
    let mut sample = Sample::default();
    let eligible = match mode {
        Inspection::Scan | Inspection::Routine(_, true) => sample.scan(&mut agent, id).await?,
        Inspection::Routine(_, false) => sample.bounded(&mut agent, id).await?,
        Inspection::Recheck => eligible_tail(&mut agent, id).await?,
        Inspection::Verify => true,
    };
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
    if !eligible
        || (matches!(mode, Inspection::Verify)
            && stamp.is_some()
            && !eligible_tail(&mut agent, id).await?)
    {
        stamp = None;
    }
    let Some(after) = source(&mut agent, id).await? else {
        return Ok(None);
    };
    if before.database != after.database
        || before.generation != after.generation
        || before.revision != after.revision
    {
        return Err(STALE.into());
    }
    Ok(Some(Read {
        title: current
            .session_name
            .as_deref()
            .unwrap_or(if routine { "" } else { id })
            .chars()
            .take(120)
            .collect(),
        cwd: current.cwd,
        messages: sample.user.count + sample.assistant.count,
        partial: sample.user.partial || sample.assistant.partial,
        user: sample.user.finish(),
        assistant: sample.assistant.finish(),
        stamp,
        version,
    }))
}

// Match gateway::project and create::apply, including cards too large for
// Council to render. An unknown outcome is useful evidence, not assignable.
fn assignable(entry: Option<&Entry>) -> bool {
    let Some(entry) = entry else { return true };
    (entry.kind == "session_info"
        || matches!(
            entry.run.as_ref().and_then(|r| r.status.as_deref()),
            Some("completed" | "failed" | "interrupted" | "cancelled")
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
    Ok(tail.fragment.is_none() && assignable(tail.entries.last()))
}

#[derive(Default)]
struct Sample {
    user: Excerpts<{ 24 * 1024 }>,
    assistant: Excerpts<{ 8 * 1024 }>,
    seen: HashSet<String>,
}

impl Sample {
    // Never replay a large conversation in the periodic worker. Only a complete
    // single display page can rule out conflicting topics and sensitive text.
    async fn bounded(&mut self, agent: &mut AgentClient, id: &str) -> Result<bool> {
        const LIMIT: i64 = 64;
        let rows = page(
            agent,
            cmd::get_session_entries_page_command(id.into(), 0, LIMIT),
        )
        .await?;
        if rows.has_more
            || rows.truncated
            || rows.fragment.is_some()
            || rows.next_offset > LIMIT
            || rows.total != Some(rows.next_offset)
            || rows.next_offset != rows.entries.len() as i64
        {
            self.user.partial = true;
            return Ok(false);
        }
        for row in &rows.entries {
            self.push(row);
        }
        Ok(assignable(rows.entries.last()))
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
            for entry in &rows.entries {
                self.push(entry);
            }
            if !rows.has_more {
                return Ok(!fragmented && assignable(rows.entries.last()));
            }
            offset = rows.next_offset;
        }
    }

    fn push(&mut self, entry: &Entry) {
        if entry.role != entry.kind
            || !matches!(entry.role.as_str(), "user" | "assistant")
            || entry.run.as_ref().and_then(|run| run.status.as_deref()) == Some("withdrawn")
            || entry.metadata.as_ref().is_some_and(|m| m["hidden"] == true)
            || !self.seen.insert(entry.id.clone())
        {
            return;
        }
        let mut blocks = entry.blocks.iter().filter(|b| b.kind == "text");
        if entry.role == "user" {
            // AgentMessage::display_text: later user blocks are model-only
            // context (including attachments), even if the first is empty.
            if let Some(text) = blocks.next().and_then(|b| b.text.as_deref()) {
                self.user.push(text);
            }
        } else {
            let text: String = blocks.filter_map(|b| b.text.as_deref()).collect();
            self.assistant.push(&text);
        }
    }
}

// Downsample by message position, not page or byte position. Each doubling
// halves the retained rows while preserving the first and newest messages.
// Repeated boilerplate must not crowd out distinct goals.
#[derive(Default)]
struct Excerpts<const BYTES: usize> {
    seen: HashSet<[u8; 32]>,
    rows: Vec<(usize, String)>,
    bytes: usize,
    count: usize,
    stride: usize,
    partial: bool,
}

impl<const BYTES: usize> Excerpts<BYTES> {
    fn push(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() || !self.seen.insert(Sha256::digest(text).into()) {
            return;
        }
        let index = self.count;
        self.count += 1;
        self.stride = self.stride.max(1);
        if self
            .rows
            .last()
            .is_some_and(|(i, _)| !i.is_multiple_of(self.stride))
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
        while self.bytes > BYTES {
            self.partial = true;
            self.stride *= 2;
            self.rows
                .retain(|(i, _)| *i == index || i.is_multiple_of(self.stride));
            self.bytes = self.rows.iter().map(|(_, row)| row.len() + 1).sum();
        }
    }

    fn finish(self) -> String {
        self.rows
            .into_iter()
            .map(|(_, row)| row)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
