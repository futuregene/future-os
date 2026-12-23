//! Shared display projection for full exports and indexed history pages.
use crate::session::SessionEntry;

pub(crate) fn project_entries(entries: &[SessionEntry]) -> Vec<serde_json::Value> {
    // SQLite retains one current metadata record. Accept in-memory snapshots
    // as well, projecting only their final metadata state.
    let authoritative_info = entries
        .iter()
        .rev()
        .find(|e| e.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO)
        .and_then(|e| e.content.clone());
    let mut emitted_session_info = false;
    use future_rpc::message::{MessageRun, MessageUsage};
    let mut final_assistants = std::collections::HashMap::new();
    for entry in entries
        .iter()
        .filter(|entry| entry.entry_type == "assistant")
    {
        if let Some(run) = entry
            .meta
            .as_ref()
            .and_then(|meta| meta.get("run_id"))
            .and_then(|id| id.as_str())
        {
            final_assistants.insert(run.to_owned(), entry.id.clone());
        }
    }
    let mut run_stats: std::collections::HashMap<String, MessageUsage> =
        std::collections::HashMap::new();
    let mut run_outcomes: std::collections::HashMap<String, MessageRun> =
        std::collections::HashMap::new();
    for marker in entries
        .iter()
        .filter(|entry| entry.entry_type == "run_terminal")
    {
        let Some(content) = marker.content.as_ref() else {
            continue;
        };
        let Some(run_id) = content["run_id"].as_str() else {
            continue;
        };
        let status = content["state"].as_str().map(|status| {
            match status {
                "error" => "failed",
                "incomplete" | "interrupted_by_restart" => "interrupted",
                // A prompt deleted from the send queue before it ever ran: nothing
                // was sent, so there is no reply to report as stopped or failed.
                // `withdrawn` is the state a client drops instead of drawing a
                // stopped-reply divider with a 0s footer under it.
                "cancelled_before_start" => "withdrawn",
                // Sessions written before that state existed recorded the same
                // situation as a plain cancellation: no tokens, no duration, and
                // the queue's own sentence as the error. Recognising the shape is
                // what fixes an already-recorded withdrawal, so the fix reaches
                // conversations that already hold one rather than only new ones.
                "cancelled"
                    if content["run_duration_ms"].as_i64().unwrap_or(0) == 0
                        && content["run_tokens"].as_i64().unwrap_or(0) == 0
                        && content["error"].as_str()
                            == Some("Queued run cancelled before execution.") =>
                {
                    "withdrawn"
                }
                other => other,
            }
            .to_owned()
        });
        run_outcomes.insert(
            run_id.to_owned(),
            MessageRun {
                status,
                error: content["error"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                duration_ms: content["run_duration_ms"].as_i64(),
            },
        );
        if let Some(assistant) = final_assistants.get(run_id) {
            run_stats.insert(
                assistant.clone(),
                MessageUsage {
                    input_tokens: content["input_tokens"].as_i64(),
                    output_tokens: content["run_tokens"].as_i64(),
                    reasoning_tokens: content["reasoning_tokens"].as_i64(),
                    cache_read_tokens: content["cache_read_tokens"].as_i64(),
                    cache_write_tokens: content["cache_write_tokens"].as_i64(),
                },
            );
        }
    }
    entries
        .iter()
        .filter(|e| {
            if !matches!(
                e.entry_type.as_str(),
                "user" | "assistant" | "tool" | "session_info" | "compaction"
            ) {
                return false;
            }
            // Keep only the first session_info slot; its content is
            // replaced with the authoritative (last) snapshot below, and
            // the stale later snapshots are dropped.
            if e.entry_type == crate::session::ENTRY_TYPE_SESSION_INFO {
                if emitted_session_info {
                    return false;
                }
                emitted_session_info = true;
            }
            true
        })
        .map(|e| {
            use crate::rpc::payloads::SessionEntryPayload;
            use future_rpc::message::MessageBlock;
            let mut metadata = e.meta.clone();
            if let Some(facts) = metadata
                .as_mut()
                .and_then(|meta| meta.get_mut("shell_result"))
            {
                future_rpc::shell_result::strip_legacy_command(facts);
            }
            let run_id = metadata
                .as_mut()
                .and_then(serde_json::Value::as_object_mut)
                .and_then(|meta| meta.remove("run_id"))
                .and_then(|id| id.as_str().filter(|id| !id.is_empty()).map(str::to_owned));
            let outcome = run_id.as_ref().and_then(|id| run_outcomes.get(id));
            let stats = run_stats.get(&e.id);
            let blocks = if matches!(e.entry_type.as_str(), "user" | "assistant" | "tool") {
                // Persisted canonical blocks already contain ordered reasoning,
                // calls and results. Borrow them directly rather than serializing
                // the complete entry, copying its bodies and parsing it again.
                if let Some(blocks) = e
                    .content
                    .as_ref()
                    .and_then(serde_json::Value::as_array)
                    .filter(|blocks| {
                        (e.thinking.is_empty() || blocks.iter().any(|b| b["type"] == "reasoning"))
                            && (e.tool_calls.is_empty()
                                || blocks.iter().any(|b| b["type"] == "tool_call"))
                            && (e.entry_type != "tool"
                                || blocks.iter().any(|b| b["type"] == "tool_result"))
                    })
                {
                    blocks.iter().map(MessageBlock::from_model).collect()
                } else {
                    let raw: serde_json::Value = serde_json::from_str(
                        &crate::session::Manager::serialize_entry(e).expect("serializable entry"),
                    )
                    .expect("serialized entry");
                    raw["content"]
                        .as_array()
                        .map(|blocks| blocks.iter().map(MessageBlock::from_model).collect())
                        .unwrap_or_default()
                }
            } else {
                Vec::new()
            };
            let payload = SessionEntryPayload {
                id: e.id.clone(),
                kind: e.entry_type.clone(),
                role: e.role.clone(),
                created_at_ms: e.timestamp.timestamp_millis(),
                run_id,
                blocks,
                metadata: metadata.filter(|value| !metadata_is_redundant(value)),
                usage: stats.cloned(),
                run: outcome.cloned(),
                session: (e.entry_type == "session_info")
                    .then(|| {
                        authoritative_info
                            .as_ref()
                            .map(future_rpc::message::session_metadata)
                    })
                    .flatten(),
                checkpoint: (e.entry_type == "compaction")
                    .then(|| {
                        e.content
                            .as_ref()
                            .map(future_rpc::message::checkpoint_metadata)
                    })
                    .flatten(),
            };
            serde_json::to_value(payload).expect("serializable history payload")
        })
        .collect()
}

/// Whether an entry's projected `metadata` carries nothing a client can use, so
/// the payload can omit it entirely.
///
/// The value here is `SessionEntry.meta` — the entry's own metadata object, with
/// `run_id` already hoisted into the payload's own field — not the raw
/// `entries.metadata_json` column, whose `{"meta":…,"timestamp":…}` wrapper is
/// loader plumbing that never reaches the wire. Measured on a 6,300-entry real
/// page: 6,292 entries carry exactly `{}` and one carries `{"attachments":…}`.
///
/// So the only redundant shape is the empty object, and ~57 bytes per entry of
/// DB-side wrapper is already projected away upstream. Dropping the empty object
/// saves its 14 bytes on the wire; anything non-empty is kept verbatim, because
/// `attachments` lives here and *is* rendered (the phone shows the attached
/// images and files).
fn metadata_is_redundant(metadata: &serde_json::Value) -> bool {
    matches!(metadata.as_object(), Some(object) if object.is_empty())
}

#[cfg(test)]
mod metadata_tests {
    use super::metadata_is_redundant;
    use serde_json::json;

    /// The measured shape of almost every entry: `e.meta` minus the hoisted
    /// `run_id`, which leaves an object with nothing in it.
    #[test]
    fn the_empty_object_is_redundant() {
        assert!(metadata_is_redundant(&json!({})));
    }

    /// The one that must never regress: attached images/files are rendered on
    /// the phone, and losing them would be silent (the bubble simply shows no
    /// image).
    #[test]
    fn attachments_always_survive() {
        assert!(!metadata_is_redundant(&json!({
            "attachments": [{"path": "/tmp/a.png", "kind": "image"}]
        })));
        // Even an empty attachment list is a deliberate value, not absence.
        assert!(!metadata_is_redundant(&json!({"attachments": []})));
    }

    /// Fail closed: an unrecognized key keeps the whole object rather than being
    /// dropped by a rule written before that key existed, and a non-object
    /// metadata value is passed through untouched.
    #[test]
    fn unknown_keys_and_shapes_are_kept() {
        assert!(!metadata_is_redundant(&json!({"future_key": 1})));
        assert!(!metadata_is_redundant(&json!({"nested": {}})));
        assert!(!metadata_is_redundant(&json!("text")));
        assert!(!metadata_is_redundant(&json!(null)));
        assert!(!metadata_is_redundant(&json!([1, 2])));
        assert!(!metadata_is_redundant(&json!(0)));
    }
}

/// A terminal marker that cannot be attributed to a run (no content, or no
/// `run_id`) must leave the run's usage unclaimed, and only the authoritative
/// `session_info` snapshot is projected.
#[cfg(test)]
mod projection_guards {
    use super::*;
    use crate::session::SessionEntry;

    /// A prompt deleted from the send queue never ran, so its terminal state must
    /// not reach a client as a stopped reply. Both spellings are covered: the state
    /// this situation records now, and the plain cancellation that sessions written
    /// before it carry — the latter has to be recognised by its shape (no tokens, no
    /// duration, the queue's own sentence), or an already-recorded withdrawal keeps
    /// drawing a "you stopped this response" divider under a message that was never
    /// sent.
    #[test]
    fn a_prompt_withdrawn_from_the_queue_reads_as_withdrawn_not_stopped() {
        // The outcome attaches to the run's entries, so the marker travels with the
        // prompt it settles — that is the shape a session holds.
        let run_of = |terminal: SessionEntry| {
            let user = SessionEntry {
                meta: Some(serde_json::json!({"run_id": "r"})),
                ..SessionEntry::new_user("user", serde_json::json!("hello"))
            };
            let projected = project_entries(&[user, terminal]);
            projected
                .iter()
                .find_map(|row| row.get("run").cloned())
                .and_then(|run| run["status"].as_str().map(str::to_owned))
        };

        assert_eq!(
            run_of(SessionEntry::run_terminal(
                "r",
                "cancelled_before_start",
                0,
                0,
                Some("Queued run cancelled before execution.")
            )),
            Some("withdrawn".to_string())
        );
        assert_eq!(
            run_of(SessionEntry::run_terminal(
                "r",
                "cancelled",
                0,
                0,
                Some("Queued run cancelled before execution.")
            )),
            Some("withdrawn".to_string()),
            "the shape a session written before that state uses"
        );

        // A reply the reader really did stop keeps saying so: it ran, so it has a
        // duration even when it produced no text.
        assert_eq!(
            run_of(SessionEntry::run_terminal("r", "cancelled", 0, 4200, None)),
            Some("cancelled".to_string()),
            "a stopped reply that ran is not a withdrawal"
        );
    }

    #[test]
    fn unusable_terminal_markers_change_nothing_and_stale_metadata_is_dropped() {
        let assistant = SessionEntry::new_assistant(serde_json::json!("answer"), Vec::new());
        let baseline = project_entries(std::slice::from_ref(&assistant));

        // No content at all, and content without a run id: neither can be
        // attributed, so the projection is identical to having no marker.
        let without_content = SessionEntry {
            content: None,
            ..SessionEntry::run_terminal("r", "completed", 7, 9, None)
        };
        let without_run_id = SessionEntry {
            content: Some(serde_json::json!({"state":"completed","run_tokens":7})),
            ..SessionEntry::run_terminal("r", "completed", 7, 9, None)
        };
        let with_markers = project_entries(&[assistant, without_content, without_run_id]);
        assert_eq!(baseline, with_markers);

        // Only the first session_info slot survives, carrying the last snapshot.
        let old = SessionEntry::session_info(
            serde_json::json!({"session_name":"old"}),
            "mock".into(),
            String::new(),
        );
        let new = SessionEntry::session_info(
            serde_json::json!({"session_name":"new"}),
            "mock".into(),
            String::new(),
        );
        let projected = project_entries(&[old, new]);
        assert_eq!(projected.len(), 1);
        let session = projected[0]["session"].to_string();
        assert!(session.contains("new"), "{session}");
        assert!(!session.contains("old"), "{session}");
    }
}
