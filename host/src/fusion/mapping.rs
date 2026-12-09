//! Stage two organizes existing statements; it does not contribute an analysis.
use super::quotes::{contains_excerpt, contains_report, excerpt_window, expand, select_text};
use anyhow::{ensure, Context, Result};
use future_fusion::parse_json;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const INSTRUCTIONS: &str = r#"You are the moderator organizing the supplied analyses and deciding what is worth checking. Return ONLY JSON with these four arrays:
{"consensus":[{"point":"existing shared view","sources":[{"participant":"P1","quote":"exact excerpt"}]}],"issues":[{"topic":"existing disagreement","stances":[{"participant":"P1","status":"stated","position":"faithful summary","quote":"exact excerpt"},{"participant":"P2","status":"not_mentioned","position":"","quote":""}]}],"excluded":[{"participant":"P1","quote":"exact excerpt of existing statement","reason":"why it is outside an existing boundary or unsuitable for continued discussion","basis":"exact excerpt of an existing task boundary from Decision input"}],"review_focus":["question whose resolution could change the conclusion or next action"]}
For a participant citation, prefer a short exact quote from the visible response. When the response is a JSON object, quote_path may instead select a relevant string in that response, such as /answer or /support. Use quote_path /response only if the entire visible response is relevant and fits the report capacity. A quote copies ONE contiguous span of that participant's wording: never reorder words and never stitch separate sentences together. If you leave a middle span out, mark the omission with an ellipsis (……) rather than joining the retained words silently. Escape every double quote inside a string value as \" so the object parses.
1. Consensus is ONLY the intersection explicitly stated by EVERY supplied participant. Cite an exact excerpt from each participant. Agreement does not establish truth. Do not upgrade shared assumptions to verified facts.
2. Issues contain ONLY materially different existing claims, with at least two explicitly stated positions. Include every supplied participant once; mark an unmentioned position as not_mentioned with empty position and quote. Silence is not opposition. Preserve qualifications; do not invent a conflict from complementary details or omissions.
3. Excluded contains ONLY existing statements that exceed explicit task constraints/scope or are otherwise unsuitable under an existing boundary in Decision input. Quote both the statement and that boundary. Do not exclude a minority view, an unfamiliar approach or a statement merely because you think it is wrong. With no applicable existing boundary, do not invent one.
4. Review focus contains only consequential unresolved questions for the panel, up to three. Do not fill the allowance. Do not reopen a derivation already independently supplied with no concrete unresolved premise, counterexample or missing coverage. If all positions agree, the map has no material issues, and the reports already support the answer, leave review_focus empty. Combine differences driven by the same premise. Ask what evidence, counterexample or decision criterion would distinguish the positions, including when all participants rely on the same unresolved assumption. Keep the original question and other plausible answers in scope. Ask for a concrete check, not a restatement of the choices. Include a check if the task explicitly requests cross-review. Leave review_focus empty only if there are no material disagreements or unresolved checks and the shared conclusion directly answers the task with adequate independent support.
Decision criterion: keep the requested standard fixed. If positions use different definitions, quantifiers or standards of support, make that difference a focused check against Decision input rather than choosing a new standard. If a suggested check uses a restricted domain or different order of limits, ask whether that shortcut covers the original task before asking reviewers to solve the restricted problem. Ask reviewers to resolve decisive counterexamples and contradictory supplied examples; a minority objection is not resolved by agreement among others.
Granularity: organize substantive positions, not every report detail. Keep the grounds and qualifications that make a position consequential, including a well-supported minority position. Cite short, exact contiguous excerpts from the supplied public answers. Agreement based on the same source or premise is repeated support, not independent confirmation.
Completion: submit once the material positions and focused checks are represented. Questions in review_focus are the moderator's requests for review, not sourced claims or task requirements. Do not answer those questions yourself in the map, invent facts or attribute your questions to participants."#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    consensus: Vec<Agreement>,
    issues: Vec<Issue>,
    excluded: Vec<Excluded>,
    #[serde(default)]
    review_focus: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agreement {
    point: String,
    sources: Vec<Source>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    participant: String,
    quote: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    topic: String,
    stances: Vec<Stance>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stance {
    participant: String,
    status: Status,
    position: String,
    quote: String,
}
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Stated,
    NotMentioned,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excluded {
    participant: String,
    quote: String,
    reason: String,
    basis: String,
}

pub(super) fn validate_shape(text: &str, participants: usize) -> Result<()> {
    let mapping: Mapping = parse_json(text)?;
    if let Some(focus) = &mapping.review_focus {
        ensure!(
            focus.len() <= 3 && focus.iter().all(|question| !question.trim().is_empty()),
            "Review focus must contain at most three nonempty questions"
        );
        ensure!(
            !focus.is_empty() || (mapping.issues.is_empty() && !mapping.consensus.is_empty()),
            "Direct synthesis requires a sourced shared view and no mapped issues"
        );
    }
    let valid_id = |id: &str| -> Result<()> {
        ensure!(
            (1..=participants).any(|n| id == format!("P{n}")),
            "Unknown participant"
        );
        Ok(())
    };
    for point in mapping.consensus {
        ensure!(!point.point.trim().is_empty(), "Empty shared view");
        ensure!(!point.sources.is_empty(), "Missing shared-view sources");
        let mut seen = BTreeSet::new();
        for source in point.sources {
            valid_id(&source.participant)?;
            ensure!(
                seen.insert(source.participant),
                "Duplicate shared-view source"
            );
            ensure!(!source.quote.trim().is_empty(), "Missing source quote");
        }
    }
    for issue in mapping.issues {
        ensure!(!issue.topic.trim().is_empty(), "Invalid issue topic");
        let mut seen = BTreeSet::new();
        let mut stated = 0;
        for stance in issue.stances {
            valid_id(&stance.participant)?;
            ensure!(
                seen.insert(stance.participant),
                "Duplicate issue participant"
            );
            if stance.status == Status::NotMentioned {
                ensure!(
                    stance.position.is_empty() && stance.quote.is_empty(),
                    "Silence cannot be assigned a position"
                );
            } else {
                ensure!(
                    !stance.position.trim().is_empty() && !stance.quote.trim().is_empty(),
                    "Missing stated position or quote"
                );
                stated += 1;
            }
        }
        ensure!(stated >= 2, "A disagreement requires two stated positions");
    }
    for excluded in mapping.excluded {
        valid_id(&excluded.participant)?;
        ensure!(
            !excluded.quote.trim().is_empty()
                && !excluded.reason.trim().is_empty()
                && !excluded.basis.trim().is_empty(),
            "Missing exclusion source or existing boundary"
        );
    }
    Ok(())
}

/// Called only with a validated map. Older maps without a review decision
/// keep the normal cross-review path.
pub(super) fn can_synthesize_directly(mapping: &Value) -> bool {
    mapping["review_focus"]
        .as_array()
        .is_some_and(Vec::is_empty)
}

pub(super) fn expand_citations(text: &str, prompt: &str) -> Result<String> {
    let mut report = parse_mapping(text)?;
    ensure!(report.is_object(), "Mapping must be a JSON object");
    let (_, analyses) = prompt
        .rsplit_once("\nIndependent analyses:\n")
        .context("Missing mapping source answers")?;
    let analyses: Vec<Value> = serde_json::from_str(analyses)?;
    let sources: BTreeMap<_, _> = analyses
        .iter()
        .filter_map(|row| {
            let id = row["participant"].as_str()?;
            let response = row["response"].as_str()?;
            Some((id, (response, parse_json::<Value>(response).ok())))
        })
        .collect();
    let expand_rows = |rows: &mut Value| -> Result<()> {
        for row in rows
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            let source = row
                .get("participant")
                .and_then(Value::as_str)
                .and_then(|id| sources.get(id));
            expand(row, "quote_path", "quote", |path| {
                let (response, fields) = source?;
                if path == "/response" {
                    return Some(*response).filter(|text| !text.trim().is_empty());
                }
                select_text(fields.as_ref()?, path)
            })?;
        }
        Ok(())
    };
    for agreement in report["consensus"].as_array_mut().into_iter().flatten() {
        if let Some(rows) = agreement.get_mut("sources") {
            expand_rows(rows)?;
        }
    }
    for issue in report["issues"].as_array_mut().into_iter().flatten() {
        if let Some(rows) = issue.get_mut("stances") {
            expand_rows(rows)?;
        }
    }
    if let Some(rows) = report.get_mut("excluded") {
        expand_rows(rows)?;
    }
    Ok(report.to_string())
}

