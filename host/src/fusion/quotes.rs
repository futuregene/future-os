//! Match typography and resolve references to frozen source text.
use anyhow::{ensure, Context, Result};
use serde_json::{Map, Value};

pub(super) fn select_text<'a>(source: &'a Value, path: &str) -> Option<&'a str> {
    if !path.starts_with('/')
        || matches!(
            path.rsplit('/').next(),
            Some("id" | "participant" | "source_id" | "source_phase" | "decision" | "assessment")
        )
    {
        return None;
    }
    source
        .pointer(path)?
        .as_str()
        .filter(|value| !value.trim().is_empty())
}

pub(super) fn expand<'a>(
    row: &mut Map<String, Value>,
    path_key: &str,
    quote_key: &str,
    resolve: impl FnOnce(&str) -> Option<&'a str>,
) -> Result<()> {
    let Some(path) = row.remove(path_key) else {
        return Ok(());
    };
    let path = path.as_str().context("Source path must be a string")?;
    let selected = resolve(path)
        .with_context(|| format!("{path_key} {path:?} does not select visible source text"))?;
    if let Some(excerpt) = row.get(quote_key) {
        let excerpt = excerpt.as_str().context("Source quote must be a string")?;
        ensure!(
            contains_report(selected, excerpt),
            "{quote_key} does not match the text at {path_key} {path:?}"
        );
    } else {
        row.insert(quote_key.into(), Value::String(selected.into()));
    }
    Ok(())
}

pub(super) fn contains_report(source: &str, excerpt: &str) -> bool {
    fn matches(value: &Value, excerpt: &str) -> bool {
        match value {
            Value::String(text) => contains_excerpt(text, excerpt),
            Value::Array(items) => items.iter().any(|item| matches(item, excerpt)),
            Value::Object(fields) => fields.values().any(|value| matches(value, excerpt)),
            _ => false,
        }
    }
    contains_excerpt(source, excerpt)
        || future_fusion::parse_json::<Value>(source).is_ok_and(|value| matches(&value, excerpt))
}

/// One contiguous excerpt: the words a quote claims to copy appear verbatim,
/// with only typography differing.
pub(super) fn contains(source: &str, excerpt: &str) -> bool {
    contains_with(source, excerpt, false)
}

/// A copied excerpt may leave a middle span out and mark the omission with an
/// ellipsis (`核对性劳动——检查引用是否真实……数字是否自洽`). Every retained
/// fragment must still copy the source verbatim and keep the quoted order, so
/// invented or reordered wording still fails; only text the model actually
/// skipped goes unchecked.
pub(super) fn contains_excerpt(source: &str, excerpt: &str) -> bool {
    contains_with(source, excerpt, true)
}

