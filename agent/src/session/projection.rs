//! Mappings between persisted `SessionEntry`s and the in-memory LLM message
//! types (`AgentMessage` / `Message`), plus `truncate_visible`.

use super::entry::{
    SessionEntry, ENTRY_TYPE_ASSISTANT, ENTRY_TYPE_SYSTEM, ENTRY_TYPE_TOOL, ENTRY_TYPE_USER,
};
use crate::types::{Message, ToolCall};
use crate::utils::generate_entry_id;
use chrono::Local;

/// Rebuild in-memory messages from persisted entries when a session is loaded
/// (new_session restore / fork). `supports` gates path-based media hydration.
/// New media attachments carry their admission decision and any accepted
/// blocks; only legacy path-backed media are read from the filesystem.
/// `bool` converts to image-only, keeping older callers/tests unchanged.
pub fn entries_to_agent_messages(
    entries: &[SessionEntry],
    supports: impl Into<crate::types::InputModalities>,
) -> Vec<crate::types::AgentMessage> {
    use crate::types::{AgentToolCall, ContentBlock};
    let supports = supports.into();
    let mut msgs = vec![];
    for entry in entries {
        let role = match entry.entry_type.as_str() {
            "user" | "system" | "assistant" | "tool" => entry.entry_type.clone(),
            _ => continue,
        };

        let mut content: Vec<ContentBlock> = match &entry.content {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|value| {
                    let block = serde_json::from_value::<ContentBlock>(value.clone()).ok()?;
                    match &block {
                        ContentBlock::Image { image_url } => {
                            // Preserve an on-disk base64 image_url (channels/TUI); a
                            // stripped/empty one (GUI) is skipped — rebuilt from meta.
                            image_url
                                .url
                                .as_ref()
                                .is_some_and(|url| !url.is_empty())
                                .then_some(block)
                        }
                        ContentBlock::Audio { audio_url } => (audio_url.url.is_some()
                            || audio_url.file_id.is_some())
                        .then_some(block),
                        ContentBlock::Video { video_url } => (video_url.url.is_some()
                            || video_url.file_id.is_some())
                        .then_some(block),
                        _ => Some(block),
                    }
                })
                .collect(),
            Some(serde_json::Value::String(s)) => {
                vec![ContentBlock::Text { text: s.clone() }]
            }
            _ => vec![],
        };

        // Only legacy attachments can be hydrated from mutable paths.
        let frozen_av = entry
            .meta
            .as_ref()
            .is_some_and(|m| m.get(crate::types::AgentMessage::FROZEN_AV_KEY).is_some());
        if supports.image || supports.audio || supports.video {
            if let Some(atts) = entry
                .meta
                .as_ref()
                .and_then(|m| m.get("attachments"))
                .and_then(|a| a.as_array())
            {
                for att in atts {
                    let raw_kind = att.get("kind").and_then(|k| k.as_str()).unwrap_or("file");
                    let Some(path) = att.get("path").and_then(|p| p.as_str()) else {
                        continue;
                    };
                    let kind = crate::utils::attachment_media_kind(raw_kind, path);
                    match kind {
                        "image"
                            if supports.image
                                && !entry.meta.as_ref().is_some_and(|m| {
                                    m[crate::types::AgentMessage::FROZEN_IMAGES_KEY] == true
                                }) =>
                        {
                            if let Some(url) =
                                crate::utils::attachment_image_url(path, supports.original_image)
                            {
                                content.push(ContentBlock::image(url));
                            }
                        }
                        "audio" if supports.audio && !frozen_av => {
                            if let Some(url) = crate::utils::audio_data_url_for_model(path) {
                                content.push(ContentBlock::audio(url));
                            }
                        }
                        "video" if supports.video && !frozen_av => {
                            if let Some(url) = crate::utils::video_data_url_for_model(path) {
                                content.push(ContentBlock::video(url));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let legacy_tool_calls: Vec<AgentToolCall> = entry
            .tool_calls
            .iter()
            .map(|tc| AgentToolCall {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                args: tc.function.arguments.clone(),
                provider_metadata: Default::default(),
            })
            .collect();

        if !entry.thinking.is_empty()
            && !content
                .iter()
                .any(|block| matches!(block, ContentBlock::Reasoning { .. }))
        {
            content.insert(
                0,
                ContentBlock::reasoning(entry.thinking.clone(), Default::default()),
            );
        }
        if !content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolCall { .. }))
        {
            content.extend(legacy_tool_calls.iter().map(|call| {
                ContentBlock::tool_call(
                    call.id.clone(),
                    call.name.clone(),
                    call.args.clone(),
                    call.provider_metadata.clone(),
                )
            }));
        }
        if role == "tool"
            && !content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
        {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("");
            content.retain(|block| !matches!(block, ContentBlock::Text { .. }));
            content.push(ContentBlock::tool_result(
                entry.tool_call_id.clone(),
                text,
                false,
            ));
        }
        if entry
            .meta
            .as_ref()
            .is_some_and(|meta| meta["recovered_partial"] == true)
        {
            for block in &mut content {
                if let ContentBlock::Reasoning {
                    text,
                    provider_metadata,
                } = block
                {
                    if provider_metadata.is_empty() {
                        *block = ContentBlock::text(format!(
                            "[Reasoning interrupted by agent restart]\n{text}"
                        ));
                    }
                }
            }
        }
        let mut metadata = entry.meta.as_ref().and_then(|m| m.as_object().cloned());
        metadata.get_or_insert_with(serde_json::Map::new).insert(
            crate::types::AgentMessage::JOURNAL_ENTRY_ID_KEY.to_string(),
            serde_json::Value::String(entry.id.clone()),
        );
        msgs.push(crate::types::AgentMessage {
            role,
            content,
            name: entry.name.clone(),
            tool_args: entry.tool_args.clone(),
            metadata,
        });
    }
    msgs
}

/// Build context messages from session entries (matching Go BuildContext)
pub fn build_context(entries: &[SessionEntry]) -> Vec<Message> {
    let mut msgs = vec![];
    for entry in entries {
        let role = match entry.entry_type.as_str() {
            "user" | "system" => entry.entry_type.clone(),
            "assistant" => "assistant".to_string(),
            "tool" => "tool".to_string(),
            _ => continue,
        };

        let content = entry.content.clone().unwrap_or(serde_json::Value::Null);
        let tool_calls: Vec<ToolCall> = entry.tool_calls.clone();
        msgs.push(Message {
            role,
            content: Some(content),
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            tool_call_id: entry.tool_call_id.clone(),
            name: String::new(),
            tool_args: String::new(),
            reasoning_content: entry.thinking.clone(),
        });
    }
    msgs
}

/// Convert AgentMessage back to SessionEntry for persistence
pub fn agent_message_to_entry(msg: &crate::types::AgentMessage) -> SessionEntry {
    let entry_type = match msg.role.as_str() {
        "user" => ENTRY_TYPE_USER,
        "assistant" => ENTRY_TYPE_ASSISTANT,
        "tool" => ENTRY_TYPE_TOOL,
        "system" => ENTRY_TYPE_SYSTEM,
        _ => ENTRY_TYPE_USER,
    };

    // Only strip legacy path-backed media. Frozen blocks belong to this
    // entry and use its content-store lifecycle.
    let frozen_av = msg
        .metadata
        .as_ref()
        .is_some_and(|m| m.contains_key(crate::types::AgentMessage::FROZEN_AV_KEY));
    let frozen = msg
        .metadata
        .as_ref()
        .is_some_and(|m| m.contains_key(crate::types::AgentMessage::FROZEN_IMAGES_KEY));
    let (strip_image_blocks, strip_audio_blocks, strip_video_blocks) = msg
        .metadata
        .as_ref()
        .and_then(|m| m.get("attachments"))
        .and_then(|a| a.as_array())
        .map(|arr| {
            let mut image = false;
            let mut audio = false;
            let mut video = false;
            for att in arr {
                let kind = att.get("kind").and_then(|k| k.as_str()).unwrap_or("file");
                let path = att.get("path").and_then(|p| p.as_str()).unwrap_or("");
                match crate::utils::attachment_media_kind(kind, path) {
                    "image" => image = !frozen,
                    "audio" => audio = !frozen_av,
                    "video" => video = !frozen_av,
                    _ => {}
                }
            }
            (image, audio, video)
        })
        .unwrap_or((false, false, false));
    let content_blocks: Vec<serde_json::Value> = msg
        .content
        .iter()
        .map(|b| serde_json::to_value(b).unwrap_or(serde_json::Value::Null))
        .filter(|v| {
            let block_type = v.get("type").and_then(|t| t.as_str());
            !((strip_image_blocks && block_type == Some("image_url"))
                || (strip_audio_blocks && block_type == Some("audio_url"))
                || (strip_video_blocks && block_type == Some("video_url")))
        })
        .collect();
    let content = if content_blocks.is_empty() {
        None
    } else {
        Some(serde_json::Value::Array(content_blocks))
    };

    let tool_calls: Vec<crate::types::ToolCall> = msg
        .tool_calls()
        .into_iter()
        .map(|tc| crate::types::ToolCall {
            id: tc.id,
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: tc.name,
                arguments: tc.args,
            },
        })
        .collect();

    let mut persisted_metadata = msg.metadata.clone().unwrap_or_default();
    persisted_metadata.remove(crate::types::AgentMessage::JOURNAL_ENTRY_ID_KEY);
    persisted_metadata.remove(crate::types::AgentMessage::JOURNAL_BOUNDARY_ID_KEY);

    SessionEntry {
        id: msg
            .journal_entry_id()
            .map(str::to_owned)
            .unwrap_or_else(generate_entry_id),
        entry_type: entry_type.to_string(),
        role: msg.role.clone(),
        content,
        tool_calls,
        timestamp: Local::now(),
        tool_call_id: msg.tool_call_id(),
        name: msg.name.clone(),
        tool_args: msg.tool_args.clone(),
        thinking: msg.reasoning_text(),
        // Populated at the save site (session_prompt.rs): only the final
        // assistant entry of a run gets a non-zero value, and prior entries'
        // values are preserved from the previously-saved session.
        // Carry structured metadata (e.g. user attachments) into the JSONL so it
        // survives reload; the reverse mapping restores it in
        // entries_to_agent_messages.
        meta: (!persisted_metadata.is_empty())
            .then(|| serde_json::Value::Object(persisted_metadata)),
    }
}

/// Canonical non-streamed entries do not repeat derived thinking/tool fields.
/// Their ordered content is serialized once; readers restore legacy projections.
pub(crate) fn agent_message_to_compact_entry(msg: &crate::types::AgentMessage) -> SessionEntry {
    let mut metadata = msg.metadata.clone().unwrap_or_default();
    for key in [
        crate::types::AgentMessage::JOURNAL_ENTRY_ID_KEY,
        crate::types::AgentMessage::STREAM_BLOCKS_KEY,
        crate::types::AgentMessage::STREAM_EPOCH_KEY,
    ] {
        metadata.remove(key);
    }
    SessionEntry {
        id: msg
            .journal_entry_id()
            .map(str::to_owned)
            .unwrap_or_else(generate_entry_id),
        entry_type: msg.role.clone(),
        role: msg.role.clone(),
        content: Some(serde_json::Value::Array(
            msg.content
                .iter()
                .map(|block| serde_json::to_value(block).expect("content block serializes"))
                .collect(),
        )),
        tool_calls: Vec::new(),
        timestamp: Local::now(),
        tool_call_id: String::new(),
        name: msg.name.clone(),
        tool_args: String::new(),
        thinking: String::new(),
        meta: (!metadata.is_empty()).then_some(serde_json::Value::Object(metadata)),
    }
}

pub(crate) fn hydrate_entry_projections(entry: &mut SessionEntry) {
    let Some(serde_json::Value::Array(values)) = entry.content.as_ref() else {
        return;
    };
    let blocks: Vec<crate::types::ContentBlock> = values
        .iter()
        .filter_map(|value| serde_json::from_value(value.clone()).ok())
        .collect();
    if entry.thinking.is_empty() {
        entry.thinking = blocks
            .iter()
            .filter_map(|block| match block {
                crate::types::ContentBlock::Reasoning { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
    }
    if entry.tool_calls.is_empty() {
        entry.tool_calls = blocks
            .iter()
            .filter_map(|block| match block {
                crate::types::ContentBlock::ToolCall { id, name, args, .. } => {
                    Some(crate::types::ToolCall {
                        id: id.clone(),
                        call_type: "function".into(),
                        function: crate::types::ToolCallFn {
                            name: name.clone(),
                            arguments: args.clone(),
                        },
                    })
                }
                _ => None,
            })
            .collect();
    }
    if entry.tool_call_id.is_empty() {
        if let Some(id) = blocks.iter().find_map(|block| match block {
            crate::types::ContentBlock::ToolResult { tool_call_id, .. } => {
                Some(tool_call_id.clone())
            }
            _ => None,
        }) {
            entry.tool_call_id = id;
        }
    }
}

/// The name an unnamed session takes from its first user message: the message's
/// plain text (a markdown link never leaks into a title — see
/// [`future_rpc::title::plain_title_text`]), trimmed to the ~40 visible columns
/// the session list previews.
pub fn first_message_title(text: &str) -> String {
    super::title_preview::from_str(text)
}

/// Truncate a string to max_vis visible columns using Unicode scalar widths.
/// This is an approximate preview, not a grapheme-aware terminal layout engine.
pub fn truncate_visible(s: &str, max_vis: usize) -> String {
    let mut vis: usize = 0;
    let mut result = String::with_capacity(s.len());
    for ch in s.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if vis + w > max_vis {
            break;
        }
        vis += w;
        result.push(ch);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::entry::ENTRY_TYPE_COMPACTION;
    use crate::session::run_journal::RUN_STATE_COMPLETED;

    // ─── first_message_title ────────────────────────────────────────────────

    /// The fallback name is a title, not markdown: a first message that opens
    /// with a reference to another conversation must not name this session
    /// after that one, brackets and URL included.
    #[test]
    fn first_message_title_drops_a_leading_conversation_reference() {
        let message = "[手机截图镜像修复](futureos://session/20261016-142101-2a944dead697482d8a6adad9942fe403) 这个会话在流式回复中";
        assert_eq!(first_message_title(message), "这个会话在流式回复中");

        // The reported shape: with the link counted first, the preview held
        // nothing but the link and the reader never saw the topic.
        let long = format!("{message}，但是在移动端标题右侧没有打圈");
        let title = first_message_title(&long);
        assert!(title.starts_with("这个会话在流式回复中"), "{title}");
        assert!(!title.contains("futureos"), "{title}");
    }

    #[test]
    fn first_message_title_keeps_an_ordinary_first_message() {
        assert_eq!(
            first_message_title("  fix the login bug  "),
            "fix the login bug"
        );
        assert_eq!(
            first_message_title(&"话".repeat(100)).chars().count(),
            20,
            "40 visible columns of CJK is 20 characters"
        );
    }

    // ─── truncate_visible ───────────────────────────────────────────────────

    #[test]
    fn truncate_visible_handles_emoji_and_halfwidth_katakana() {
        assert_eq!(truncate_visible("✅✅✅", 4), "✅✅");
        assert_eq!(truncate_visible("a🚀b", 3), "a🚀");
        assert_eq!(truncate_visible("ﾊﾝｶｸ", 4), "ﾊﾝｶｸ");
    }

    #[test]
    fn truncate_visible_ascii() {
        assert_eq!(truncate_visible("hello world", 5), "hello");
    }

    #[test]
    fn truncate_visible_cjk() {
        assert_eq!(truncate_visible("你好世界", 4), "你好");
    }

    #[test]
    fn truncate_visible_mixed() {
        assert_eq!(truncate_visible("ab你好cd", 4), "ab你");
    }

    #[test]
    fn truncate_visible_emoji() {
        assert_eq!(truncate_visible("a🦀b", 3), "a🦀");
    }

    #[test]
    fn truncate_visible_exact_fit() {
        assert_eq!(truncate_visible("hello", 5), "hello");
    }

    #[test]
    fn truncate_visible_zero() {
        assert_eq!(truncate_visible("hello", 0), "");
    }

    #[test]
    fn truncate_visible_empty_string() {
        assert_eq!(truncate_visible("", 10), "");
    }

    #[test]
    fn truncate_visible_cjk_never_splits() {
        // "中" is 2 cols. 3 cols budget → only "中" fits
        assert_eq!(truncate_visible("中文中文", 3), "中");
    }

    // ─── build_context ──────────────────────────────────────────────────────

    #[test]
    fn build_context_from_entries() {
        let entries = vec![
            SessionEntry::new_user("user", serde_json::json!("hello")),
            SessionEntry::new_assistant(serde_json::json!("hi"), vec![]),
            SessionEntry::new_tool("c1", "output"),
        ];
        let msgs = build_context(&entries);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[2].role, "tool");
        assert_eq!(msgs[2].tool_call_id, "c1");
    }

    #[test]
    fn build_context_skips_non_message_types() {
        let mut compaction = SessionEntry::new_user("user", serde_json::json!("x"));
        compaction.entry_type = ENTRY_TYPE_COMPACTION.to_string();
        let entries = vec![
            SessionEntry::new_user("user", serde_json::json!("hello")),
            compaction,
        ];
        let msgs = build_context(&entries);
        assert_eq!(msgs.len(), 1); // compaction skipped
    }

    #[test]
    fn build_context_preserves_thinking() {
        let mut e = SessionEntry::new_assistant(serde_json::json!("answer"), vec![]);
        e.thinking = "let me think...".to_string();
        let msgs = build_context(&[e]);
        assert_eq!(msgs[0].reasoning_content, "let me think...");
    }

    #[test]
    fn build_context_empty_entries() {
        let msgs = build_context(&[]);
        assert!(msgs.is_empty());
    }

    // ─── agent_message_to_entry ─────────────────────────────────────────────

    #[test]
    fn agent_message_to_entry_user() {
        let msg = crate::types::AgentMessage {
            role: "user".to_string(),
            content: vec![crate::types::ContentBlock::text("hello")],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert_eq!(entry.entry_type, ENTRY_TYPE_USER);
        assert_eq!(entry.role, "user");
    }

    #[test]
    fn agent_message_to_entry_assistant_with_tool_calls() {
        let msg = crate::types::AgentMessage {
            role: "assistant".to_string(),
            content: vec![
                crate::types::ContentBlock::text("answer"),
                crate::types::ContentBlock::tool_call(
                    "c1",
                    "shell",
                    serde_json::json!({"cmd": "ls"}),
                    Default::default(),
                ),
            ],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert_eq!(entry.entry_type, ENTRY_TYPE_ASSISTANT);
        assert_eq!(entry.tool_calls.len(), 1);
        assert_eq!(entry.tool_calls[0].function.name, "shell");
    }

    #[test]
    fn agent_message_to_entry_tool() {
        let msg = crate::types::AgentMessage {
            role: "tool".to_string(),
            content: vec![crate::types::ContentBlock::tool_result(
                "c1", "result", false,
            )],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert_eq!(entry.entry_type, ENTRY_TYPE_TOOL);
        assert_eq!(entry.tool_call_id, "c1");
    }

    #[test]
    fn agent_message_to_entry_preserves_thinking() {
        let msg = crate::types::AgentMessage {
            role: "assistant".to_string(),
            content: vec![
                crate::types::ContentBlock::text("answer"),
                crate::types::ContentBlock::reasoning("reasoning here", Default::default()),
            ],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert_eq!(entry.thinking, "reasoning here");
    }

    #[test]
    fn agent_message_to_entry_preserves_meta() {
        let mut meta = serde_json::Map::new();
        meta.insert("key".to_string(), serde_json::json!("value"));
        let msg = crate::types::AgentMessage {
            role: "user".to_string(),
            content: vec![crate::types::ContentBlock::text("hi")],
            metadata: Some(meta),
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert!(entry.meta.is_some());
        assert_eq!(entry.meta.unwrap()["key"], "value");
    }

    #[test]
    fn agent_message_to_entry_unknown_role_defaults_user() {
        let msg = crate::types::AgentMessage {
            role: "custom_role".to_string(),
            content: vec![crate::types::ContentBlock::text("x")],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert_eq!(entry.entry_type, ENTRY_TYPE_USER);
    }

    // ─── entries_to_agent_messages ──────────────────────────────────────────

    #[test]
    fn entries_to_messages_basic() {
        let entries = vec![
            SessionEntry::new_user("user", serde_json::json!("hello")),
            SessionEntry::new_assistant(serde_json::json!("hi"), vec![]),
        ];
        let msgs = entries_to_agent_messages(&entries, false);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].role, "assistant");
    }

    #[test]
    fn entries_to_messages_skips_non_standard_types() {
        let mut compaction = SessionEntry::new_user("user", serde_json::json!("x"));
        compaction.entry_type = ENTRY_TYPE_COMPACTION.to_string();
        let entries = vec![
            SessionEntry::new_user("user", serde_json::json!("hello")),
            compaction,
        ];
        let msgs = entries_to_agent_messages(&entries, false);
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn entries_to_messages_string_content() {
        let entries = vec![SessionEntry::new_user(
            "user",
            serde_json::json!("plain string"),
        )];
        let msgs = entries_to_agent_messages(&entries, false);
        assert_eq!(msgs[0].text(), "plain string");
    }

    #[test]
    fn entries_to_messages_array_content() {
        let entries = vec![SessionEntry::new_user(
            "user",
            serde_json::json!([
                {"type": "text", "text": "first"},
                {"type": "text", "text": " second"},
            ]),
        )];
        let msgs = entries_to_agent_messages(&entries, false);
        assert_eq!(msgs[0].text(), "first second");
    }

    #[test]
    fn entries_to_messages_tool_calls() {
        let tool_calls = vec![crate::types::ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "read".to_string(),
                arguments: serde_json::json!({"path": "/tmp"}),
            },
        }];
        let entries = vec![SessionEntry::new_assistant(
            serde_json::json!("reading..."),
            tool_calls,
        )];
        let msgs = entries_to_agent_messages(&entries, false);
        assert_eq!(msgs[0].tool_calls().len(), 1);
        assert_eq!(msgs[0].tool_calls()[0].name, "read");
    }

    #[test]
    fn entries_to_messages_empty_entries() {
        let msgs = entries_to_agent_messages(&[], false);
        assert!(msgs.is_empty());
    }

    #[test]
    fn entries_to_agent_messages_skips_run_markers_and_extra_info() {
        let entries = vec![
            SessionEntry::session_info(
                serde_json::json!({"model": "m"}),
                "m".to_string(),
                "low".to_string(),
            ),
            SessionEntry::new_user("user", serde_json::json!("q")),
            SessionEntry::run_started("run-1", 1),
            SessionEntry::new_assistant(serde_json::json!("a"), vec![]),
            SessionEntry::run_terminal("run-1", RUN_STATE_COMPLETED, 1, 1, None),
            SessionEntry::session_info(
                serde_json::json!({"model": "m"}),
                "m".to_string(),
                "low".to_string(),
            ),
        ];
        let msgs = entries_to_agent_messages(&entries, false);
        // Only the user + assistant content enters the model context; run
        // markers and session_info snapshots are filtered out.
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].role, "assistant");
    }

    #[test]
    fn entries_to_agent_messages_rehydrates_image_attachments() {
        // A user entry whose meta carries an image attachment gets an image
        // block when the model supports images.
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("pic.png");
        // A real PNG (the loader decodes it for re-encoding).
        image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([1u8, 2, 3]))
            .save(&image)
            .unwrap();
        let mut user = SessionEntry::new_user("user", serde_json::json!("look"));
        user.meta = Some(serde_json::json!({
            "attachments": [{"kind": "image", "path": image.to_string_lossy(), "name": "pic.png"}]
        }));
        let messages = entries_to_agent_messages(&[user], true);
        assert_eq!(messages.len(), 1);
        let content_blocks = messages[0].content.clone();
        assert!(
            content_blocks
                .iter()
                .any(|b| matches!(b, crate::types::ContentBlock::Image { .. })),
            "image block rehydrated: {content_blocks:?}"
        );
    }

    #[test]
    fn entries_to_agent_messages_rehydrates_audio_and_video_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("clip.mp3");
        std::fs::write(&audio, b"ID3fake-mp3").unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"fake-mp4").unwrap();

        let message = crate::types::AgentMessage {
            role: "user".into(),
            content: vec![
                crate::types::ContentBlock::text("listen and watch"),
                crate::types::ContentBlock::audio("data:audio/mpeg;base64,AAAA"),
                crate::types::ContentBlock::video("data:video/mp4;base64,BBBB"),
            ],
            metadata: Some({
                let mut meta = serde_json::Map::new();
                meta.insert(
                    "attachments".into(),
                    serde_json::json!([
                        {"kind": "audio", "path": audio.to_string_lossy(), "name": "clip.mp3"},
                        {"kind": "video", "path": video.to_string_lossy(), "name": "clip.mp4"}
                    ]),
                );
                meta
            }),
            ..Default::default()
        };
        let entry = agent_message_to_entry(&message);
        // Base64 blocks are stripped from the persisted journal, but metadata
        // keeps the attachment paths for the model's modality set.
        let persisted = entry.content.as_ref().unwrap().as_array().unwrap();
        assert!(!persisted.iter().any(|block| {
            block.get("type").and_then(|value| value.as_str()) == Some("audio_url")
                || block.get("type").and_then(|value| value.as_str()) == Some("video_url")
        }));
        let supports = crate::types::InputModalities {
            original_image: false,
            image: false,
            audio: true,
            video: true,
        };
        let restored = entries_to_agent_messages(&[entry], supports);
        let blocks = &restored[0].content;
        assert!(blocks
            .iter()
            .any(|b| matches!(b, crate::types::ContentBlock::Audio { .. })));
        assert!(blocks
            .iter()
            .any(|b| matches!(b, crate::types::ContentBlock::Video { .. })));

        let audio_only = crate::types::InputModalities {
            original_image: false,
            image: false,
            audio: true,
            video: false,
        };
        let entry = agent_message_to_entry(&message);
        let restored = entries_to_agent_messages(&[entry], audio_only);
        assert!(restored[0]
            .content
            .iter()
            .any(|b| matches!(b, crate::types::ContentBlock::Audio { .. })));
        assert!(!restored[0]
            .content
            .iter()
            .any(|b| matches!(b, crate::types::ContentBlock::Video { .. })));
    }

    #[test]
    fn entries_to_agent_messages_skips_non_image_and_missing_attachments() {
        let mut user = SessionEntry::new_user("user", serde_json::json!("look"));
        user.meta = Some(serde_json::json!({
            "attachments": [
                {"kind": "file", "path": "/tmp/x.pdf", "name": "x.pdf"},
                {"kind": "image", "path": "/definitely/missing.png", "name": "m.png"},
                {"kind": "image"}
            ]
        }));
        let messages = entries_to_agent_messages(&[user], true);
        assert_eq!(messages.len(), 1);
        assert!(
            !messages[0]
                .content
                .iter()
                .any(|b| matches!(b, crate::types::ContentBlock::Image { .. })),
            "no image blocks from file/missing/unreadable attachments"
        );
        // Text-only models never rehydrate even valid images.
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("pic.png");
        image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([1u8, 2, 3]))
            .save(&image)
            .unwrap();
        let mut user = SessionEntry::new_user("user", serde_json::json!("look"));
        user.meta = Some(serde_json::json!({
            "attachments": [{"kind": "image", "path": image.to_string_lossy(), "name": "pic.png"}]
        }));
        let messages = entries_to_agent_messages(&[user], false);
        assert!(
            !messages[0]
                .content
                .iter()
                .any(|b| matches!(b, crate::types::ContentBlock::Image { .. })),
            "text-only model keeps no image blocks"
        );
    }

    #[test]
    fn entries_to_agent_messages_non_textual_content_and_tool_calls() {
        // Non-string/non-array content maps to no content blocks.
        let numeric = SessionEntry::new_user("user", serde_json::json!(42));
        let messages = entries_to_agent_messages(&[numeric], true);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.is_empty());

        // An assistant entry carrying tool_calls keeps them on the message.
        let mut assistant = SessionEntry::new_user("assistant", serde_json::json!("calling"));
        assistant.tool_calls = vec![crate::types::ToolCall {
            id: "tc1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "shell".to_string(),
                arguments: serde_json::json!({}),
            },
        }];
        let messages = build_context(&[assistant]);
        assert_eq!(messages[0].tool_calls.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn agent_message_to_entry_empty_content_omits_content() {
        let msg = crate::types::AgentMessage {
            role: "user".to_string(),
            content: vec![],
            ..Default::default()
        };
        let entry = agent_message_to_entry(&msg);
        assert!(entry.content.is_none());
    }

    #[test]
    fn entries_to_agent_messages_tool_with_non_text_block() {
        // A tool entry whose content carries a non-Text block (a reasoning
        // block) exercises the `_ => None` arm of the text-extraction filter
        // and yields an empty synthetic tool_result.
        let mut tool = SessionEntry::new_tool("tc1", "result");
        tool.content = Some(serde_json::json!([serde_json::to_value(
            crate::types::ContentBlock::reasoning("reason", Default::default())
        )
        .unwrap()]));
        let msgs = entries_to_agent_messages(&[tool], false);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].content.iter().any(|b| matches!(
            b,
            crate::types::ContentBlock::ToolResult { content, .. } if content.is_empty()
        )));
    }

    #[test]
    fn hydrate_entry_projections_extracts_reasoning_tool_call_and_result() {
        let mut entry = SessionEntry {
            id: "e1".to_string(),
            entry_type: ENTRY_TYPE_ASSISTANT.to_string(),
            role: "assistant".to_string(),
            content: Some(serde_json::json!([
                serde_json::to_value(crate::types::ContentBlock::reasoning(
                    "think",
                    Default::default()
                ))
                .unwrap(),
                serde_json::to_value(crate::types::ContentBlock::tool_call(
                    "tc1",
                    "run",
                    serde_json::json!({}),
                    Default::default(),
                ))
                .unwrap(),
                serde_json::to_value(crate::types::ContentBlock::tool_result(
                    "tc1", "done", false,
                ))
                .unwrap(),
            ])),
            tool_calls: vec![],
            timestamp: chrono::Local::now(),
            tool_call_id: String::new(),
            name: String::new(),
            tool_args: String::new(),
            thinking: String::new(),
            meta: None,
        };
        hydrate_entry_projections(&mut entry);
        assert_eq!(entry.thinking, "think");
        assert_eq!(entry.tool_calls.len(), 1);
        assert_eq!(entry.tool_calls[0].id, "tc1");
        assert_eq!(entry.tool_call_id, "tc1");
    }

    #[test]
    fn hydrate_entry_projections_skips_already_hydrated_fields() {
        // Already-populated fields take the "skip" branch of each `if …is_empty()`
        // guard (the closing-brace coverage point), leaving them untouched.
        let mut entry = SessionEntry {
            id: "e2".to_string(),
            entry_type: ENTRY_TYPE_ASSISTANT.to_string(),
            role: "assistant".to_string(),
            content: Some(serde_json::json!([serde_json::to_value(
                crate::types::ContentBlock::text("hi")
            )
            .unwrap()])),
            tool_calls: vec![crate::types::ToolCall {
                id: "tc1".to_string(),
                call_type: "function".to_string(),
                function: crate::types::ToolCallFn {
                    name: "run".to_string(),
                    arguments: serde_json::json!({}),
                },
            }],
            timestamp: chrono::Local::now(),
            tool_call_id: "tc1".to_string(),
            name: String::new(),
            tool_args: String::new(),
            thinking: "already".to_string(),
            meta: None,
        };
        hydrate_entry_projections(&mut entry);
        assert_eq!(entry.thinking, "already");
        assert_eq!(entry.tool_calls.len(), 1);
        assert_eq!(entry.tool_call_id, "tc1");
    }
}

