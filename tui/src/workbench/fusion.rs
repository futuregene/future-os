//! Compact terminal projection; original records remain available by step ID.
use super::i18n::{t, Key, Language};
use serde_json::Value;
use std::collections::BTreeMap;

const LEGACY_PANEL_MODELS: [&str; 3] = [
    "future/deepseek-flash",
    "future/glm-5.3-flash",
    "future/qwen3.7-plus",
];

fn state(step: &Value) -> Key {
    if step["failure_kind"] == "budget_reserved" {
        return Key::FusionSkipped;
    }
    match step["status"].as_str().unwrap_or_default() {
        "starting" | "running" => Key::FusionThinking,
        "completed" if !step["report_quality"].is_null() => Key::FusionModelPartial,
        "completed" => Key::FusionThought,
        "skipped" => Key::FusionSkipped,
        "cancelled" => Key::FusionStopped,
        "interrupted" => Key::FusionThinkInterrupted,
        "failed" => {
            let error = step["error"].as_str().unwrap_or_default().to_lowercase();
            if step["failure_kind"] == "timeout"
                || error.contains("timed out")
                || error.contains("timeout")
            {
                Key::FusionTimeout
            } else if step["failure_kind"] == "output_limit"
                || error.contains("output_limit")
                || error.contains("finish_length")
            {
                Key::FusionOutputLimit
            } else {
                Key::FusionThinkFailed
            }
        }
        _ => Key::FusionWaiting,
    }
}
pub(super) fn progress(data: &Value, lang: Language) -> String {
    let phases = ["analyzing", "issue_mapping", "reviewing", "synthesizing"];
    let phase = data["run"]["phase"].as_str().unwrap_or("preparing");
    let index = phases.iter().position(|p| *p == phase);
    let status = data["run"]["status"].as_str().unwrap_or_default();
    let terminal = matches!(status, "completed" | "failed" | "cancelled" | "interrupted");
    let label = match status {
        "completed" => Key::FusionComplete,
        "failed" => Key::FusionFailed,
        "cancelled" => Key::FusionCancelled,
        "interrupted" => Key::FusionInterrupted,
        _ => match phase {
            "preflight" => Key::FusionChecking,
            "analyzing" => Key::FusionAnalyzing,
            "issue_mapping" => Key::FusionMapping,
            "reviewing" => Key::FusionReviewing,
            "synthesizing" => Key::FusionSummarizing,
            _ => Key::FusionPreparing,
        },
    };
    let report = &data["run"]["report"];
    let contains_phase = |field: &str, phase: &str| {
        report[field]
            .as_array()
            .is_some_and(|values| values.iter().any(|value| value == phase))
    };
    let bar = (0..4)
        .map(|n| {
            if contains_phase("skipped_phases", phases[n]) {
                "...."
            } else if contains_phase("completed_phases", phases[n])
                || (report.is_null()
                    && (status == "completed" || index.is_some_and(|index| n < index)))
            {
                "===="
            } else if Some(n) == index {
                ">>>>"
            } else {
                "----"
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = format!("{}  [{bar}]", t(lang, label));
    let mut latest = BTreeMap::new();
    for step in data["steps"].as_array().into_iter().flatten() {
        let key = format!("{}:{}", step["phase"], step["participant"]);
        let replace = latest
            .get(&key)
            .is_none_or(|old: &&Value| step["attempt"].as_i64() >= old["attempt"].as_i64());
        if replace {
            latest.insert(key, step);
        }
    }
    let config = serde_json::from_value::<future_fusion::Configuration>(
        data["run"]["configuration"].clone(),
    )
    .ok();
    let roles = if let Some(config) = config {
        let mut roles = vec![(
            Some("moderator".to_string()),
            config.moderator.model,
            Some(t(lang, Key::FusionMainRole).to_string()),
        )];
        roles.extend(config.panel.into_iter().enumerate().map(|(index, model)| {
            (
                Some(format!("P{}", index + 1)),
                model.model,
                Some(super::i18n::render(
                    lang,
                    Key::FusionParticipantRole,
                    &[&(index + 1).to_string()],
                )),
            )
        }));
        roles
    } else {
        LEGACY_PANEL_MODELS
            .iter()
            .map(|model| (None, model.to_string(), None))
            .collect()
    };
    for (participant, model, role) in roles {
        let mut steps = latest
            .values()
            .copied()
            .filter(|s| {
                s["model"].as_str() == Some(model.as_str())
                    && participant
                        .as_deref()
                        .is_none_or(|participant| s["participant"].as_str() == Some(participant))
            })
            .collect::<Vec<_>>();
        steps.sort_by_key(|s| s["started_at"].as_i64());
        let current = steps
            .iter()
            .copied()
            .rfind(|s| s["phase"].as_str() == Some(phase));
        let mut key = current
            .or_else(|| steps.last().copied())
            .map(state)
            .unwrap_or(Key::FusionWaiting);
        if !terminal && matches!(phase, "analyzing" | "reviewing") && current.is_none() {
            key = Key::FusionWaiting;
        }
        if terminal && matches!(key, Key::FusionThinking | Key::FusionWaiting) {
            key = if status == "cancelled" {
                Key::FusionStopped
            } else {
                Key::FusionThinkInterrupted
            };
        }
        let lost_a_phase = steps.iter().any(|s| {
            matches!(
                state(s),
                Key::FusionThinkFailed
                    | Key::FusionTimeout
                    | Key::FusionOutputLimit
                    | Key::FusionStopped
                    | Key::FusionThinkInterrupted
            )
        });
        if terminal && key == Key::FusionThought && lost_a_phase {
            key = Key::FusionModelPartial;
        }
        if participant.as_deref() == Some("moderator") && key == Key::FusionThinkInterrupted {
            key = Key::FusionThinkFailed;
        }
        let name = match model.as_str() {
            "future/deepseek-flash" => "DeepSeek Flash",
            "future/glm-5.3-flash" => "GLM 5.3 Flash",
            "future/qwen3.7-plus" => "Qwen 3.7 Plus",
            _ => &model,
        };
        let role = role.map(|role| format!("{role} · ")).unwrap_or_default();
        text.push_str(&format!("\n{role}{name} · {}", t(lang, key)));
    }
    let reasons = report["degradations"].as_array();
    let has =
        |code: &str| reasons.is_some_and(|items| items.iter().any(|item| item["code"] == code));
    let mut notices = vec![];
    if !report.is_null() {
        if status == "failed" {
            notices.push(Key::FusionNoConclusion);
        }
        if has("moderator_unavailable") || has("moderator_failed") {
            notices.push(Key::FusionModeratorFailed);
        } else if has("no_participants") {
            notices.push(Key::FusionNoParticipants);
        } else if has("provider_unavailable") {
            notices.push(Key::FusionProviderUnavailable);
        } else if has("single_participant") {
            notices.push(Key::FusionSingleParticipant);
        } else if [
            "participant_failed",
            "participant_unavailable",
            "participants_reduced",
            "reviews_reduced",
            "no_reviews",
        ]
        .iter()
        .any(|code| has(code))
        {
            notices.push(Key::FusionReducedParticipation);
        }
        if has("report_unvalidated") || has("report_truncated") {
            notices.push(Key::FusionReportUnvalidated);
        }
        if has("summary_budget_reserved") {
            notices.push(Key::FusionBudgetReserved);
        } else if has("mapping_invalid") {
            notices.push(Key::FusionDirectReview);
        }
        if status == "failed"
            && report["available_results"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        {
            notices.push(Key::FusionMaterialsRetained);
        }
    }
    if terminal
        && notices.is_empty()
        && data["run"]["completeness"]
            .as_str()
            .is_some_and(|v| v != "full")
    {
        notices.push(Key::FusionPartial);
    }
    for key in notices {
        text.push_str(&format!("\n{}", t(lang, key)));
    }

    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn retained_report_is_partial_not_failed() {
        let step = serde_json::json!({"status":"completed","report_quality":{"validation_errors":["quote"],"source_run_id":"kept"}});
        assert!(matches!(
            super::state(&step),
            super::Key::FusionModelPartial
        ));
    }

    use super::*;
    use serde_json::json;

    /// One step record as the agent writes it: the projection reads `status`,
    /// `failure_kind`, `error`, `phase`, `participant`, `attempt` and `model`.
    fn step(phase: &str, participant: &str, status: &str, attempt: i64) -> Value {
        step_of("future/glm-5.3-flash", phase, participant, status, attempt)
    }

    fn step_of(model: &str, phase: &str, participant: &str, status: &str, attempt: i64) -> Value {
        json!({
            "model": model,
            "phase": phase,
            "participant": participant,
            "status": status,
            "attempt": attempt,
            "started_at": attempt,
        })
    }

    /// A frozen discussion configuration with `panel` as its participant list.
    fn configuration(panel: &[&str]) -> Value {
        let panel: Vec<Value> = panel
            .iter()
            .map(|model| json!({"model": model, "thinking_level": "high"}))
            .collect();
        json!({
            "version": 3,
            "moderator": {"model": "future/deepseek-flash", "thinking_level": "high"},
            "panel": panel,
            "step_timeout_secs": 0,
            "run_timeout_secs": 0,
        })
    }

    fn state_name(step: &Value) -> String {
        format!("{:?}", state(step))
    }

    /// Every status the agent can write has its own projection, and the two
    /// failure reasons are told apart by what the provider said.
    #[test]
    fn every_step_status_and_failure_reason_projects_its_own_state() {
        for (status, want) in [
            ("starting", "FusionThinking"),
            ("running", "FusionThinking"),
            ("completed", "FusionThought"),
            ("skipped", "FusionSkipped"),
            ("cancelled", "FusionStopped"),
            ("interrupted", "FusionThinkInterrupted"),
            ("failed", "FusionThinkFailed"),
            ("something-new", "FusionWaiting"),
        ] {
            let got = state_name(&json!({"status": status}));
            assert_eq!(
                got, want,
                "status {status} should project {want}, got {got}"
            );
        }
        // `budget_reserved` wins over the status: the step never started, so
        // it is skipped even though it is still marked running.
        let reserved = json!({"status": "running", "failure_kind": "budget_reserved"});
        assert_eq!(
            state_name(&reserved),
            "FusionSkipped",
            "a reserved step is skipped"
        );
        // A provider timeout can arrive as the frozen kind, as a sentence, or
        // only as the phrase "timeout" — all three are the same state.
        for failed in [
            json!({"status": "failed", "failure_kind": "timeout"}),
            json!({"status": "failed", "error": "upstream timed out after 60s"}),
            json!({"status": "failed", "error": "request timeout"}),
        ] {
            let got = state_name(&failed);
            assert_eq!(
                got, "FusionTimeout",
                "{failed} should project FusionTimeout, got {got}"
            );
        }
        // An output limit is the *other* failure kind, by kind or by phrase.
        for limited in [
            json!({"status": "failed", "failure_kind": "output_limit"}),
            json!({"status": "failed", "error": "provider said output_limit"}),
            json!({"status": "failed", "error": "finish_length reached"}),
        ] {
            let got = state_name(&limited);
            assert_eq!(
                got, "FusionOutputLimit",
                "{limited} should project FusionOutputLimit, got {got}"
            );
        }
    }

    /// Each phase name is a row of its own, and an unknown one falls back to
    /// "preparing" rather than printing the raw token.
    #[test]
    fn each_phase_paints_its_own_label() {
        for (phase, want) in [
            ("preflight", t(Language::En, Key::FusionChecking)),
            ("analyzing", t(Language::En, Key::FusionAnalyzing)),
            ("issue_mapping", t(Language::En, Key::FusionMapping)),
            ("reviewing", t(Language::En, Key::FusionReviewing)),
            ("synthesizing", t(Language::En, Key::FusionSummarizing)),
            ("preparing", t(Language::En, Key::FusionPreparing)),
            ("not-a-phase", t(Language::En, Key::FusionPreparing)),
        ] {
            let data = json!({"run": {"status": "running", "phase": phase}});
            let text = progress(&data, Language::En);
            let head = format!("{want}  [");
            assert!(
                text.starts_with(&head),
                "phase {phase} should open with {head:?}, got {text:?}"
            );
            assert!(
                !text.contains("not-a-phase"),
                "the raw phase token leaked: {text:?}"
            );
        }
    }

    /// The bar is four cells, one per phase, and each cell says whether that
    /// phase was skipped, finished, is the one running, or is still ahead.
    #[test]
    fn the_bar_marks_skipped_finished_running_and_pending_phases() {
        let data = json!({
            "run": {
                "status": "running",
                "phase": "reviewing",
                "report": {
                    "completed_phases": ["analyzing"],
                    "skipped_phases": ["issue_mapping"],
                },
            },
        });
        let text = progress(&data, Language::En);
        let want = "[==== .... >>>> ----]";
        assert!(
            text.contains(want),
            "the bar should read {want:?}, got {text:?}"
        );

        // A terminal run with no report at all is fully past: every cell is a
        // finished one, none is "running".
        let done = progress(
            &json!({"run": {"status": "completed", "phase": "synthesizing"}}),
            Language::En,
        );
        let want = "[==== ==== ==== ====]";
        assert!(
            done.contains(want),
            "a finished run should read {want:?}, got {done:?}"
        );
    }

    /// A frozen configuration is what names the panel: its own models, its own
    /// roles, and an unknown model keeps the name the provider gave it.
    #[test]
    fn a_frozen_configuration_names_its_participants() {
        let data = json!({
            "run": {
                "status": "running",
                "phase": "analyzing",
                "configuration": configuration(&["future/glm-5.3-flash", "vendor/custom"]),
            },
        });
        let text = progress(&data, Language::En);
        for want in [
            "Moderator · DeepSeek Flash · Waiting",
            "Participant 1 · GLM 5.3 Flash · Waiting",
            "Participant 2 · vendor/custom · Waiting",
        ] {
            assert!(
                text.contains(want),
                "the panel should hold {want:?}, got {text:?}"
            );
        }
        // The three legacy names belong to the no-configuration fallback only.
        assert!(
            !text.contains("Qwen 3.7 Plus"),
            "a configured panel must not gain a legacy row: {text:?}"
        );
    }

    /// Without a configuration the projection still names the three legacy
    /// panel models — that is what a discussion recorded before `configuration`
    /// existed can be read from.
    #[test]
    fn a_run_without_a_configuration_falls_back_to_the_legacy_panel() {
        let text = progress(
            &json!({"run": {"status": "running", "phase": "analyzing"}}),
            Language::En,
        );
        for want in ["DeepSeek Flash", "GLM 5.3 Flash", "Qwen 3.7 Plus"] {
            assert!(
                text.contains(want),
                "the legacy panel should hold {want:?}, got {text:?}"
            );
        }
        assert!(
            !text.contains("Participant 1"),
            "a legacy row carries no participant role: {text:?}"
        );
    }

    /// A step that has not reached the running phase yet is "waiting", not the
    /// state of the phase it did reach.
    #[test]
    fn a_participant_with_nothing_in_the_running_phase_is_waiting() {
        let data = json!({
            "run": {"status": "running", "phase": "reviewing"},
            "steps": [step("analyzing", "P2", "completed", 0)],
        });
        let text = progress(&data, Language::En);
        let want = "GLM 5.3 Flash · Waiting";
        assert!(
            text.contains(want),
            "analyzing is past, reviewing has no step: {want:?} expected, got {text:?}"
        );
        assert!(
            !text.contains("Thinking complete"),
            "the earlier phase leaked into this one: {text:?}"
        );
    }

    /// A stopped run must not leave rows saying "thinking": a live step is
    /// projected as stopped, and one that was never filed as interrupted.
    #[test]
    fn a_cancelled_run_turns_its_live_rows_into_stopped() {
        let data = json!({
            "run": {
                "status": "cancelled",
                "phase": "reviewing",
                "configuration": configuration(&["future/glm-5.3-flash"]),
            },
            "steps": [step("reviewing", "P1", "running", 0)],
        });
        let text = progress(&data, Language::En);
        for want in [
            "Moderator · DeepSeek Flash · Stopped",
            "Participant 1 · GLM 5.3 Flash · Stopped",
        ] {
            assert!(
                text.contains(want),
                "a cancelled run should read {want:?}, got {text:?}"
            );
        }
    }

    #[test]
    fn failed_participant_is_visible_in_a_completed_discussion() {
        let data = serde_json::json!({"run":{"status":"completed","phase":"synthesizing","completeness":"partial"},"steps":[{"model":"future/glm-5.3-flash","phase":"reviewing","participant":"P2","status":"failed","error":"Fusion model timed out","attempt":0,"started_at":1}]});
        let summary = progress(&data, Language::Zh);
        assert!(summary.contains("GLM 5.3 Flash · 思考超时"));
        assert!(summary.contains("部分模型未完成讨论"));
        assert!(!summary.contains("started_at"));
    }
    #[test]
    fn skipped_phases_and_missing_conclusion_have_distinct_projection() {
        let data = serde_json::json!({"run":{"status":"failed","phase":"synthesizing","completeness":"none","report":{"completed_phases":["analyzing"],"skipped_phases":["issue_mapping","reviewing"],"degradations":[{"code":"moderator_failed"}],"available_results":[{"text":"analysis"}]}},"steps":[{"model":"future/glm-5.3-flash","phase":"analyzing","participant":"P2","status":"skipped","attempt":0,"started_at":1}]});
        let text = progress(&data, Language::Zh);
        assert!(text.contains("[==== .... .... >>>>]"));
        assert!(text.contains("GLM 5.3 Flash · 已跳过"));
        assert!(text.contains("本次未产出综合结论。"));
        assert!(text.contains("主持人不可用，未自动更换模型。"));
        assert!(text.contains("已有分析与降级原因已保留"));
    }

    /// An interrupted moderator has no "partly complete" reading: the run has
    /// no conclusion to belong to, so the row says the thinking failed.
    #[test]
    fn an_interrupted_moderator_is_reported_as_a_failure() {
        let data = json!({
            "run": {
                "status": "running",
                "phase": "analyzing",
                "configuration": configuration(&["future/glm-5.3-flash"]),
            },
            "steps": [step_of("future/deepseek-flash", "analyzing", "moderator", "interrupted", 0)],
        });
        let text = progress(&data, Language::En);
        let want = "Moderator · DeepSeek Flash · Thinking failed";
        assert!(
            text.contains(want),
            "an interrupted moderator should read {want:?}, got {text:?}"
        );
    }

    /// A participant whose running phase finished still reads "partially
    /// complete" when an earlier attempt of it failed — the row must not claim
    /// a clean result for a model that lost a phase.
    #[test]
    fn a_participant_that_lost_an_earlier_phase_is_partially_complete() {
        let data = json!({
            "run": {
                "status": "completed",
                "phase": "analyzing",
                "configuration": configuration(&["future/glm-5.3-flash"]),
            },
            "steps": [
                step("analyzing", "P1", "completed", 1),
                step("reviewing", "P1", "failed", 0),
            ],
        });
        let text = progress(&data, Language::En);
        let want = "Participant 1 · GLM 5.3 Flash · Partially complete";
        assert!(
            text.contains(want),
            "a lost phase should read {want:?}, got {text:?}"
        );

        // Any of the four bad states loses the phase, not only `failed`: the
        // row must not read as a clean thought for any of them.
        for (status, error) in [
            ("failed", None),
            ("failed", Some("upstream timed out")),
            ("cancelled", None),
            ("interrupted", None),
        ] {
            let mut lost = step("reviewing", "P1", status, 0);
            if let Some(error) = error {
                lost["error"] = json!(error);
            }
            let data = json!({
                "run": {
                    "status": "completed",
                    "phase": "analyzing",
                    "configuration": configuration(&["future/glm-5.3-flash"]),
                },
                "steps": [step("analyzing", "P1", "completed", 1), lost],
            });
            let text = progress(&data, Language::En);
            assert!(
                text.contains(want),
                "a {status} phase ({error:?}) should read {want:?}, got {text:?}"
            );
        }
    }

    /// Every degradation code the report can carry has a sentence of its own;
    /// the codes that only say "fewer participants" share one.
    #[test]
    fn every_degradation_code_reaches_its_own_notice() {
        for (code, key) in [
            ("moderator_unavailable", Key::FusionModeratorFailed),
            ("moderator_failed", Key::FusionModeratorFailed),
            ("no_participants", Key::FusionNoParticipants),
            ("provider_unavailable", Key::FusionProviderUnavailable),
            ("single_participant", Key::FusionSingleParticipant),
            ("participant_failed", Key::FusionReducedParticipation),
            ("participant_unavailable", Key::FusionReducedParticipation),
            ("participants_reduced", Key::FusionReducedParticipation),
            ("reviews_reduced", Key::FusionReducedParticipation),
            ("no_reviews", Key::FusionReducedParticipation),
            ("report_unvalidated", Key::FusionReportUnvalidated),
            ("report_truncated", Key::FusionReportUnvalidated),
            ("summary_budget_reserved", Key::FusionBudgetReserved),
            ("mapping_invalid", Key::FusionDirectReview),
        ] {
            let data = json!({
                "run": {
                    "status": "running",
                    "phase": "synthesizing",
                    "report": {"degradations": [{"code": code}]},
                },
            });
            let text = progress(&data, Language::En);
            let want = t(Language::En, key);
            assert!(
                text.contains(want),
                "degradation {code} should render {want:?}, got {text:?}"
            );
        }
    }

    /// A report with no degradations of its own still speaks when the run is
    /// incomplete: "some models did not finish" is the fallback sentence, and
    /// it is not repeated once a specific degradation has said it.
    #[test]
    fn an_incomplete_run_without_degradations_says_what_is_missing() {
        let plain = progress(
            &json!({"run": {"status": "completed", "phase": "synthesizing", "completeness": "partial"}}),
            Language::En,
        );
        let want = t(Language::En, Key::FusionPartial);
        assert!(
            plain.contains(want),
            "an incomplete run should read {want:?}, got {plain:?}"
        );

        let explained = progress(
            &json!({
                "run": {
                    "status": "completed",
                    "phase": "synthesizing",
                    "completeness": "partial",
                    "report": {"degradations": [{"code": "no_reviews"}]},
                },
            }),
            Language::En,
        );
        let said = t(Language::En, Key::FusionReducedParticipation);
        assert!(
            explained.contains(said),
            "the specific notice should be there: {explained:?}"
        );
        assert!(
            !explained.contains(want),
            "a named degradation replaces {want:?}, got {explained:?}"
        );
    }
}
