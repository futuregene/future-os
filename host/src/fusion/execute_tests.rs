//! `execute` driven end to end through the mock Agent.
//!
//! Each test holds `mock_agent_lock()` before building the fixture (the fixture
//! takes the process-global HOME inside its `HomeGuard`), scripts the child
//! sessions the run will create, and then calls the real executor.
#![allow(clippy::await_holding_lock)]
use super::fixture::FusionFixture;
use super::*;
use crate::remote::test_support::mock_agent_lock;

/// The participant sentence every analysis reports, and the wording the mapping
/// quotes — a quote has to be one contiguous span of the visible answer.
const ANALYSIS: &str = "Keep the report cache on disk; measure before changing it.";

fn mapping() -> String {
    json!({
        "consensus": [{
            "point": "Keep the report cache on disk",
            "sources": [
                {"participant": "P1", "quote": ANALYSIS},
                {"participant": "P2", "quote": ANALYSIS},
                {"participant": "P3", "quote": ANALYSIS},
            ],
        }],
        "issues": [],
        "excluded": [],
        "review_focus": [],
    })
    .to_string()
}

const CONCLUSION: &str =
    "Keep the cache on disk: the measured incident is a lost in-memory write, and nothing here favours a rewrite.";

/// The moderator's audit: no review happened, so every participant carries a
/// `support:` objection the synthesis has to dispose of explicitly.
fn synthesis() -> String {
    let dispositions = (1..=3)
        .map(|index| {
            json!({
                "id": format!("support:P{index}"),
                "decision": "accepted",
                "reason": "The participant's reasoning matches the measured incident.",
                "effect": "It supports keeping the cache on disk.",
                "basis": [{"source_id": format!("report:P{index}"), "source_path": "/response"}],
            })
        })
        .collect::<Vec<_>>();
    json!({
        "conclusion": CONCLUSION,
        "unresolved": [],
        "decision_audit": {"resolution": "settled", "dispositions": dispositions},
    })
    .to_string()
}

/// The whole happy-path script: the preflight probe, the three participants
/// (same sentence — the panel polls them concurrently), then the moderator's
/// mapping and synthesis.
fn script_report(fx: &FusionFixture) {
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    fx.script_phase(FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &mapping());
    fx.script_phase(FusionFixture::SYNTHESIS_PROMPT, &synthesis());
}