#[cfg(test)]
mod image_persistence_tests {
    use super::*;
    use crate::types::{AgentMessage, ContentBlock};

    fn write_png(tag: &str) -> std::path::PathBuf {
        let img = image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([1u8, 2, 3]));
        let p = std::env::temp_dir().join(format!(
            "futureos-sess-img-{}-{}.png",
            std::process::id(),
            tag
        ));
        img.save(&p).unwrap();
        p
    }

    fn user_msg_with_image_meta() -> AgentMessage {
        let mut meta = serde_json::Map::new();
        meta.insert(
            "attachments".to_string(),
            serde_json::json!([{"path": "/x.png", "kind": "image", "name": "x.png"}]),
        );
        AgentMessage {
            role: "user".to_string(),
            content: vec![
                ContentBlock::text("hi"),
                ContentBlock::image("data:image/png;base64,AAAA"),
            ],
            name: String::new(),
            tool_args: String::new(),
            metadata: Some(meta),
        }
    }

    #[test]
    fn base64_image_is_stripped_from_jsonl_when_backed_by_meta() {
        let entry = agent_message_to_entry(&user_msg_with_image_meta());
        let arr = entry.content.unwrap();
        let arr = arr.as_array().unwrap();
        // The base64 image_url block is gone; only the text block persists.
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["type"], "text");
    }

    #[test]
    fn image_is_rehydrated_from_meta_path_on_reload() {
        let png = write_png("rehydrate");
        // A reloaded user entry: text-only content (image stripped), meta points
        // at the on-disk image.
        let mut entry =
            SessionEntry::new_user("user", serde_json::json!([{"type": "text", "text": "hi"}]));
        entry.meta = Some(serde_json::json!({
            "attachments": [{"path": png.to_string_lossy(), "kind": "image", "name": "x.png"}]
        }));

        let has_image = |msgs: &[AgentMessage]| {
            msgs[0]
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Image { .. }))
        };

        // Image-capable model → rebuilt from the path.
        assert!(has_image(&entries_to_agent_messages(
            std::slice::from_ref(&entry),
            true
        )));
        // Text-only model → not rebuilt.
        assert!(!has_image(&entries_to_agent_messages(&[entry], false)));

        std::fs::remove_file(&png).ok();
    }

    #[test]
    fn legacy_image_url_without_meta_is_preserved() {
        // A channels/TUI message (base64 image_url in content, no meta) keeps its
        // image on both save and reload.
        let msg = AgentMessage {
            role: "user".to_string(),
            content: vec![
                ContentBlock::text("hi"),
                ContentBlock::image("data:image/png;base64,ZZZZ"),
            ],
            name: String::new(),
            tool_args: String::new(),
            metadata: None,
        };
        let entry = agent_message_to_entry(&msg);
        // Not stripped on save.
        let arr = entry.content.clone().unwrap();
        assert_eq!(arr.as_array().unwrap().len(), 2);
        // Preserved on reload (no re-read needed; base64 is on disk).
        let msgs = entries_to_agent_messages(&[entry], true);
        assert!(msgs[0]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. })));
    }
}

