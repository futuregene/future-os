//! The Agent decides whether there is an interactive card at all. Decode only
//! that final block, using the markdown renderer’s directive and option rules.
use future_rpc::payloads::{QueuedRunChoice, QueuedRunChoiceOption};
use serde::Serialize;
use serde_json::Value;

use super::{INVALID, STALE};

mod brief;

#[derive(Serialize)]
pub(super) struct Question {
    pub id: String,
    pub(super) title: String,
    context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    background: Option<String>,
    mode: &'static str,
    options: Vec<OptionRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<brief::Projection>,
}

#[derive(Serialize)]
struct OptionRow {
    id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

pub(super) fn parse(text: &str, revision: String) -> Option<Question> {
    if text.len() > 128 * 1024 {
        return None;
    }
    let (prefix, block) = future_agent::prompt::final_choice_parts(text)?;
    project(&prefix, &block, revision)
}

// Keep the native client's limits independent of the Agent's markdown dialect.
fn project(prefix: &str, block: &str, revision: String) -> Option<Question> {
    // An oversized decision cannot safely be shortened (e.g. losing a cost).
    if block.len() > 8192 {
        return None;
    }
    let fields = block.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        Some((key.trim(), value.trim()))
    });
    let first = |key: &str| {
        fields
            .clone()
            .find(|(k, _)| *k == key)
            .map_or("", |(_, v)| v)
    };
    let mut options: Vec<OptionRow> = Vec::new();
    for (_, raw) in fields.clone().filter(|(key, _)| *key == "option") {
        let mut parts = raw.splitn(3, '|').map(str::trim);
        let id = parts.next().unwrap_or_default();
        let label = parts.next().unwrap_or_default();
        if !(1..=24).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || label.is_empty()
            || options.iter().any(|o| o.id == id)
        {
            continue;
        }
        options.push(OptionRow {
            id: id.into(),
            label: label.into(),
            note: parts.next().filter(|s| !s.is_empty()).map(str::to_owned),
        });
    }
    if !(2..=6).contains(&options.len()) {
        return None;
    }
    let mode = match first("mode").to_ascii_lowercase().as_str() {
        "multi" | "multiple" | "multi-select" | "multi_select" | "多选" => "multi",
        _ => "single",
    };
    let title = match first("title") {
        "" => options[0].label.clone(),
        title => title.to_owned(),
    };
    let context = fields
        .filter_map(|(key, v)| (key == "context" && !v.is_empty()).then_some(v))
        .collect::<Vec<_>>()
        .join("\n");
    let brief = if mode == "single" && prefix.contains("```futureos-estimate") {
        brief::compile(prefix, &options)
    } else {
        None
    };
    let background = background(prefix, &title, &context);
    Some(Question {
        brief,
        background,
        id: revision,
        title,
        context,
        mode,
        options,
    })
}

// Keep the author's short explanation, not arbitrary markdown, tool output,
// or data blocks. Do not cut off a qualifying clause to fit a character limit.
fn background(before: &str, title: &str, context: &str) -> Option<String> {
    let explanation = before
        .split_once("```futureos-estimate")
        .map_or(before, |(s, _)| s)
        .trim();
    if explanation.is_empty()
        || explanation == title
        || explanation == context
        || explanation.chars().count() > 480
        || explanation.contains(['<', '>', '`', '@', '/', '\\'])
        || explanation
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r'))
    {
        return None;
    }
    let lower = explanation.to_ascii_lowercase();
    if [
        "authorization:",
        "password=",
        "api_key",
        "access_token",
        "bearer ",
        "private key",
        "sk-",
        "github_pat_",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    Some(explanation.to_owned())
}

impl Question {
    pub(super) fn answer(
        self,
        input: &Value,
        supplement: &str,
    ) -> Result<(String, QueuedRunChoice), String> {
        if input["questionId"] != self.id {
            return Err(STALE.into());
        }
        let picks = input["selectedIds"].as_array().ok_or(INVALID)?;
        if picks.is_empty()
            || picks.len() > self.options.len()
            || (self.mode == "single" && picks.len() != 1)
        {
            return Err(INVALID.into());
        }
        let mut selected_ids = Vec::new();
        let mut labels = Vec::new();
        for pick in picks {
            let id = pick.as_str().ok_or(INVALID)?;
            let row = self.options.iter().find(|o| o.id == id).ok_or(INVALID)?;
            if selected_ids.contains(&row.id) {
                return Err(INVALID.into());
            }
            selected_ids.push(row.id.clone());
            labels.push(row.label.as_str());
        }
        let mut message = format!("[{} → {}]", self.title, labels.join("、"));
        if !supplement.is_empty() {
            message.push(' ');
            message.push_str(supplement);
        }
        let choice = QueuedRunChoice {
            title: self.title,
            mode: self.mode.into(),
            options: self
                .options
                .into_iter()
                .map(|o| QueuedRunChoiceOption {
                    id: o.id,
                    label: o.label,
                })
                .collect(),
            selected_ids,
        };
        Ok((message, choice))
    }
}

#[cfg(test)]
mod tests {
    use super::background;

    #[test]
    fn native_projection_cannot_truncate_options_or_offer_a_single_valid_choice() {
        let rows = (1..=7)
            .map(|n| format!("option: item-{n} | Item {n}"))
            .collect::<Vec<_>>();
        let project = |rows: &[String]| super::project("", &rows.join("\n"), "q".into());
        assert!(project(&rows).is_none());
        assert_eq!(project(&rows[..6]).unwrap().options.len(), 6);
        assert!(project(&[rows[0].clone(), rows[0].clone()]).is_none());
    }

    #[test]
    fn context_preserves_ordinary_prose_but_not_private_or_executable_blocks() {
        let extract = |s: &str| background(s, "title", "summary");
        assert_eq!(
            extract("One batch is late.\nUse the first proof.").as_deref(),
            Some("One batch is late.\nUse the first proof.")
        );
        assert_eq!(
            extract("A quote.\n```futureos-estimate\n{}\n```").as_deref(),
            Some("A quote.")
        );
        for hidden in [
            "",
            "title",
            "summary",
            "<html>",
            "`command`",
            "a@b",
            "/home/me",
            "a\tb",
            "Bearer hidden",
            &"x".repeat(481),
        ] {
            assert!(extract(hidden).is_none());
        }
        // A prefix that isn't followed by a real question is not a brief.
        assert!(super::parse("other", "q".into()).is_none());
        assert!(super::parse(&"x".repeat(128 * 1024 + 1), "q".into()).is_none());
    }
}
