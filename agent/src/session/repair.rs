//! In-memory healing of a loaded session so it stays API-valid on resume.
//!
//! These are pure functions over `Vec<SessionEntry>` — no file access — and are
//! applied by `Manager::load` only in memory. The healed entries are
//! deliberately NOT written back there: persisting a placeholder for a dangling
//! tool call while the owning agent is still mid-tool would corrupt the file
//! when the real result later lands with the same `tool_call_id`.

use super::entry::{
    SessionEntry, ENTRY_TYPE_ASSISTANT, ENTRY_TYPE_RUN_STARTED, ENTRY_TYPE_RUN_TERMINAL,
    ENTRY_TYPE_TOOL,
};

/// Content prefix of the placeholder tool-result entries written by
/// `repair_dangling_tool_calls`. Used to recognise placeholders so a
/// later-arriving REAL tool result with the same tool_call_id can
/// replace them (see `dedupe_tool_entries`).
pub(crate) const TOOL_LOST_PLACEHOLDER_PREFIX: &str = "[Tool execution lost —";

/// What the request says about a tool call whose result never existed.
///
/// The process died between the call and its result, so whether the tool ran is
/// genuinely unknown. The text says *unknown* rather than "not executed": that
/// is the one guess that makes a model re-run a side effect which may already
/// have landed. Shared by the load-time repair and the continuation, so a model
/// reads the same story whichever path assembled the request.
pub(crate) fn interrupted_tool_placeholder(name: &str) -> String {
    format!(
        "{TOOL_LOST_PLACEHOLDER_PREFIX} the Agent was interrupted after this {name} call was \
         issued and before its result was recorded, so whether it ran is unknown. Check whether \
         it took effect before running it again]"
    )
}

/// Strip assistant entries that have neither content nor tool_calls —
/// the LLM API rejects these with HTTP 400.  Returns true if any were removed.
pub(crate) fn strip_empty_assistants(entries: &mut Vec<SessionEntry>) -> bool {
    let before = entries.len();
    entries.retain(|e| {
        e.entry_type != ENTRY_TYPE_ASSISTANT || e.content.is_some() || !e.tool_calls.is_empty()
    });
    entries.len() != before
}

pub(crate) fn entry_text_starts_with(entry: &SessionEntry, prefix: &str) -> bool {
    match &entry.content {
        Some(serde_json::Value::String(s)) => s.starts_with(prefix),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .find_map(|block| {
                block
                    .get("text")
                    .or_else(|| block.get("content"))
                    .and_then(|text| text.as_str())
            })
            .is_some_and(|text| text.starts_with(prefix)),
        _ => false,
    }
}

/// Remove duplicate tool-result entries that share the same tool_call_id.
///
/// Duplicates arise when a load-time repair wrote a "tool execution lost"
/// placeholder for a dangling tool_call while the original agent process
/// was still mid-tool, and the real tool result was appended afterwards.
/// Two tool messages with the same tool_call_id make the LLM API reject
/// the request with HTTP 400 ("Messages with role 'tool' must be a
/// response to a preceding message with 'tool_calls'").
///
/// When one of the duplicates is a placeholder and the other is a real
/// result, the placeholder is dropped; otherwise the first entry wins.
pub(crate) fn dedupe_tool_entries(entries: &mut Vec<SessionEntry>) -> bool {
    use std::collections::{HashMap, HashSet};
    // tool_call_id -> index of the entry currently kept for that id
    let mut kept: HashMap<String, usize> = HashMap::new();
    let mut drop_idx: Vec<usize> = vec![];
    for (i, e) in entries.iter().enumerate() {
        if e.entry_type != ENTRY_TYPE_TOOL || e.tool_call_id.is_empty() {
            continue;
        }
        match kept.get(&e.tool_call_id) {
            None => {
                kept.insert(e.tool_call_id.clone(), i);
            }
            Some(&prev) => {
                let prev_is_placeholder =
                    entry_text_starts_with(&entries[prev], TOOL_LOST_PLACEHOLDER_PREFIX);
                let cur_is_placeholder = entry_text_starts_with(e, TOOL_LOST_PLACEHOLDER_PREFIX);
                if prev_is_placeholder && !cur_is_placeholder {
                    // The real result arrived after the placeholder was
                    // written — drop the placeholder, keep the real one.
                    drop_idx.push(prev);
                    kept.insert(e.tool_call_id.clone(), i);
                } else {
                    drop_idx.push(i);
                }
            }
        }
    }
    if drop_idx.is_empty() {
        return false;
    }
    tracing::warn!(
        "Removing {} duplicate tool-result entries from session (shared tool_call_id)",
        drop_idx.len()
    );
    let drop: HashSet<usize> = drop_idx.into_iter().collect();
    let mut i = 0;
    entries.retain(|_| {
        let keep = !drop.contains(&i);
        i += 1;
        keep
    });
    true
}

