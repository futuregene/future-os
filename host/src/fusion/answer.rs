//! Closed-task answer contract. Validation checks provenance, never a gold answer.
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::Value;

pub(super) const INSTRUCTIONS: &str = r#"Closed answer protocol: return ONLY a JSON object with answer, support, unresolved, and checks:
{"answer":"the complete user-facing answer in exactly the user's requested format","support":"concise public justification, separate from the answer","unresolved":[],"checks":[]}
Encode newlines and control characters inside JSON strings with JSON escapes (for example \n), never raw line breaks inside strings. This is a full-parent answer-only task. The backend will deliver answer verbatim; no later model will re-solve or reformat it. Include any requested FINAL_ANSWER line in answer itself. For a single selection from explicitly labeled options, use only the exact displayed identifier on the final answer line by default, preserving its punctuation and case. Include the option text there only when the user requests that format. Keep rationale and other detail in support unless an explanation is requested in the user-facing answer. When a condition changes the result, make it visible in the user-facing answer if the requested format allows, and record it in support. If the supplied constraints rule out all solutions, report that conclusion in the requested format. Never select a guessed value just to satisfy a numeric format. Keep actual uncertainty visible when the task cannot be determined.
In support, distinguish what is established from what is only compatible. For every selected claim, ask whether another model of the supplied facts could make it false. If so, it is not established unless the task explicitly asks for possible outcomes. Do not infer unknown attributes from entity labels or their spelling. Treat conditional antecedents as proof obligations; priority alone does not satisfy them. Give only the decisive derivation, not an exhaustive investigation or a recap of every rule.
checks contains only consequential source checks. Each check has claim, quote, assessment (supports|does_not_establish|contradicts), and effect. quote must be a short exact excerpt from parent_request (or question if no parent_request), or the backend-provided previous_input original request when explicitly reopening a decision, not from a prior assistant assertion. Explain what the excerpt actually establishes and what it leaves unknown. Assumptions and conditional implications cannot silently become observations. Resolve source mistakes before publishing answer; repeating an advisor's assertion is not a check. Participants may leave checks empty; the final moderator must include at least one decisive source check. unresolved lists only gaps that actually prevent the supported answer or change its applicability. Return an empty array when none remain."#;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    #[serde(default)]
    pub decision_audit: Option<super::deliberation::Audit>,
    pub answer: String,
    pub support: String,
    pub unresolved: Vec<String>,
    pub checks: Vec<Check>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    claim: String,
    quote: String,
    assessment: Assessment,
    effect: String,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Assessment {
    Supports,
    DoesNotEstablish,
    Contradicts,
}

pub(super) fn parse(text: &str) -> Result<Answer> {
    future_fusion::parse_json(text)
}

#[cfg(test)]
pub(super) fn validate(text: &str, task: &str, final_report: bool) -> Result<()> {
    validate_sources(text, &[task], final_report)
}

pub(super) fn validate_sources(text: &str, tasks: &[&str], final_report: bool) -> Result<()> {
    let answer = parse(text)?;
    let _ = &answer.decision_audit;
    ensure!(
        !answer.answer.trim().is_empty(),
        "Missing user-facing answer"
    );
    ensure!(
        !answer.support.trim().is_empty(),
        "Missing public justification"
    );
    ensure!(
        !final_report || !answer.checks.is_empty(),
        "Final answer requires a decisive source check against the original request"
    );
    ensure!(
        answer.unresolved.iter().all(|s| !s.trim().is_empty()),
        "Empty unresolved item"
    );
    for check in answer.checks {
        ensure!(
            !check.claim.trim().is_empty() && !check.effect.trim().is_empty(),
            "Source check must identify the claim and its effect on the answer"
        );
        ensure!(tasks.iter().any(|task| super::quotes::contains(task, &check.quote)), "Source check quote is not present in the preserved request; do not use an assistant claim as a supplied fact: {}", check.quote);
        match check.assessment {
            Assessment::Supports | Assessment::DoesNotEstablish | Assessment::Contradicts => {}
        }
    }
    Ok(())
}