/// A legacy entry that only has `thinking` (no reasoning block in its content)
/// must still project a leading reasoning block, and an entry that already
/// carries one must not gain a duplicate.
#[cfg(test)]
mod thinking_projection {
    use super::*;
    use crate::session::SessionEntry;
    use crate::types::ContentBlock;

    #[test]
    fn legacy_thinking_becomes_a_leading_reasoning_block_exactly_once() {
        let mut entry = SessionEntry::new_assistant(serde_json::json!("answer"), Vec::new());
        entry.thinking = "synthetic thought".into();
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            messages[0].content.first(),
            Some(ContentBlock::Reasoning { .. })
        ));
        assert_eq!(messages[0].content.len(), 2);

        entry.content = Some(serde_json::json!([
            {"type":"reasoning","text":"synthetic thought"},
            {"type":"text","text":"answer"}
        ]));
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        assert_eq!(
            messages[0]
                .content
                .iter()
                .filter(|block| matches!(block, ContentBlock::Reasoning { .. }))
                .count(),
            1,
            "an already-projected reasoning block is not duplicated"
        );
    }
    // ─── the tool-role projection ───────────────────────────────────────────

    /// A `tool` entry that recorded only text still has to reach the model as
    /// a tool result: a plain user-side text block would be answered as a new
    /// user turn and lose the call it belongs to.
    #[test]
    fn a_tool_entry_carrying_only_text_is_projected_as_a_tool_result() {
        let entry = SessionEntry::new_tool("call-7", "listed 3 files");
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "tool");
        assert_eq!(messages[0].content.len(), 1, "{:?}", messages[0].content);
        match &messages[0].content[0] {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
            } => {
                assert_eq!(tool_call_id, "call-7");
                assert_eq!(content, "listed 3 files");
                assert!(!is_error);
            }
            other => panic!("expected a tool result block, got {other:?}"),
        }
    }

    /// A tool entry that already carries its result block is passed through
    /// unchanged — re-wrapping it would send the text twice.
    #[test]
    fn a_tool_entry_that_already_carries_its_result_is_not_rewrapped() {
        let mut entry = SessionEntry::new_tool("call-7", "ignored");
        entry.content = Some(serde_json::json!([{
            "type": "tool_result",
            "tool_call_id": "call-7",
            "content": "the recorded result",
            "is_error": true
        }]));
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        assert_eq!(messages[0].content.len(), 1, "{:?}", messages[0].content);
        match &messages[0].content[0] {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => {
                assert_eq!(content, "the recorded result");
                assert!(is_error);
            }
            other => panic!("expected the recorded tool result, got {other:?}"),
        }
    }
}
#[cfg(test)]
mod recovered_projection {
    use super::*;
    use crate::session::SessionEntry;
    use crate::types::ContentBlock;