fn contains_with(source: &str, excerpt: &str, elided: bool) -> bool {
    /// Rendering markers a participant's answer carries and a quote drops while
    /// copying its wording: emphasis and code spans (`**一定**`, `*一定*`,
    /// `__一定__`, `` `一定` ``). Quoting the words behind such markers is the
    /// same excerpt, so the markers never decide a match.
    ///
    /// Single `_` and `~` stay: they delimit identifiers (`max_tokens`) and
    /// ranges (`3~5 年`), where dropping them would conflate different text.
    fn is_markup(c: char, previous: Option<char>, next: Option<char>) -> bool {
        match c {
            '*' | '`' => true,
            '_' | '~' => previous == Some(c) || next == Some(c),
            _ => false,
        }
    }
    // A copied quotation can render $A$ or $n-2$ without the delimiters.
    // Keep currency, escaped dollar signs, and display math delimiters literal.
    fn inline_math_end(chars: &[char], start: usize) -> Option<usize> {
        if matches!(
            start.checked_sub(1).and_then(|index| chars.get(index)),
            Some('\\' | '$')
        ) {
            return None;
        }
        let end = match chars.get(start + 1..)? {
            [name, '$', ..] if name.is_alphabetic() => start + 2,
            [name, '+' | '-', digit, rest @ ..]
                if name.is_alphabetic() && digit.is_ascii_digit() =>
            {
                start + 4 + rest.iter().position(|c| !c.is_ascii_digit())?
            }
            _ => return None,
        };
        (chars.get(end) == Some(&'$') && chars.get(end + 1) != Some(&'$')).then_some(end)
    }
    fn normalize(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut result = String::new();
        let mut whitespace = false;
        let mut inline_math_end_index = None;
        let chinese = |c: char| matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}');
        for (index, &c) in chars.iter().enumerate() {
            if c.is_whitespace() {
                whitespace = true;
                continue;
            }
            let markup = is_markup(
                c,
                index.checked_sub(1).map(|previous| chars[previous]),
                chars.get(index + 1).copied(),
            );
            if markup {
                continue;
            }
            if c == '$' {
                if inline_math_end_index == Some(index) {
                    inline_math_end_index = None;
                    continue;
                }
                inline_math_end_index = inline_math_end(&chars, index);
                if inline_math_end_index.is_some() {
                    continue;
                }
            }
            let c = match c {
                '\'' | '"' | '‘' | '’' | '“' | '”' | '＇' | '＂' | '「' | '」' | '『' | '』' => {
                    '"'
                }
                _ => c,
            };
            if whitespace
                && result.chars().next_back().is_some_and(|previous| {
                    !(chinese(previous) && (chinese(c) || c == '"')
                        || previous == '"' && chinese(c))
                })
            {
                result.push(' ');
            }
            whitespace = false;
            result.push(c);
        }
        result.trim().to_owned()
    }
    let source = normalize(source);
    // One fragment is an ordinary contiguous excerpt; several are the wording
    // a quote kept around an elided middle span.
    let mut retained = 0;
    let mut cursor = 0;
    for fragment in elided_fragments(excerpt, elided) {
        let fragment = normalize(fragment);
        if fragment.is_empty() {
            continue;
        }
        let Some(found) = source[cursor..].find(&fragment) else {
            return false;
        };
        cursor += found + fragment.len();
        retained += 1;
    }
    retained > 0
}

/// Every ellipsis form a model writes for an omitted span: `……`, `…` and `...`.
fn elided_fragments(excerpt: &str, elided: bool) -> Vec<&str> {
    if !elided {
        return vec![excerpt];
    }
    excerpt
        .split('…')
        .flat_map(|part| part.split("..."))
        .collect()
}

