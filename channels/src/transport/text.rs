//! Text shaping shared by every channel: measuring, splitting, truncating.
//!
//! Platforms disagree about what a "character" is — Telegram and Discord count
//! Unicode scalars, Slack counts UTF-16 code units, others count bytes — and
//! every one of them rejects an over-long message. Rather than let each
//! provider re-derive that, these helpers take the unit as a parameter and
//! guarantee three things:
//!
//! * a split never lands inside a character (no broken emoji, no invalid UTF-8);
//! * a fenced code block is never cut in half without being closed and reopened,
//!   so the reader does not get a wall of literal backticks;
//! * the first chunk starts where the caller's text starts — trimming is the
//!   caller's decision, not a side effect of splitting.

use serde::{Deserialize, Serialize};

/// How a platform counts message length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LengthUnit {
    /// Unicode scalar values (Telegram, Discord, most HTTP JSON APIs).
    #[default]
    Chars,
    /// UTF-16 code units, which is what JavaScript-based platforms count —
    /// one astral character (most emoji) costs two.
    Utf16,
    /// Raw bytes (line-oriented protocols with a byte cap).
    Bytes,
}

impl LengthUnit {
    /// Length of `text` in this unit.
    pub fn len(self, text: &str) -> usize {
        match self {
            LengthUnit::Chars => text.chars().count(),
            LengthUnit::Utf16 => text.chars().map(char::len_utf16).sum(),
            LengthUnit::Bytes => text.len(),
        }
    }

    /// Largest prefix of `text` that fits in `budget`, never inside a character.
    fn take_prefix(self, text: &str, budget: usize) -> usize {
        if self == Self::Bytes {
            return text.floor_char_boundary(budget);
        }
        let mut used = 0usize;
        for (offset, ch) in text.char_indices() {
            let width = match self {
                LengthUnit::Chars => 1,
                LengthUnit::Utf16 => ch.len_utf16(),
                LengthUnit::Bytes => ch.len_utf8(),
            };
            if used + width > budget {
                return offset;
            }
            used += width;
        }
        text.len()
    }
}

/// True when `text` holds no visible content.
pub fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

/// The prefix of `text` that fits in `limit` units (no ellipsis added).
pub fn truncate(text: &str, limit: usize, unit: LengthUnit) -> String {
    let end = unit.take_prefix(text, limit);
    text[..end].to_string()
}

