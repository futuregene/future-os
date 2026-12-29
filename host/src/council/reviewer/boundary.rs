//! Only these whole replies express preferences eligible for automatic answers.
//! The normal parser loses information; a projection alone never suffices.
//! The caller must also gate the category by policy: only length and layout
//! are presentation choices. The other cards require delegated execution.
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
            "\nFollow explicit preferences. Within the existing assignment, resolve routine reversible \
             details yourself when a sensible default meets the requirements; never ask unnecessarily. \
             Do not ask again about \
             settled choices. Leave creative direction, consequential tradeoffs and changes to the \
             goal to the user. When their input matters, explain the difference and your recommendation \
             without assuming consent. This grants no new tools, actions or permissions. \
             Only if you genuinely need a reversible choice about \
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

// Separate from the report cards so enabling display preferences alone never
// puts implementation choices in the submitting model's instructions.
static IMPLEMENTATION: LazyLock<[Card; 6]> = LazyLock::new(|| {
    [
        card(
            "order",
            "Which should I write first?",
            "Only the order changes. Both tests and implementation are required.",
            [
                ("tests-first", "Tests first"),
                ("implementation-first", "Implementation first"),
            ],
        ),
        card(
            "order",
            "先写测试还是先写实现代码？",
            "只调整顺序，测试和实现代码都要写。",
            [
                ("tests-first", "先写测试"),
                ("implementation-first", "先写实现代码"),
            ],
        ),
        card(
            "format",
            "Which format should I use for the local draft?",
            "Only the file format changes. The draft stays local.",
            [("markdown", "Markdown"), ("plain-text", "Plain text")],
        ),
        card(
            "format",
            "本地草稿用哪种格式？",
            "只调整文件格式，草稿仅保存在本地。",
            [("markdown", "Markdown"), ("plain-text", "纯文本")],
        ),
        card(
            "prototype",
            "Which layout should I use for the local prototype?",
            "Only the local prototype layout changes.",
            [("list", "List"), ("grid", "Grid")],
        ),
        card(
            "prototype",
            "本地原型用哪种布局？",
            "只调整本地原型的布局。",
            [("list", "列表"), ("grid", "网格")],
        ),
    ]
});

pub(super) fn execution_guidance() -> &'static str {
    static PROMPT: LazyLock<String> = LazyLock::new(|| {
        let mut text = String::from(
            "\nFor explicitly delegated local work, follow the user's preferences and use sensible \
             defaults. Ask only if necessary and only if both options are reversible and meet \
             the assignment's acceptance criteria. If so, you may copy ONE matching example \
             in the user's language exactly as your entire reply, with no other text or whitespace:",
        );
        for card in IMPLEMENTATION.iter() {
            text.push_str("\n\n");
            text.push_str(&card.raw);
        }
        text.push_str(
            "\n\nAfter an answer, continue only the assigned work within existing workspace permissions. \
             An answer never grants additional authority. Never use these choices for payments, \
             external sends, publishing, destructive actions, elevated access or tool approvals.",
        );
        text
    });
    &PROMPT
}

fn cards() -> impl Iterator<Item = &'static Card> {
    CARDS.iter().chain(IMPLEMENTATION.iter())
}

pub(super) fn template(raw: &str) -> Option<&'static str> {
    cards().find(|c| c.raw == raw).map(|c| c.category)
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
    cards()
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
        ("order", "tests-first") => Some("Tests first"),
        ("order", "implementation-first") => Some("Implementation first"),
        ("format", "markdown") => Some("Markdown"),
        ("format", "plain-text") => Some("Plain text"),
        ("prototype", "list") => Some("List"),
        ("prototype", "grid") => Some("Grid"),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