/// The contiguous raw wording a failed excerpt should have copied: the span
/// from the longest raw prefix of its first fragment to the last retained
/// fragment, with a little context either side. `None` when nothing
/// recognisable occurs at all.
pub(super) fn excerpt_window(source: &str, excerpt: &str, limit: usize) -> Option<String> {
    /// Longest prefix of `needle`, down to four characters, that occurs in
    /// `chars` at or after `from`, as its start and end.
    fn locate(chars: &[char], needle: &[char], from: usize) -> Option<(usize, usize)> {
        let mut length = needle.len().min(80);
        while length >= 4 {
            let last = chars.len().checked_sub(length)?;
            let probe = &needle[..length];
            if let Some(start) = (from..=last).find(|&start| &chars[start..start + length] == probe)
            {
                return Some((start, start + length));
            }
            length /= 2;
        }
        None
    }
    let fragments: Vec<Vec<char>> = elided_fragments(excerpt, true)
        .into_iter()
        .map(str::trim)
        .filter(|fragment| !fragment.is_empty())
        .map(|fragment| fragment.chars().collect())
        .collect();
    let chars: Vec<char> = source.chars().collect();
    let (start, first_end) = locate(&chars, fragments.first()?, 0)?;
    let end = match fragments.last() {
        Some(last) if fragments.len() > 1 => {
            locate(&chars, last, start).map_or(first_end, |(_, end)| end)
        }
        _ => first_end,
    };
    let pad = (limit / 4).max(8);
    let from = start.saturating_sub(pad);
    let to = end.saturating_add(pad).min(chars.len());
    let window = chars[from..to]
        .iter()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let window = if window.chars().count() > limit {
        format!("{}…", window.chars().take(limit - 1).collect::<String>())
    } else {
        window
    };
    Some(format!(
        "{}{window}{}",
        if from > 0 { "…" } else { "" },
        if to < chars.len() { "…" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_report_json_is_searched_through_arrays_and_through_values_that_are_not_text() {
        // The excerpt sits in an array element whose stored value contains a newline the
        // JSON escapes, so the raw document text cannot match it: only walking the parsed
        // value finds it.
        let source = serde_json::json!({"items": ["alpha\nbeta"]}).to_string();
        assert!(
            contains_report(&source, "alpha beta"),
            "an array element must be searched: {source}"
        );
        // A document whose leaves are numbers has no text to match; the walk must refuse
        // rather than accept the raw form.
        assert!(!contains_report("{\"count\": 5}", "six"));
    }

    #[test]
    fn an_excerpt_window_clips_a_long_render_and_marks_the_cut() {
        let source =
            "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
        // One fragment (no ellipsis inside the quote) takes the first_end branch.
        let window = excerpt_window(source, "zeta", 200).expect("excerpt is present");
        assert!(window.contains("zeta"), "{window}");
        // A limit shorter than the rendered window forces the clipped form.
        let clipped = excerpt_window(source, "zeta", 5).expect("excerpt is present");
        assert!(
            clipped.ends_with('…'),
            "a clipped window must mark the cut: {clipped:?}"
        );
        assert!(
            clipped.chars().count() <= 7,
            "clipping must respect the limit (plus the two ellipses): {clipped:?}"
        );
    }

    #[test]
    fn a_rendered_math_variable_matches_its_source_without_losing_meaning() {
        assert!(contains(
            "and $A$ replies by giving $B$ the number",
            "A replies by giving B the number"
        ));
        assert!(!contains(
            "and $A$ replies by giving $B$ the number",
            "B replies by giving A the number"
        ));
        assert!(!contains("Pay $5 and keep $6", "Pay 5 and keep 6"));
        assert!(!contains(r"Write \$A$ literally", "Write A literally"));
        assert!(!contains("Figure $$A$$", "Figure A"));
    }
    #[test]
    fn rendered_inline_arithmetic_keeps_the_index_and_operator() {
        let source = "for all $i$ between 1 and $n-2$ inclusive, if the $i$th step is upward, the $i+1$st step must be rightward";
        let excerpt = "for all i between 1 and n-2 inclusive, if the ith step is upward, the i+1st step must be rightward";
        assert!(contains(source, excerpt));
        assert!(!contains(source, &excerpt.replace("n-2", "n-1")));
        assert!(!contains(source, &excerpt.replace("i+1", "i-1")));
        assert!(!contains("Use $$n-2$$ here", "Use n-2 here"));
        assert!(!contains(r"Use \$n-2$ here", "Use n-2 here"));
        assert!(!contains("Pay $5-2$ here", "Pay 5-2 here"));
    }
    #[test]
    fn tolerates_quotes_and_whitespace_without_changing_words() {
        assert!(contains("不要在电台上“钓鱼”", "不要在电台上'钓鱼'"));
        assert!(contains(
            "Keep\r\n existing\u{3000}data.",
            "Keep existing data."
        ));
        assert!(contains(
            "它说\"本质仍是工具\"是断言而非论证",
            "「本质仍是工具」 是断言而非论证"
        ));
        assert!(contains("他说『保留数据』。", "他说 \"保留数据\"。"));
        assert!(!contains("「不执行」是决定", "\"执行\"是决定"));
        assert!(!contains("Do not delete data.", "Do delete data."));
        assert!(!contains("Use SQLite.", "Use files."));
        assert!(!contains("now here", "nowhere"));
        assert!(!contains("anything", " \n\u{3000}"));
    }

    /// The live failure this guards: a moderator quoted
    /// `存在性风险论：概率太低，…` from a bullet that reads
    /// `- **存在性风险论**：概率太低，…` and the exact-excerpt check rejected it.
    #[test]
    fn tolerates_emphasis_and_code_markers_without_changing_words() {
        assert!(contains(
            "- **存在性风险论**：概率太低，且依赖于认知冲击已经发生（人类失去控制）",
            "存在性风险论：概率太低，且依赖于认知冲击已经发生（人类失去控制）"
        ));
        assert!(contains("**重点**：不可逆", "*重点*：不可逆"));
        assert!(contains("__bold__ text", "bold text"));
        assert!(contains(
            "这是 `max_tokens` 的上限",
            "这是 max_tokens 的上限"
        ));
        assert!(contains("~~struck~~ out", "struck out"));
        assert!(contains(
            "**「保留数据」** 是他的话",
            "「保留数据」 是他的话"
        ));
    }

    /// Markers are typography, not a licence to paraphrase.
    #[test]
    fn markers_never_make_different_words_match() {
        assert!(!contains(
            "**存在性风险论**：概率太低",
            "存在性风险论：概率很高"
        ));
        assert!(!contains("**Use SQLite.**", "Use files."));
    }

    /// A single underscore or tilde is content: identifiers and ranges keep
    /// their exact spelling.
    #[test]
    fn a_single_underscore_or_tilde_is_content() {
        assert!(contains("`max_tokens` 默认 4096", "max_tokens 默认 4096"));
        assert!(!contains("max_tokens", "maxtokens"));
        assert!(!contains("约 3~5 年", "约 35 年"));
    }

    /// The live failure this guards: a moderator kept three clauses and elided
    /// the parenthetical detail between them with `……`. Every retained
    /// fragment was verbatim and in order, and the exact-excerpt check rejected
    /// the whole quote, failing the stage.
    #[test]
    fn an_elided_excerpt_matches_the_wording_it_keeps() {
        let source = "审稿中大量工作是核对性劳动——检查引用是否真实（`future-paper` 已具备检索能力，但未封装成“自动核对 DOI”的流程）、数字是否自洽（表内加总、统计量与 p 值一致性）、图表与正文是否矛盾。";
        let excerpt =
            "审稿中大量工作是核对性劳动——检查引用是否真实……数字是否自洽……图表与正文是否矛盾";
        assert!(!contains(source, excerpt));
        assert!(contains_excerpt(source, excerpt));
        assert!(contains_excerpt(
            source,
            "核对性劳动——检查引用是否真实…数字是否自洽"
        ));
        assert!(contains_excerpt(
            source,
            "核对性劳动——检查引用是否真实...数字是否自洽"
        ));
        let window = excerpt_window(source, excerpt, 200).unwrap();
        assert!(window.contains("（`future-paper` 已具备检索能力"));
        assert!(window.contains("图表与正文是否矛盾"));
    }

    /// Elision drops text; it never licenses different words or a new order.
    #[test]
    fn an_elided_excerpt_keeps_the_quoted_order_and_words() {
        let source = "Keep data. Choose SQLite.";
        assert!(contains_excerpt(source, "Keep data.……Choose SQLite."));
        assert!(!contains_excerpt(source, "Choose SQLite.……Keep data."));
        assert!(!contains_excerpt(source, "Keep data.……PostgreSQL."));
        assert!(!contains_excerpt(source, "……"));
        assert!(excerpt_window(source, "Keep data.……PostgreSQL.", 200)
            .unwrap()
            .contains("Choose SQLite"));
        assert!(excerpt_window(source, "Totally invented.", 200).is_none());
    }
}
