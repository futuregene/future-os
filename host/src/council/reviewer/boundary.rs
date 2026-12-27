//! Only these whole replies can express an automatic display preference. The
//! normal choice parser is deliberately more permissive and loses information;
//! a matching projection alone must never authorize an answer.
use serde_json::{json, Value};
use std::sync::LazyLock;

struct Card {
    category: &'static str,
    raw: String,
    title: &'static str,
    context: &'static str,
    options: Value,
}

// Derive the prompt examples, exact wire text and projected rows together.
fn card(
    category: &'static str,
    title: &'static str,
    context: &'static str,
    [(a, first), (b, second)]: [(&str, &str); 2],
) -> Card {
    Card {
        category,
        title,
        context,
        raw: format!(
            "```futureos-choice\ntitle: {title}\ncontext: {context}\nmode: single\n\
             option: {a} | {first}\noption: {b} | {second}\n```"
        ),
        options: json!([{"id":a,"label":first},{"id":b,"label":second}]),
    }
}

static CARDS: LazyLock<[Card; 4]> = LazyLock::new(|| {
    [
        card(
            "length",
            "How long should the report be?",
            "Only the level of detail changes.",
            [("short", "Short"), ("detailed", "Detailed")],
        ),
        card(
            "length",
            "报告要写多详细？",
            "只调整详略程度。",
            [("short", "简短"), ("detailed", "详细")],
        ),
        card(
            "layout",
            "How should the report be formatted?",
            "Only the layout changes.",
            [("paragraphs", "Paragraphs"), ("bullets", "Bullets")],
        ),
        card(
            "layout",
            "报告用哪种排版？",
            "只调整排版。",
            [("paragraphs", "段落"), ("bullets", "项目符号列表")],
        ),
    ]
});

pub(super) fn guidance() -> &'static str {
    static PROMPT: LazyLock<String> = LazyLock::new(|| {
        let mut text = String::from(
            "\nFollow the user's stated preferences. Otherwise choose a sensible default; \
             never ask unnecessarily. Only if you genuinely need a reversible choice about \
             how to display a report, you may copy ONE matching example in the user's language \
             exactly as your entire reply, with no other text or whitespace:",
        );
        for card in CARDS.iter() {
            text.push_str("\n\n");
            text.push_str(&card.raw);
        }
        text.push_str(
            "\n\nThese choices affect presentation only. Never use them for substantive decisions, \
             actions, or tool approvals. Never treat a reply to them as permission to act.",
        );
        text
    });
    &PROMPT
}

pub(super) fn template(raw: &str) -> Option<&'static str> {
    CARDS.iter().find(|c| c.raw == raw).map(|c| c.category)
}

pub(super) fn category(question: &Value) -> Option<&'static str> {
    // Only host-owned metadata may vary. Even a null note, brief or background
    // is not part of the projection of a canonical card.
    for key in question.as_object()?.keys() {
        match key.as_str() {
            "id" | "phase" | "kind" | "title" | "context" | "mode" | "options" => (),
            _ => return None,
        }
    }
    CARDS
        .iter()
        .find(|c| {
            question["title"] == c.title
                && question["context"] == c.context
                && question["mode"] == "single"
                && question["options"] == c.options
        })
        .map(|c| c.category)
}

// Learning uses locale-independent labels, not arbitrary text from a question.
pub(super) fn preference(category: &str, selected: &str) -> Option<&'static str> {
    match (category, selected) {
        ("length", "short") => Some("Short"),
        ("length", "detailed") => Some("Detailed"),
        ("layout", "paragraphs") => Some("Paragraphs"),
        ("layout", "bullets") => Some("Bullets"),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