/// Find every assistant entry with tool_calls that lacks matching tool
/// responses in the entries that follow it (up to the next non-tool entry
/// or run-marker boundary).  An orphaned assistant can appear anywhere in
/// the journal — not just at the end — when a crash happens mid-run and a
/// later restart appends run markers + new user messages ahead of it.
/// Insert placeholder tool-result entries immediately after each orphaned
/// assistant so the conversation stays API-valid.
pub(crate) fn repair_dangling_tool_calls(entries: &mut Vec<SessionEntry>) -> bool {
    use std::collections::HashSet;
    if entries.is_empty() {
        return false;
    }

    // True for entry types that end a tool-response window: after one of
    // these, any pending tool_call_ids are orphaned and need placeholders.
    fn ends_tool_window(entry_type: &str) -> bool {
        matches!(
            entry_type,
            "user" | "system" | "assistant" | ENTRY_TYPE_RUN_STARTED | ENTRY_TYPE_RUN_TERMINAL
        )
    }

    // Reattach a late real result before manufacturing a placeholder. Moving
    // the existing entry keeps its identity/content and yields an API-valid
    // adjacent tool window; merely deduping after repair leaves the real result
    // on the wrong side of a user/terminal boundary.
    let mut moved = false;
    for i in 0..entries.len() {
        if entries[i].entry_type != ENTRY_TYPE_ASSISTANT {
            continue;
        }
        let calls = entries[i].tool_calls.clone();
        for call in calls {
            if call.id.is_empty() {
                continue;
            }
            let mut crossed_boundary = false;
            let mut late = None;
            for j in i + 1..entries.len() {
                let next = &entries[j];
                if next.entry_type == ENTRY_TYPE_ASSISTANT
                    && next.tool_calls.iter().any(|tc| tc.id == call.id)
                {
                    break; // a later declaration owns subsequent uses of this ID
                }
                if next.entry_type == ENTRY_TYPE_TOOL && next.tool_call_id == call.id {
                    let owner = entries[i].meta.as_ref().and_then(|m| m.get("run_id"));
                    let result_owner = next.meta.as_ref().and_then(|m| m.get("run_id"));
                    if crossed_boundary
                        && (owner.is_none() || result_owner.is_none() || owner == result_owner)
                    {
                        late = Some(j);
                    }
                    break;
                }
                crossed_boundary |= ends_tool_window(&next.entry_type);
            }
            if let Some(j) = late {
                let result = entries.remove(j);
                entries.insert(i + 1, result);
                moved = true;
            }
        }
    }

    // Collect (insertion_index, Vec<placeholder_entries>) pairs.
    // Process later so earlier insertions don't invalidate indices.
    let mut repairs: Vec<(usize, Vec<SessionEntry>)> = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let entry = &entries[i];
        if entry.entry_type != ENTRY_TYPE_ASSISTANT || entry.tool_calls.is_empty() {
            i += 1;
            continue;
        }
        let pending: HashSet<String> = entry.tool_calls.iter().map(|tc| tc.id.clone()).collect();

        // Walk forward to find which tool_call_ids already have responses.
        let mut matched: HashSet<String> = HashSet::new();
        let mut j = i + 1;
        while j < entries.len() {
            let next = &entries[j];
            if next.entry_type == ENTRY_TYPE_TOOL && pending.contains(&next.tool_call_id) {
                matched.insert(next.tool_call_id.clone());
            }
            if ends_tool_window(&next.entry_type) {
                break;
            }
            j += 1;
        }

        let missing: Vec<_> = pending.difference(&matched).cloned().collect();
        if !missing.is_empty() {
            let placeholders: Vec<SessionEntry> = entry
                .tool_calls
                .iter()
                .filter(|tc| missing.contains(&tc.id))
                .map(|tc| {
                    // "Unknown", not "not executed": the process died between
                    // the call and its result, so nobody knows whether the tool
                    // ran.
                    let placeholder = interrupted_tool_placeholder(&tc.function.name);
                    let mut meta = serde_json::Map::new();
                    // The invented ID above never reaches the journal, so it
                    // cannot be a checkpoint boundary. The range this
                    // message belongs to is the assistant entry that issued
                    // the call, which recovery keeps it adjacent to.
                    meta.insert(
                        crate::types::AgentMessage::JOURNAL_BOUNDARY_ID_KEY.into(),
                        serde_json::json!(entry.id),
                    );
                    // The lost result belongs to the run that issued the call.
                    // Carrying its id lets the display projection and readers
                    // attribute the run outcome to this synthetic row too.
                    if let Some(run_id) = entry
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get("run_id"))
                        .and_then(|id| id.as_str())
                        .filter(|id| !id.is_empty())
                    {
                        meta.insert("run_id".into(), serde_json::json!(run_id));
                    }
                    SessionEntry {
                        id: format!("missing-tool:{}:{}", entry.id, tc.id),
                        entry_type: ENTRY_TYPE_TOOL.to_string(),
                        role: "tool".to_string(),
                        content: Some(serde_json::Value::String(placeholder)),
                        tool_calls: vec![],
                        timestamp: entry.timestamp,
                        tool_call_id: tc.id.clone(),
                        name: tc.function.name.clone(),
                        tool_args: String::new(),
                        thinking: String::new(),
                        meta: Some(serde_json::Value::Object(meta)),
                    }
                })
                .collect();
            // Insert right after the assistant (i + 1).
            repairs.push((i + 1, placeholders));
            // Skip past what we already scanned.
            i = j;
            continue;
        }
        i += 1;
    }

    if repairs.is_empty() {
        return moved;
    }

    // Apply insertions in reverse index order to keep positions valid.
    repairs.sort_unstable_by_key(|b| std::cmp::Reverse(b.0));
    for (idx, placeholders) in repairs {
        for placeholder in placeholders.into_iter().rev() {
            entries.insert(idx, placeholder);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_text_starts_with_non_textual_content_is_false() {
        let entry = SessionEntry::new_user("user", serde_json::json!(42));
        assert!(!entry_text_starts_with(&entry, "4"));
    }

    #[test]
    fn repair_dangling_tool_calls_empty_entries_is_noop() {
        assert!(!repair_dangling_tool_calls(&mut Vec::new()));
    }

    /// The placeholder exists only in memory and its ID is invented, so the
    /// compactor must not treat that ID as a journal range boundary. It names
    /// the entry that issued the call instead, which is also what the projection
    /// hands to compaction.
    #[test]
    fn a_recovered_placeholder_names_the_entry_that_issued_its_call() {
        use crate::types::{ToolCall, ToolCallFn};
        let mut assistant = SessionEntry::new_assistant(serde_json::json!("reading"), Vec::new());
        assistant.id = "assistant-1".into();
        assistant.tool_calls = vec![ToolCall {
            id: "call-1".into(),
            call_type: "function".into(),
            function: ToolCallFn {
                name: "read".into(),
                arguments: serde_json::json!({}),
            },
        }];
        let mut entries = vec![assistant];
        assert!(repair_dangling_tool_calls(&mut entries));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].id, "missing-tool:assistant-1:call-1");
        assert_eq!(
            entries[1]
                .meta
                .as_ref()
                .and_then(|meta| meta.get(crate::types::AgentMessage::JOURNAL_BOUNDARY_ID_KEY))
                .and_then(serde_json::Value::as_str),
            Some("assistant-1")
        );
        let messages = crate::session::entries_to_agent_messages(&entries, false);
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[1].journal_entry_id(),
            Some("missing-tool:assistant-1:call-1")
        );
        assert_eq!(
            messages[1].journal_boundary_entry_id(),
            Some("assistant-1"),
            "compaction boundaries must remain journal identities"
        );
    }

    #[test]
    fn a_recovered_placeholder_carries_the_run_that_issued_its_call() {
        use crate::types::{ToolCall, ToolCallFn};
        let mut assistant = SessionEntry::new_assistant(serde_json::json!("reading"), Vec::new());
        assistant.id = "assistant-1".into();
        assistant.meta = Some(serde_json::json!({"run_id": "run-1"}));
        assistant.tool_calls = vec![ToolCall {
            id: "call-1".into(),
            call_type: "function".into(),
            function: ToolCallFn {
                name: "read".into(),
                arguments: serde_json::json!({}),
            },
        }];
        // The run outcome and the placeholder share one projection: the lost
        // result must read as the interrupted run it belonged to.
        let mut entries = vec![
            assistant,
            SessionEntry::run_terminal("run-1", "incomplete", 0, 0, None),
        ];
        assert!(repair_dangling_tool_calls(&mut entries));
        let placeholder = entries
            .iter()
            .find(|entry| entry.id == "missing-tool:assistant-1:call-1")
            .expect("placeholder inserted");
        assert_eq!(
            placeholder
                .meta
                .as_ref()
                .and_then(|meta| meta.get("run_id"))
                .and_then(serde_json::Value::as_str),
            Some("run-1")
        );
        let projected = crate::session::history::project_entries(&entries);
        let row = projected
            .iter()
            .find(|row| row["id"] == "missing-tool:assistant-1:call-1")
            .expect("placeholder projected");
        assert_eq!(row["run"]["status"], "interrupted");
    }
}

