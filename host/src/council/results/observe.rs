use super::{Observation, Work, CANCELLED, FAILED};
use crate::{agent_client::AgentClient, agent_commands as cmd};
use future_rpc::{decode, payloads::SessionEntryPayload};

pub(super) async fn probe(mut agent: AgentClient, work: &Work) -> Option<Observation> {
    let response = agent
        .execute_command(cmd::get_run_state_command(
            work.session.clone(),
            work.run.clone(),
        ))
        .await
        .ok()?
        .into_inner();
    if !response.success {
        return cmd::is_session_not_found(&response).then_some(Observation::Missing);
    }
    let state = decode::decode_get_state(&response)?;
    if state.session_id.as_ref() != Some(&work.session) {
        return None;
    }
    if state.active_run.is_some_and(|r| r.run_id == work.run)
        || state
            .queued_runs
            .iter()
            .any(|r| r.run_id == work.run && r.client_request_id == work.run)
    {
        return Some(Observation::Live);
    }
    let Some(terminal) = state.requested_run else {
        // A queued prompt may be withdrawn before execution. A generic
        // terminal ack is *not* a durable answer, nor is a restart marker.
        return Some(
            match state
                .recent_terminal_acks
                .iter()
                .find(|r| r.run_id == work.run && r.client_request_id == work.run)
                .map(|r| r.state.as_str())
            {
                Some("cancelled") => Observation::Failure(CANCELLED),
                Some("failed") => Observation::Failure(FAILED),
                _ => Observation::Missing,
            },
        );
    };
    if terminal["runId"] != work.run {
        return None;
    }
    match terminal["status"].as_str()? {
        "failed" | "interrupted" | "error" | "incomplete" | "interrupted_by_restart" => {
            Some(Observation::Failure(FAILED))
        }
        "cancelled" | "withdrawn" | "cancelled_before_start" => {
            Some(Observation::Failure(CANCELLED))
        }
        "completed" if terminal["error"].is_null() && state.event_journal_error.is_none() => {
            final_output(&mut agent, work).await
        }
        _ => Some(Observation::Missing),
    }
}

/// Read backwards from the newest exchange, one byte-bounded Agent page per
/// wake. Never substitute a newer answer or the last text before a tool call.
async fn final_output(agent: &mut AgentClient, work: &Work) -> Option<Observation> {
    let before = work.before.unwrap_or(i64::MAX);
    let response = agent
        .execute_command(cmd::get_session_entries_before_command(
            work.session.clone(),
            before,
            2,
        ))
        .await
        .ok()?
        .into_inner();
    if !response.success {
        return None;
    }
    let page = decode::decode_session_entries_page(&response)?;
    if page.next_offset < 0 || page.next_offset >= before {
        return None;
    }
    // Only the final assistant of a committed run gets the run usage overlay
    // (Agent history/display_projection and history/paging). This also fences
    // an older page if a huge, fragmented final row could not be read inline.
    for entry in page
        .entries
        .iter()
        .rev()
        .filter(|row| row.run_id.as_ref() == Some(&work.run))
    {
        if entry.kind == "user" {
            return Some(Observation::Ended(None));
        }
        if entry.kind != "assistant" {
            continue;
        }
        let outcome = entry.run.as_ref()?;
        if outcome.status.as_deref() != Some("completed") || outcome.error.is_some() {
            return None;
        }
        return Some(Observation::Ended(excerpt(entry)));
    }
    if page.has_more && page.next_offset > 0 {
        Some(Observation::Older(page.next_offset))
    } else {
        Some(Observation::Ended(None))
    }
}

/// Plain prose only. Decline to duplicate risky answers in a second store;
/// the original session is still reachable even when no excerpt is safe.
fn excerpt(entry: &SessionEntryPayload) -> Option<String> {
    if entry.role != "assistant" || entry.usage.is_none() || entry.id.is_empty() {
        return None;
    }
    let mut text = String::new();
    for block in &entry.blocks {
        match block.kind.as_str() {
            "text" => text.push_str(block.text.as_deref()?),
            "reasoning" => continue,
            _ => return None,
        }
    }
    // A choice may follow several paragraphs. Check the full reply with the
    // Agent's parser before truncation, or a question becomes a second result.
    if future_agent::prompt::reply_offers_choice(&text) {
        return None;
    }
    // A valid page may be preceded by a file link or no prose at all.
    // Never duplicate that line or the HTML into chat storage.
    if let Some(report) = crate::council::artifacts::html_report(&text) {
        let summary = text.trim().lines().next().unwrap_or_default();
        return plain_excerpt(summary).or_else(|| {
            Some(
                if report
                    .chars()
                    .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
                {
                    "报告已生成。".into()
                } else {
                    "Report ready.".into()
                },
            )
        });
    }
    plain_excerpt(&text)
}

fn plain_excerpt(text: &str) -> Option<String> {
    let line = text
        .trim()
        .lines()
        .next()?
        .trim_start_matches(['#', '*', ' ']);
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let separator = |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_';
    if line.is_empty()
        || line.len() > 4096
        || line.contains(['`', '<', '>', '{', '}', '=', '@', '/', '\\', '|', '$'])
        || line.chars().any(unsafe_char)
        || line.split(separator).any(|part| part.len() >= 24)
        || line.chars().filter(char::is_ascii_digit).count() >= 8
    {
        return None;
    }
    let lower = line.to_lowercase();
    if [
        "password",
        "passwd",
        "secret",
        "cookie",
        "token",
        "api key",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
        "bearer",
        "private key",
        "credential",
        "sk-",
        "ghp_",
        "github_pat_",
        "stdout",
        "stderr",
        "tool_call",
        "tool_result",
        "tool_output",
        "passphrase",
        "one-time code",
        "key:",
        "pin:",
        "密钥",
        "密码",
        "口令",
        "令牌",
        "验证码",
        "私钥",
        "凭证",
        "保密",
        "机密",
    ]
    .iter()
    .any(|word| lower.contains(word))
    {
        return None;
    }
    let mut chars = line.chars();
    let mut excerpt: String = chars.by_ref().take(320).collect();
    if chars.next().is_some() || text.trim().lines().nth(1).is_some() {
        excerpt.push('…');
    }
    Some(excerpt)
}