    /// A run cut short by a restart leaves reasoning with no provider state to
    /// replay. Projecting it as reasoning would hand the provider a block it
    /// cannot resume, so it is announced as interrupted text instead — while a
    /// reasoning block that still carries its provider state is left alone.
    #[test]
    fn a_recovered_partial_reasoning_block_is_announced_as_interrupted_text() {
        let mut entry = SessionEntry::new_assistant(
            serde_json::Value::Array(vec![serde_json::to_value(ContentBlock::reasoning(
                "thought so far",
                Default::default(),
            ))
            .unwrap()]),
            vec![],
        );
        entry.meta = Some(serde_json::json!({"recovered_partial": true}));
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        match &messages[0].content[0] {
            ContentBlock::Text { text } => assert_eq!(
                text,
                "[Reasoning interrupted by agent restart]\nthought so far"
            ),
            other => panic!("expected the interrupted text, got {other:?}"),
        }
    }

    #[test]
    fn a_recovered_partial_reasoning_block_that_keeps_its_state_stays_reasoning() {
        let mut metadata = serde_json::Map::new();
        metadata.insert("openai".to_string(), serde_json::json!({"item_id": "rs_1"}));
        let mut entry = SessionEntry::new_assistant(
            serde_json::Value::Array(vec![serde_json::to_value(ContentBlock::reasoning(
                "thought so far",
                metadata,
            ))
            .unwrap()]),
            vec![],
        );
        entry.meta = Some(serde_json::json!({"recovered_partial": true}));
        let messages = entries_to_agent_messages(std::slice::from_ref(&entry), false);
        assert!(
            matches!(&messages[0].content[0], ContentBlock::Reasoning { .. }),
            "{:?}",
            messages[0].content
        );
    }
}