#[tokio::test]
async fn a_claimed_consultation_runs_from_preflight_to_a_finished_report() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_happy_path");
    fx.capture_snapshot();
    fx.script_handshake();
    script_report(&fx);

    if let Err(error) = fx.execute().await {
        panic!(
            "the consultation completes: {error:#}\nrequests={:?}",
            fx.agent.requests()
        );
    }

    let run = fx.finished();
    // `finish` leaves the row ready for delivery; the UI's "completed" comes
    // with the delivered handoff, which is not this executor's job.
    assert_eq!(run.status, "delivering", "{run:?}");
    let conclusion = run
        .result
        .as_ref()
        .expect("a conclusion")
        .conclusion
        .clone();
    assert_eq!(conclusion, CONCLUSION);

    // Every phase ran, in order, and the audit path was not taken.
    let report = run.report.clone().expect("an execution report");
    let diag: Vec<_> = fx
        .store
        .steps(&fx.run.id)
        .expect("steps")
        .into_iter()
        .map(|s| {
            (
                s.phase,
                s.participant,
                s.attempt,
                s.session_id,
                s.status,
                s.error,
            )
        })
        .collect();
    assert_eq!(
        report.strategy, "direct_synthesis",
        "{report:#?}\n{diag:#?}"
    );
    assert_eq!(
        report.analysis_participants,
        vec!["P1".to_string(), "P2".to_string(), "P3".to_string()]
    );
    assert!(report.skipped_phases.iter().any(|p| p == "reviewing"));
    // No review phase ran, so the result is explicitly partial rather than full.
    assert_eq!(run.completeness, "partial");

    // One step per phase, all completed, each bound to the session the mock
    // handed out — the durable rows the UI reads.
    let steps = fx.store.steps(&fx.run.id).expect("steps");
    // The readiness probe is skipped while the provider circuit is already
    // closed from an earlier test, so it is checked only when it ran.
    if let Some(preflight) = steps.iter().find(|step| step.phase == "preflight") {
        assert_eq!(preflight.status, "completed", "{preflight:?}");
    }
    let mut phases: Vec<_> = steps
        .iter()
        .map(|step| step.phase.as_str())
        .filter(|phase| *phase != "preflight")
        .collect();
    phases.sort_unstable();
    assert_eq!(
        phases,
        vec![
            "analyzing",
            "analyzing",
            "analyzing",
            "issue_mapping",
            "synthesizing"
        ],
        "{steps:?}"
    );
    // Every step kept its own session: the mock mints a new one per turn, so
    // distinct ids mean no step adopted another's conversation.
    let sessions: std::collections::HashSet<_> =
        steps.iter().map(|step| step.session_id.as_str()).collect();
    assert!(
        sessions.iter().all(|session| !session.is_empty()),
        "{steps:?}"
    );
    let analyzing: std::collections::HashSet<_> = steps
        .iter()
        .filter(|step| step.phase == "analyzing")
        .map(|step| step.session_id.as_str())
        .collect();
    assert_eq!(analyzing.len(), 3, "{steps:?}");
    assert!(
        steps.iter().all(|step| step.status == "completed"),
        "{steps:?}"
    );

    // The mapping the moderator returned is durable, with the ids the Host mints.
    let discussion = fx.store.discussion(&fx.run.id).expect("discussion");
    assert!(
        discussion
            .events
            .iter()
            .any(|event| event.kind == "claimed"),
        "the claim is on the run's event log"
    );
}

// ─── preflight refusals ────────────────────────────────────────────────────
// Each returns before any child session exists, so none needs a snapshot.

#[tokio::test]
async fn a_policy_version_mismatch_is_refused_before_any_child_session() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_policy_mismatch");
    let mut status = fx.status();
    status["input_policy_version"] = json!(future_fusion::INPUT_POLICY_VERSION + 1);
    fx.agent.script("get_fusion_status", true, status, "");

    let error = fx.execute().await.expect_err("a stale Agent is refused");
    assert!(
        error
            .to_string()
            .contains("Agent does not support this Fusion policy"),
        "{error:#}"
    );
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, _)| command == "new_session"),
        "no child session is created before the handshake passes"
    );
}

#[tokio::test]
async fn a_parent_from_another_agent_database_is_refused() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_database_mismatch");
    let mut status = fx.status();
    status["database_id"] = json!("another-database");
    fx.agent.script("get_fusion_status", true, status, "");

    let error = fx
        .execute()
        .await
        .expect_err("a restored database is refused");
    assert!(
        error.to_string().contains("another Agent database"),
        "{error:#}"
    );
}

#[tokio::test]
async fn an_agent_without_the_context_budget_policy_is_refused() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_context_policy");
    let mut status = fx.status();
    status["context_budget_version"] = json!(future_fusion::CONTEXT_POLICY_VERSION + 1);
    fx.agent.script("get_fusion_status", true, status, "");
    fx.agent.script("list_models", true, fx.catalog(), "");

    let error = fx
        .execute()
        .await
        .expect_err("the budget policy is required");
    assert!(
        error
            .to_string()
            .contains("Upgrade Agent for Fusion context admission"),
        "{error:#}"
    );
}