/// Healing paths that only a half-written journal produces: a placeholder that
/// a later real result supersedes, and a call whose id is missing so it can
/// never claim somebody else's result.
#[cfg(test)]
mod dedupe_and_orphan_paths {
    use super::*;
    use crate::types::{ToolCall, ToolCallFn};

    #[test]
    fn a_real_result_replaces_the_placeholder_for_its_call() {
        let placeholder_text = format!("{TOOL_LOST_PLACEHOLDER_PREFIX} synthetic]");
        let mut placeholder = SessionEntry::new_tool("call", &placeholder_text);
        placeholder.id = "placeholder".into();
        let mut real = SessionEntry::new_tool("call", "real result");
        real.id = "real".into();
        let mut entries = vec![placeholder, real];
        assert!(dedupe_tool_entries(&mut entries));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "real");
        assert!(!dedupe_tool_entries(&mut entries), "second pass is a no-op");
    }

    #[test]
    fn a_call_without_an_id_never_claims_a_later_result() {
        let mut assistant = SessionEntry::new_assistant(serde_json::json!("answer"), Vec::new());
        assistant.id = "assistant".into();
        assistant.tool_calls = vec![ToolCall {
            id: String::new(),
            call_type: "function".into(),
            function: ToolCallFn {
                name: "read".into(),
                arguments: serde_json::json!({}),
            },
        }];
        let user = SessionEntry::new_user("user", serde_json::json!("next question"));
        let boundary_id = user.id.clone();
        let mut late = SessionEntry::new_tool("", "late result");
        late.id = "orphan".into();
        let mut entries = vec![assistant, user, late];
        repair_dangling_tool_calls(&mut entries);
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.clone()).collect();
        let boundary = ids
            .iter()
            .position(|id| *id == boundary_id)
            .expect("the user boundary survives the repair");
        let orphan = ids
            .iter()
            .position(|id| id == "orphan")
            .expect("the late result stays in the journal");
        // The id-less call cannot match the later result, so that result stays
        // behind the user boundary instead of being pulled forward.
        assert!(orphan > boundary, "{ids:?}");
    }
}