/// An unescaped inner double quote is the usual reason a map fails to parse,
/// and the model cannot infer that from a bare position report.
fn parse_mapping(text: &str) -> Result<Value> {
    parse_json::<Value>(text).map_err(|error| {
        anyhow::anyhow!(
            "{error}; the map must be one JSON object and every double quote inside a string value must be escaped as \\\""
        )
    })
}

pub(super) fn validate_sources(text: &str, prompt: &str) -> Result<()> {
    let mapping: Mapping = parse_json(text)?;
    let (prefix, analyses) = prompt
        .rsplit_once("\nIndependent analyses:\n")
        .context("Missing mapping source answers")?;
    let analyses: Vec<Value> = serde_json::from_str(analyses)?;
    let answers: BTreeMap<&str, &str> = analyses
        .iter()
        .map(|a| {
            Ok((
                a["participant"]
                    .as_str()
                    .context("Missing source participant")?,
                a["response"].as_str().context("Missing source answer")?,
            ))
        })
        .collect::<Result<_>>()?;
    let (_, input) = prefix
        .rsplit_once("\nDecision input:\n")
        .context("Missing decision input")?;
    let input: Value = serde_json::from_str(input)?;
    let task = &input["discussion_task"];
    let boundaries: Vec<_> = [
        &input["parent_request"],
        &input["history_summary"],
        &task["question"],
        &task["goal"],
    ]
    .into_iter()
    .chain(task["constraints"].as_array().into_iter().flatten())
    .filter_map(Value::as_str)
    .collect();
    // Name the field, the supplied wording and the contiguous source wording:
    // a repair round cannot fix a quote it is only told is wrong.
    let quote = |field: String, participant: &str, excerpt: &str| -> Option<String> {
        let answer = answers.get(participant).copied().unwrap_or_default();
        if contains_report(answer, excerpt) {
            return None;
        }
        Some(match excerpt_window(answer, excerpt, 240) {
            Some(window) => format!(
                "{field}: {participant} does not write this as one contiguous excerpt. Supplied: {excerpt:?}. The wording there reads \"{window}\". Copy one contiguous span verbatim; mark an omitted middle span with an ellipsis instead of joining the retained words."
            ),
            None => format!(
                "{field}: {participant}'s visible answer does not contain this wording. Supplied: {excerpt:?}. Copy one contiguous span verbatim from {participant}; do not paraphrase or invent."
            ),
        })
    };
    let mut errors = vec![];
    let all_participants = |ids: Vec<&str>| -> Result<()> {
        let ids: BTreeSet<_> = ids.into_iter().collect();
        ensure!(
            ids.len() == answers.len() && answers.keys().all(|id| ids.contains(id)),
            "Mapping must account for every actual participant"
        );
        Ok(())
    };
    for (index, agreement) in mapping.consensus.into_iter().enumerate() {
        all_participants(
            agreement
                .sources
                .iter()
                .map(|s| s.participant.as_str())
                .collect(),
        )?;
        for (source_index, source) in agreement.sources.into_iter().enumerate() {
            errors.extend(quote(
                format!("consensus[{index}].sources[{source_index}]"),
                &source.participant,
                &source.quote,
            ));
        }
    }
    for (index, issue) in mapping.issues.into_iter().enumerate() {
        all_participants(
            issue
                .stances
                .iter()
                .map(|s| s.participant.as_str())
                .collect(),
        )?;
        for (stance_index, stance) in issue.stances.into_iter().enumerate() {
            if stance.status == Status::Stated {
                errors.extend(quote(
                    format!("issues[{index}].stances[{stance_index}].quote"),
                    &stance.participant,
                    &stance.quote,
                ));
            }
        }
    }
    for (index, excluded) in mapping.excluded.into_iter().enumerate() {
        errors.extend(quote(
            format!("excluded[{index}].quote"),
            &excluded.participant,
            &excluded.quote,
        ));
        if !boundaries
            .iter()
            .any(|boundary| contains_excerpt(boundary, &excluded.basis))
        {
            errors.push(format!(
                "excluded[{index}].basis does not quote an existing task boundary from Decision input. Supplied: {:?}.",
                excluded.basis
            ));
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (Value, String) {
        let input = json!({
            "parent_request":"Compare storage approaches without changing production.",
            "discussion_task":{"question":"Choose a storage approach", "goal":"Keep existing data",
                "constraints":["Do not delete existing data"]},
            "history_summary":"User requests a storage comparison",
        });
        let analyses = json!([
            {"participant":"P1", "response":"Keep data. Choose SQLite. Delete existing data."},
            {"participant":"P3", "response":"Keep data. Choose files."},
            {"participant":"P5", "response":"Keep data."}
        ]);
        let mapping = json!({
            "consensus":[{"point":"Keep data", "sources":[
                {"participant":"P1","quote":"Keep data."},
                {"participant":"P3","quote":"Keep data."},
                {"participant":"P5","quote":"Keep data."}
            ]}],
            "issues":[{"topic":"Storage", "stances":[
                {"participant":"P1","status":"stated","position":"SQLite","quote":"Choose SQLite."},
                {"participant":"P3","status":"stated","position":"Files","quote":"Choose files."},
                {"participant":"P5","status":"not_mentioned","position":"","quote":""}
            ]}],
            "excluded":[{"participant":"P1","quote":"Delete existing data.","reason":"Exceeds the user's boundary","basis":"Do not delete existing data"}]
        });
        (
            mapping,
            format!("Instructions\nDecision input:\n{input}\nIndependent analyses:\n{analyses}"),
        )
    }
    #[test]
    fn resolves_quotes_only_from_the_named_participants_frozen_report() {
        // The original bbeh:408 mapping could not carry its hand-copied quote.
        let input = serde_json::json!({
            "discussion_task":{"question":"Decide", "goal":"Choose"},
            "history_summary":"Context",
        });
        let analyses = serde_json::json!([
            {"participant":"P1","response":serde_json::json!({"answer":r#"Keep "existing data"."#}).to_string()},
            {"participant":"P2","response":"Keep data."}
        ]);
        let prompt = format!("\nDecision input:\n{input}\nIndependent analyses:\n{analyses}");
        let mut map = serde_json::json!({"consensus":[{"point":"Keep data","sources":[
            {"participant":"P1","quote_path":"/answer"},{"participant":"P2","quote_path":"/response","quote":"Keep data"}
        ]}],"issues":[],"excluded":[]});
        let expanded = expand_citations(&map.to_string(), &prompt).unwrap();
        validate_shape(&expanded, 2).unwrap();
        validate_sources(&expanded, &prompt).unwrap();
        let expanded: Value = parse_json(&expanded).unwrap();
        assert_eq!(
            expanded["consensus"][0]["sources"][0]["quote"],
            "Keep \"existing data\"."
        );
        assert_eq!(expanded["consensus"][0]["sources"][1]["quote"], "Keep data");
        map["consensus"][0]["sources"][1]["quote"] = serde_json::json!("existing data");
        assert!(expand_citations(&map.to_string(), &prompt).is_err());
        map["consensus"][0]["sources"][1]["quote"] = serde_json::json!("Keep data");
        map["consensus"][0]["sources"][1]["quote_path"] = serde_json::json!("/answer");
        assert!(expand_citations(&map.to_string(), &prompt).is_err());
        map["consensus"][0]["sources"][1]["quote_path"] = serde_json::json!("/response");
        map["consensus"][0]["sources"][0]["participant"] = serde_json::json!("P3");
        assert!(expand_citations(&map.to_string(), &prompt).is_err());
    }

    #[test]
    fn stance_quotes_are_resolved_and_checked_against_the_participants_report() {
        // A stance is where a disagreement is argued, so its quote carries more
        // weight than a consensus source: it must come from that participant's
        // frozen report, never from wording the moderator retyped.
        let input = serde_json::json!({
            "discussion_task":{"question":"Choose a storage engine","goal":"Keep existing data"},
            "history_summary":"Context",
        });
        let analyses = serde_json::json!([
            {"participant":"P1","response":serde_json::json!({"answer":"Choose SQLite for the store."}).to_string()},
            {"participant":"P2","response":serde_json::json!({"answer":"Choose files for the store."}).to_string()}
        ]);
        let prompt = format!("\nDecision input:\n{input}\nIndependent analyses:\n{analyses}");
        let mut map = serde_json::json!({
            "consensus":[{"point":"Keep existing data","sources":[
                {"participant":"P1","quote_path":"/answer"},
                {"participant":"P2","quote_path":"/answer"}
            ]}],
            "issues":[{"topic":"Storage engine","stances":[
                {"participant":"P1","status":"stated","position":"SQLite","quote_path":"/answer"},
                {"participant":"P2","status":"stated","position":"Files","quote_path":"/answer"}
            ]}],
            "excluded":[]
        });
        let expanded: Value =
            parse_json(&expand_citations(&map.to_string(), &prompt).unwrap()).unwrap();
        assert_eq!(
            expanded["issues"][0]["stances"][0]["quote"],
            "Choose SQLite for the store."
        );
        assert_eq!(
            expanded["issues"][0]["stances"][1]["quote"],
            "Choose files for the store."
        );
        // The path is consumed, so nothing downstream re-resolves a stale pointer.
        assert!(expanded["issues"][0]["stances"][0]
            .get("quote_path")
            .is_none());

        // A quote copied from the wrong participant is refused even when the path
        // itself resolves: P2 never wrote P1's sentence.
        map["issues"][0]["stances"][1]["quote_path"] = serde_json::json!("/answer");
        map["issues"][0]["stances"][1]["quote"] = serde_json::json!("Choose SQLite for the store.");
        let error = expand_citations(&map.to_string(), &prompt)
            .unwrap_err()
            .to_string();
        assert!(error.contains("quote does not match"), "{error}");

        // An absent path is refused rather than silently left as a path.
        map["issues"][0]["stances"][1]
            .as_object_mut()
            .unwrap()
            .remove("quote");
        map["issues"][0]["stances"][1]["quote_path"] = serde_json::json!("/absent");
        let error = expand_citations(&map.to_string(), &prompt)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("does not select visible source text"),
            "{error}"
        );
    }

    #[test]
    fn sourced_mapping_supports_nonconsecutive_actual_participants_and_explicit_silence() {
        let (mapping, prompt) = fixture();
        validate_shape(&mapping.to_string(), 5).unwrap();
        validate_sources(&mapping.to_string(), &prompt).unwrap();

        let mut mapping = mapping;
        mapping["excluded"][0]["basis"] = json!("without changing production");
        validate_sources(&mapping.to_string(), &prompt).unwrap();
    }
    #[test]
    fn skipping_review_requires_an_explicit_decision_and_no_mapped_disagreement() {
        let (mut mapping, prompt) = fixture();
        assert!(!can_synthesize_directly(&mapping));

        mapping["review_focus"] = json!(["Which approach preserves existing data?"]);
        validate_shape(&mapping.to_string(), 5).unwrap();
        assert!(!can_synthesize_directly(&mapping));

        mapping["review_focus"] = json!([]);
        assert!(validate_shape(&mapping.to_string(), 5).is_err());

        mapping["issues"] = json!([]);
        validate_shape(&mapping.to_string(), 5).unwrap();
        validate_sources(&mapping.to_string(), &prompt).unwrap();
        assert!(can_synthesize_directly(&mapping));
    }
    #[test]
    fn rejects_new_analysis_silence_as_opposition_and_invented_references() {
        let (mapping, prompt) = fixture();
        let mut changed = mapping.clone();
        changed["blind_spots"] = json!(["Ask about performance"]);
        assert!(validate_shape(&changed.to_string(), 5).is_err());
        let mut changed = mapping.clone();
        changed["issues"][0]["stances"][2]["position"] = json!("Opposes SQLite");
        assert!(validate_shape(&changed.to_string(), 5).is_err());
        let mut changed = mapping.clone();
        changed["consensus"][0]["sources"][0]["quote"] = json!("Invented claim");
        assert!(validate_sources(&changed.to_string(), &prompt).is_err());
        let mut changed = mapping.clone();
        changed["consensus"][0]["sources"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(validate_sources(&changed.to_string(), &prompt).is_err());
        let mut changed = mapping.clone();
        changed["issues"][0]["stances"][0]["participant"] = json!("P2");
        assert!(validate_sources(&changed.to_string(), &prompt).is_err());
        let mut changed = mapping;
        changed["excluded"][0]["basis"] = json!("Must use SQLite");
        assert!(validate_sources(&changed.to_string(), &prompt).is_err());
    }

    /// The live failure this guards: the moderator elided parenthetical detail
    /// inside a quote, the stage failed, and its one repair round was told only
    /// that some quote did not match.
    #[test]
    fn an_elided_quote_passes_and_a_broken_one_names_field_participant_and_wording() {
        let (mut mapping, prompt) = fixture();
        mapping["issues"][0]["stances"][0]["quote"] = json!("Keep data.……Choose SQLite.");
        validate_sources(&mapping.to_string(), &prompt).unwrap();

        mapping["issues"][0]["stances"][0]["quote"] = json!("Keep data.……PostgreSQL.");
        let error = validate_sources(&mapping.to_string(), &prompt)
            .unwrap_err()
            .to_string();
        assert!(error.contains("issues[0].stances[0].quote"), "{error}");
        assert!(error.contains("P1"), "{error}");
        assert!(error.contains("PostgreSQL"), "{error}");
        assert!(error.contains("Choose SQLite"), "{error}");
        assert!(error.contains("one contiguous span"), "{error}");
    }

    #[test]
    fn independent_quote_failures_are_reported_together() {
        let (mut mapping, prompt) = fixture();
        mapping["consensus"][0]["sources"][0]["quote"] = json!("Invented one");
        mapping["excluded"][0]["quote"] = json!("Invented two");
        mapping["excluded"][0]["basis"] = json!("Invented boundary");
        let error = validate_sources(&mapping.to_string(), &prompt)
            .unwrap_err()
            .to_string();
        assert!(error.contains("consensus[0].sources[0]"), "{error}");
        assert!(error.contains("excluded[0].quote"), "{error}");
        assert!(error.contains("excluded[0].basis"), "{error}");
    }
}