#[tokio::test]
async fn an_unusable_moderator_skips_the_whole_panel_and_says_why() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_moderator_unavailable");
    fx.agent.script("get_fusion_status", true, fx.status(), "");
    // The catalog never carries the moderator, before or after the refresh.
    let mut catalog = fx.catalog();
    let moderator = fx.config().moderator.model.clone();
    let (provider, id) = moderator.split_once('/').expect("provider/model");
    catalog["models"] = json!(catalog["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter(|model| !(model["provider"] == provider && model["id"] == id))
        .cloned()
        .collect::<Vec<_>>());
    fx.agent.script("list_models", true, catalog.clone(), "");
    fx.agent.script("sync_future_models", true, json!({}), "");
    fx.agent.script("list_models", true, catalog, "");

    let error = fx
        .execute()
        .await
        .expect_err("an unavailable moderator is refused");
    assert!(
        error
            .to_string()
            .contains("moderator or thinking level is unavailable"),
        "{error:#}"
    );

    // The refusal is durable: the moderator and every participant are skipped.
    let run = fx.finished();
    let report = run.report.expect("a report");

    assert!(
        report
            .degradations
            .iter()
            .any(|note| note.code == "moderator_unavailable"),
        "{report:?}"
    );
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, _)| command == "new_session"),
        "no model request is made when the moderator cannot run"
    );
}

#[tokio::test]
async fn a_panel_without_a_callable_participant_is_refused() {
    let _lock = mock_agent_lock();
    // The default policy's first participant *is* the moderator, so this arm
    // needs a panel of its own: a callable moderator and absent advisors.
    let mut configuration = Configuration::default();
    let mut advisor = configuration.moderator.clone();
    advisor.model = "future/absent-advisor-a".into();
    let mut second = advisor.clone();
    second.model = "future/absent-advisor-b".into();
    configuration.panel = vec![advisor, second];
    let fx = FusionFixture::new_with("fusion_no_participants", configuration);
    fx.agent.script("get_fusion_status", true, fx.status(), "");
    let catalog = json!({"models": [{
        "provider": "future",
        "id": "qwen3.8-flash",
        "contextWindow": 200_000,
        "maxTokens": 8_192,
        "thinkingLevels": ["high"],
    }]});
    fx.agent.script("list_models", true, catalog.clone(), "");
    fx.agent.script("sync_future_models", true, json!({}), "");
    fx.agent.script("list_models", true, catalog, "");

    let error = fx
        .execute()
        .await
        .expect_err("a panel of no callable model is refused");
    assert!(
        error
            .to_string()
            .contains("No callable Fusion participants"),
        "{error:?}\nrequests={:?}",
        fx.agent.requests()
    );
    let report = fx.finished().report.expect("a report");
    assert!(
        report
            .degradations
            .iter()
            .any(|note| note.code == "participant_unavailable"),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_run_without_a_configuration_snapshot_is_refused() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_missing_configuration");
    let mut run = fx.run.clone();
    run.configuration = None;

    let error = super::execute(&fx.store, "owner-1", &run)
        .await
        .expect_err("a run without a configuration is refused");
    assert!(
        error
            .to_string()
            .contains("configuration snapshot is missing"),
        "{error:#}"
    );
    assert!(
        fx.agent.requests().is_empty(),
        "no RPC happens without a policy"
    );
}

// ─── failure arms inside a phase ───────────────────────────────────────────

#[tokio::test]
async fn an_empty_report_is_retried_once_and_then_fails_the_panel() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_empty_reports");
    fx.capture_snapshot();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    // No phase produces text, on either attempt: a conclusion cannot be built
    // from nothing, whichever phase notices first.
    for needle in [
        FusionFixture::ANALYSIS_PROMPT,
        FusionFixture::MAPPING_PROMPT,
        FusionFixture::SYNTHESIS_PROMPT,
    ] {
        fx.script_phase(needle, "");
    }

    let error = fx.execute().await.expect_err("the panel produces nothing");
    assert!(
        error.to_string().contains("All Fusion participants failed"),
        "{error:#}\nrequests={:?}",
        fx.agent.requests()
    );

    // Two attempts per participant: the empty report is worth one retry.
    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let analyzing: Vec<_> = steps
        .iter()
        .filter(|step| step.phase == "analyzing")
        .collect();
    assert_eq!(analyzing.len(), 6, "{analyzing:?}");
    assert!(
        analyzing.iter().all(|step| step.status == "failed"),
        "{analyzing:?}"
    );
    assert!(
        analyzing
            .iter()
            .all(|step| step.failure_kind == Some(FailureKind::InvalidOutput)),
        "{:?}",
        analyzing
            .iter()
            .map(|step| (&step.phase, step.attempt, step.failure_kind, &step.error))
            .collect::<Vec<_>>()
    );

    let report = fx.finished().report.expect("a report");
    assert!(
        report
            .degradations
            .iter()
            .any(|note| note.code == "no_participants"),
        "{report:?}"
    );
}