pub(super) fn public_text(report: Answer) -> String {
    let checks = report
        .checks
        .into_iter()
        .map(|c| {
            format!(
                "Claim: {}\nSource quote: {}\nAssessment: {:?}\nEffect: {}",
                c.claim, c.quote, c.assessment, c.effect
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Answer:\n{}\nPublic support:\n{}\nUnresolved:\n{}\nSource checks:\n{}",
        report.answer,
        report.support,
        report.unresolved.join("\n"),
        checks
    )
}

/// Agreement is a scheduling shortcut; synthesis must still audit source support.
pub(super) fn clear_agreement(analyses: &[Value], expected: usize) -> bool {
    if analyses.len() != expected || analyses.len() < 2 {
        return false;
    }
    let reports: Option<Vec<_>> = analyses
        .iter()
        .map(|item| {
            if item["forwarded_truncated"] == true
                || item["validation_errors"]
                    .as_array()
                    .is_some_and(|v| !v.is_empty())
            {
                return None;
            }
            parse(item["response"].as_str()?).ok()
        })
        .collect();
    let Some(reports) = reports else {
        return false;
    };
    reports
        .iter()
        .all(|r| r.unresolved.is_empty() && r.answer.trim() == reports[0].answer.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn source_checks_cannot_quote_an_advisor_as_the_original_task() {
        let mut value = json!({"answer":"result", "support":"a derivation", "unresolved":[], "checks":[{"claim":"value supplied", "quote":"invented value", "assessment":"supports", "effect":"choose result"}]});
        assert!(validate(&value.to_string(), "If a value is supplied, use it.", true).is_err());
        value["checks"][0]["quote"] = json!("If a value is supplied, use it.");
        value["checks"][0]["assessment"] = json!("does_not_establish");
        assert!(validate(&value.to_string(), "If a value is supplied, use it.", true).is_ok());
        value["checks"] = json!([]);
        assert!(validate(&value.to_string(), "task", true).is_err());
        assert!(validate(&value.to_string(), "task", false).is_ok());
    }
    #[test]
    fn reopened_checks_can_quote_the_backend_inherited_request_but_not_join_sources() {
        let mut value = json!({"answer":"result","support":"derivation","unresolved":[],"checks":[{"claim":"prior premise","quote":"Original premise","assessment":"supports","effect":"Keep result"}]});
        validate_sources(&value.to_string(), &["Follow up", "Original premise"], true).unwrap();
        assert!(validate_sources(&value.to_string(), &["Follow up"], true).is_err());
        value["checks"][0]["quote"] = json!("Follow up Original premise");
        assert!(
            validate_sources(&value.to_string(), &["Follow up", "Original premise"], true).is_err()
        );
    }

    #[test]
    fn the_public_form_keeps_the_answer_support_gaps_and_each_source_check_apart() {
        // This is what the parent agent receives in place of the JSON. A reader
        // must be able to tell the answer from its justification, and every
        // source check must carry its claim, excerpt, verdict and effect.
        let value = json!({"answer":"Choose SQLite.", "support":"It keeps the existing file.",
            "unresolved":["Backup window"],
            "checks":[{"claim":"Existing data must survive", "quote":"Do not delete existing data",
                "assessment":"supports", "effect":"Rules out a rewrite"}]});
        let text = public_text(parse(&value.to_string()).unwrap());
        assert_eq!(
            text,
            "Answer:\nChoose SQLite.\nPublic support:\nIt keeps the existing file.\nUnresolved:\nBackup window\nSource checks:\nClaim: Existing data must survive\nSource quote: Do not delete existing data\nAssessment: Supports\nEffect: Rules out a rewrite"
        );
        // With nothing to report the sections stay present but empty, so a
        // missing support or unresolved list is visible rather than silent.
        let bare = json!({"answer":"Choose SQLite.", "support":"Derivation.",
            "unresolved":[], "checks":[]});
        let text = public_text(parse(&bare.to_string()).unwrap());
        assert_eq!(
            text,
            "Answer:\nChoose SQLite.\nPublic support:\nDerivation.\nUnresolved:\n\nSource checks:\n"
        );
    }

    #[test]
    fn unresolved_reduced_or_invalid_reports_cannot_shortcut_review() {
        let report = json!({"answer":"answer", "support":"independent derivation", "unresolved":[], "checks":[]}).to_string();
        let mut reports = vec![
            json!({"response":report,"validation_errors":[]}),
            json!({"response":report,"validation_errors":[]}),
        ];
        assert!(clear_agreement(&reports, 2));
        assert!(!clear_agreement(&reports, 3));
        reports[1]["validation_errors"] = json!(["source mismatch"]);
        assert!(!clear_agreement(&reports, 2));
        reports[1]["validation_errors"] = json!([]);
        reports[1]["response"] = json!(json!({"answer":"answer","support":"derivation","unresolved":["missing condition"],"checks":[]}).to_string());
        assert!(!clear_agreement(&reports, 2));
    }
}