/// Split `text` into chunks that each fit in `limit` units.
///
/// Returns an empty vector for blank input, so a reply sink can skip sending
/// rather than post an empty message. Prefer whole lines and split oversized
/// lines at character boundaries.
pub fn chunk(text: &str, limit: usize, unit: LengthUnit) -> Vec<String> {
    if is_blank(text) {
        return Vec::new();
    }
    let limit = limit.max(1);
    if unit.len(text) <= limit {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    let mut fence: Option<String> = None;
    let mut has_code = false;

    for line in text.split_inclusive('\n') {
        let width = unit.len(line);
        if let Some(marker) = fence.as_deref() {
            // A shorter run of backticks or a language tag inside a block
            // is code, not a closing delimiter.
            if line.starts_with(marker) && line.trim_start_matches('`').trim().is_empty() {
                if used + width <= limit {
                    current.push_str(line);
                    used += width;
                } else {
                    // A longer closer, CRLF or trailing spaces can exceed
                    // the reserved width. Emit the matching minimal closer.
                    current.push_str(marker);
                    current.push('\n');
                    used += marker.len() + 1;
                }
                fence = None;
                continue;
            }
        } else if let Some(open) = fence_marker(line) {
            let marker = normalize_fence(open);
            // Reserve a full scalar and a closing line before committing the
            // opener. Tiny budgets degrade to plain text instead of looping.
            let minimum = width + 4 + marker.len() + 2;
            if minimum <= limit {
                if used + minimum > limit {
                    flush(&mut current, &mut chunks);
                    used = 0;
                }
                current.push_str(line);
                used += width;
                fence = Some(marker);
                has_code = false;
                continue;
            }
        }

        // Measure each input line once. Never recount the accumulated chunk
        // for every short line (especially expensive on UTF-16 platforms).
        let mut rest = line;
        let mut remaining = width;
        while !rest.is_empty() {
            let reserve = fence.as_ref().map_or(0, |marker| marker.len() + 1);
            let room = limit.saturating_sub(used + reserve);
            if remaining <= room {
                current.push_str(rest);
                used += remaining;
                has_code |= !rest.trim().is_empty();
                break;
            }
            // Prefer whole lines. Only cut a line on a fresh chunk or right
            // after the opening marker, so no empty fenced chunk is emitted.
            if current.is_empty() || (fence.is_some() && !has_code) {
                // A cut in the middle of a line needs an additional
                // newline before the closing marker.
                let budget = room.saturating_sub(usize::from(fence.is_some()));
                let end = unit.take_prefix(rest, budget);
                if end > 0 || current.is_empty() {
                    // Keep even a scalar wider than the entire limit intact.
                    let end = end.max(rest.chars().next().unwrap().len_utf8());
                    let (head, tail) = rest.split_at(end);
                    current.push_str(head);
                    remaining -= unit.len(head);
                    rest = tail;
                }
            }
            if let Some(marker) = fence.as_deref() {
                if !current.ends_with('\n') {
                    current.push('\n');
                }
                current.push_str(marker);
                current.push('\n');
            }
            flush(&mut current, &mut chunks);
            if let Some(marker) = fence.as_deref() {
                current.push_str(marker);
                current.push('\n');
            }
            used = current.len(); // Only ASCII backticks and a newline.
            has_code = false;
        }
    }
    flush(&mut current, &mut chunks);
    chunks
}

fn flush(current: &mut String, chunks: &mut Vec<String>) {
    let body = std::mem::take(current);
    if !is_blank(&body) {
        chunks.push(body);
    }
}

/// The fence marker on this line (`"`"`"` marker), if the line opens or closes a
/// fenced code block. A fence is three or more backticks at the start of a
/// line, optionally followed by an info string.
fn fence_marker(line: &str) -> Option<&str> {
    let trimmed = line.trim_end_matches(['\n', '\r']);
    let ticks = trimmed.chars().take_while(|ch| *ch == '`').count();
    (ticks >= 3).then_some(trimmed)
}

/// Fence text with any info string dropped: reopening with a language tag
/// after a split would imply the language survived the cut, which is not
/// something we can promise.
fn normalize_fence(marker: &str) -> String {
    let ticks = marker.chars().take_while(|ch| *ch == '`').count();
    "`".repeat(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn len_of(chunks: &[String], unit: LengthUnit) -> Vec<usize> {
        chunks.iter().map(|chunk| unit.len(chunk)).collect()
    }

    #[test]
    fn blank_input_produces_no_chunks() {
        assert!(chunk("", 100, LengthUnit::Chars).is_empty());
        assert!(chunk("   \n\t\n", 100, LengthUnit::Chars).is_empty());
    }

    #[test]
    fn short_text_is_one_chunk() {
        assert_eq!(chunk("hello", 100, LengthUnit::Chars), vec!["hello"]);
    }

    #[test]
    fn exact_limit_is_one_chunk() {
        let text = "a".repeat(100);
        assert_eq!(chunk(&text, 100, LengthUnit::Chars).len(), 1);
    }

    #[test]
    fn every_chunk_respects_the_limit() {
        let text = "The quick brown fox\njumps over the lazy dog.\n".repeat(30);
        let chunks = chunk(&text, 80, LengthUnit::Chars);
        let lengths = len_of(&chunks, LengthUnit::Chars);
        assert!(chunks.len() > 1);
        assert!(lengths.iter().all(|len| *len <= 80), "{lengths:?}");
    }

    #[test]
    fn a_fenced_long_line_still_respects_the_limit() {
        // h4-C1: a chunk ended inside a fence is closed and the fence reopened
        // into the next chunk, and that reopened marker was pushed into
        // `current` *after* the budget check — so the piece that followed (up
        // to `limit` units, from `cut_line`) landed on top of it and the chunk
        // came out `limit + 4` units long. Telegram (4096) rejected 4100, which
        // silently truncated the answer.
        //
        // The limit has to hold for every returned chunk, fence marker
        // included, at an ordinary platform width and at a small one — with the
        // no-fence control staying green so the fix cannot be "reserve
        // everything".
        let no_fence = format!("{}\n", "x".repeat(80));
        let controls = len_of(&chunk(&no_fence, 40, LengthUnit::Chars), LengthUnit::Chars);
        assert!(controls.iter().all(|len| *len <= 40), "{controls:?}");

        for limit in [40usize, 4096] {
            let long = "x".repeat(limit * 2);
            let cases = [
                format!("```\n{long}\nafter\n```\n"),
                format!("```json\n{{\"data\":\"{long}\"}}\n```\n"),
                format!("prose first\n```\n{long}\n```\ntrailing prose\n"),
            ];
            for text in cases {
                let chunks = chunk(&text, limit, LengthUnit::Chars);
                let lengths = len_of(&chunks, LengthUnit::Chars);
                assert!(
                    lengths.iter().all(|len| *len <= limit),
                    "limit={limit}: {lengths:?}"
                );
                for chunk in &chunks {
                    assert_eq!(
                        chunk.matches("```").count() % 2,
                        0,
                        "unbalanced fence in {chunk:?}"
                    );
                }
            }
        }

        // The narrow case from the report: a line only just under the limit,
        // inside a fence, surrounded by short lines.
        let text = format!(
            "```\n{}\n{}\n{}\n```\n",
            "s".repeat(8),
            "L".repeat(38),
            "t".repeat(8)
        );
        let lengths = len_of(&chunk(&text, 40, LengthUnit::Chars), LengthUnit::Chars);
        assert!(lengths.iter().all(|len| *len <= 40), "{lengths:?}");
    }

    #[test]
    fn splitting_never_breaks_a_character() {
        let text = "汉字内容重复填充".repeat(40);
        let chunks = chunk(&text, 32, LengthUnit::Chars);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 32));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn astral_emoji_survive_splitting() {
        let text = "🙂🙃😀😁😂".repeat(20);
        let chunks = chunk(&text, 7, LengthUnit::Utf16);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.chars().map(char::len_utf16).sum::<usize>() <= 7));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn utf16_unit_counts_astral_characters_twice() {
        assert_eq!(LengthUnit::Utf16.len("🙂"), 2);
        assert_eq!(LengthUnit::Chars.len("🙂"), 1);
        assert_eq!(LengthUnit::Bytes.len("🙂"), 4);
        // The same text therefore splits differently under each unit.
        let text = "🙂".repeat(6);
        assert_eq!(chunk(&text, 6, LengthUnit::Utf16).len(), 2);
        assert_eq!(chunk(&text, 6, LengthUnit::Chars).len(), 1);
    }

    #[test]
    fn a_line_longer_than_the_limit_is_cut_mid_line() {
        let text = "x".repeat(250);
        let chunks = chunk(&text, 100, LengthUnit::Chars);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 100));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn a_long_line_without_spaces_still_splits_on_char_boundaries() {
        let text = "汉字".repeat(60);
        let chunks = chunk(&text, 25, LengthUnit::Chars);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 25));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn a_fenced_block_interrupted_by_a_split_is_closed_and_reopened() {
        let body = (0..40)
            .map(|i| format!("let value_{i} = compute({i});\n"))
            .collect::<String>();
        let text = format!("before\n```rust\n{body}```\nafter\n");
        let chunks = chunk(&text, 120, LengthUnit::Chars);
        assert!(chunks.len() > 1, "{chunks:?}");
        // Every chunk that mentions the cut body must balance its fences.
        for chunk in &chunks {
            let ticks = chunk.matches("```").count();
            assert_eq!(ticks % 2, 0, "unbalanced fence in {chunk:?}");
        }
        // The language tag is not re-asserted after a cut.
        assert!(!chunks[1..].iter().any(|chunk| chunk.contains("```rust")));
    }

    #[test]
    fn fences_are_not_duplicated_when_the_block_fits() {
        let text = "```\nshort\n```\n";
        let chunks = chunk(text, 400, LengthUnit::Chars);
        assert_eq!(chunks, vec![text.to_string()]);
    }

    #[test]
    fn byte_limits_keep_a_wide_character_whole() {
        // A 4-byte character with a smaller budget: the splitter must keep it in
        // one piece rather than loop forever or cut it in half.
        let text = "🙂🙂🙂";
        let chunks = chunk(text, 2, LengthUnit::Bytes);
        assert!(!chunks.is_empty());
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|chunk| LengthUnit::Bytes.len(chunk) > 0));
    }

    #[test]
    fn a_pathological_limit_still_terminates() {
        let text = "```\ncontent\n```\n".repeat(4);
        let chunks = chunk(&text, 4, LengthUnit::Chars);
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 4));
    }

    #[test]
    fn truncate_returns_the_input_when_it_fits() {
        assert_eq!(truncate("abc", 10, LengthUnit::Chars), "abc");
    }

    #[test]
    fn truncate_respects_the_unit_and_stops_on_a_boundary() {
        assert_eq!(truncate("abcdef", 3, LengthUnit::Chars), "abc");
        assert_eq!(truncate("汉字测试", 2, LengthUnit::Chars), "汉字");
        assert_eq!(truncate("🙂🙂🙂", 3, LengthUnit::Utf16), "🙂");
        assert_eq!(truncate("🙂🙂", 4, LengthUnit::Bytes), "🙂");
    }

    #[test]
    fn split_lines_reproduces_the_input_when_joined() {
        let text = "a\nb\n\nc";
        assert_eq!(chunk(text, 3, LengthUnit::Chars).concat(), text);
        assert_eq!(chunk("", 3, LengthUnit::Chars), Vec::<String>::new());
    }

    #[test]
    fn fence_marker_requires_three_backticks_at_line_start() {
        assert_eq!(fence_marker("```"), Some("```"));
        assert_eq!(fence_marker("```rust\n"), Some("```rust"));
        assert_eq!(fence_marker("`inline`"), None);
        assert_eq!(fence_marker("  ```\n"), None);
        assert_eq!(normalize_fence("```rust"), "```");
    }

    #[test]
    fn closing_fence_at_the_limit_does_not_start_a_new_block() {
        let code = "x".repeat(31);
        for closer in ["```\n", "```\r\n", "````   \n"] {
            let text = format!("```\n{code}\n{closer}tail");
            let parts = chunk(&text, 40, LengthUnit::Chars);
            assert_eq!(parts, [format!("```\n{code}\n```\n"), "tail".to_owned()]);
        }
    }

    #[test]
    fn long_code_lines_close_on_their_own_line_without_empty_fences() {
        for unit in [LengthUnit::Bytes, LengthUnit::Chars, LengthUnit::Utf16] {
            let text = format!("{}\n```rs\n{}\n```\n", "p".repeat(31), "中🙂".repeat(60));
            let pieces = chunk(&text, 40, unit);
            let mut code = String::new();
            for part in pieces {
                assert!(unit.len(&part) <= 40, "{part:?}");
                let mut inside = false;
                let mut has_code = false;
                for line in part.lines() {
                    if line.starts_with("```") {
                        if inside {
                            assert!(has_code, "empty code block: {part:?}");
                        }
                        inside = !inside;
                    } else if inside {
                        code.push_str(line);
                        has_code |= !line.is_empty();
                    }
                }
                assert!(!inside, "unclosed: {part:?}");
            }
            assert_eq!(code, "中🙂".repeat(60));
        }
    }
}