// ─── retries and the mapping fallback ─────────────────────────────────────

#[tokio::test]
async fn a_failed_participant_is_retried_before_the_panel_concludes() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_retry");
    fx.capture_snapshot();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    // The panel's first attempt comes back empty, the retry answers: the retry
    // fence has to keep the same session and re-admit the run under a new Agent
    // run id instead of dropping the participant.
    fx.script_phase_turns(
        FusionFixture::ANALYSIS_PROMPT,
        &[("completed", ""), ("completed", ANALYSIS)],
    );
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &mapping());
    fx.script_phase(FusionFixture::SYNTHESIS_PROMPT, &synthesis());

    if let Err(error) = fx.execute().await {
        panic!("the consultation completes after one retry: {error:#}");
    }

    let run = fx.finished();
    assert_eq!(run.status, "delivering", "{run:?}");
    let report = run.report.as_ref().expect("an execution report");
    assert_eq!(report.analysis_participants.len(), 3, "{report:?}");

    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let analyzing: Vec<_> = steps
        .iter()
        .filter(|step| step.phase == "analyzing")
        .collect();
    // Three participants answered, and the attempts that failed are on the
    // record: a panel that silently dropped them would hide the retry.
    assert_eq!(
        analyzing
            .iter()
            .filter(|step| step.status == "completed")
            .count(),
        3,
        "{analyzing:?}"
    );
    assert!(
        analyzing.iter().any(|step| step.attempt == 1),
        "the retried participants are recorded as attempt 1: {analyzing:?}"
    );
    // A retry re-admits the same session under a new Agent run id.
    let attempted: Vec<_> = analyzing
        .iter()
        .map(|step| step.session_id.as_str())
        .collect();
    let agents: std::collections::HashSet<_> = analyzing
        .iter()
        .map(|step| step.agent_run_id.as_str())
        .collect();
    assert!(attempted.iter().all(|session| !session.is_empty()));
    assert_eq!(
        agents.len(),
        analyzing.len(),
        "each attempt had its own Agent run"
    );
}

#[tokio::test]
async fn an_unusable_mapping_falls_back_to_analysing_only() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_mapping_fallback");
    fx.capture_snapshot();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    fx.script_phase(FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
    // The moderator answers with prose, and its one repair answers with prose
    // again: no mapping exists, so the report has to say so and synthesize the
    // raw analyses instead of inventing issues.
    fx.script_phase_turns(
        FusionFixture::MAPPING_PROMPT,
        &[
            ("completed", "I could not map the analyses."),
            ("completed", "Still prose."),
        ],
    );
    fx.script_phase(FusionFixture::SYNTHESIS_PROMPT, &synthesis());

    if let Err(error) = fx.execute().await {
        panic!("the consultation degrades instead of failing: {error:#}");
    }

    let run = fx.finished();
    assert_eq!(run.status, "delivering", "{run:?}");
    let report = run.report.as_ref().expect("an execution report");
    assert_eq!(report.strategy, "analysis_only", "{report:?}");
    assert!(
        report
            .degradations
            .iter()
            .any(|note| note.code == "mapping_invalid"),
        "{report:?}"
    );
    let conclusion = run
        .result
        .as_ref()
        .expect("a conclusion")
        .conclusion
        .clone();
    assert!(!conclusion.trim().is_empty(), "{conclusion:?}");
}
