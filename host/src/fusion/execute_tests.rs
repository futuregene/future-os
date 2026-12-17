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
async fn a_moderator_without_a_provider_separator_is_not_a_callable_model() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_malformed_moderator");
    let mut run = fx.run.clone();
    run.configuration
        .as_mut()
        .expect("configuration")
        .moderator
        .model = "not-a-provider-and-model".into();
    fx.agent.script("get_fusion_status", true, fx.status(), "");
    fx.agent.script("list_models", true, fx.catalog(), "");

    let error = super::execute(&fx.store, super::fixture::OWNER, &run)
        .await
        .expect_err("an unqualified moderator id is not callable");

    assert!(
        error
            .to_string()
            .contains("moderator or thinking level is unavailable"),
        "{error:#}"
    );
    assert!(fx
        .agent
        .requests()
        .iter()
        .all(|(command, _)| command != "new_session"));
    let report = fx.finished().report.expect("durable report");
    assert!(report
        .degradations
        .iter()
        .any(|note| note.code == "moderator_unavailable"));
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

// ─── a panel that cross-reviews ────────────────────────────────────────────
// `can_synthesize_directly` fires whenever the map's `review_focus` is empty, so
// a map with a focus question is the only way a default-suite run enters the
// `reviewing` branch. The advisors below really disagree, and the map quotes
// each of them: a map that quoted one shared sentence would be a fixture
// inventing the disagreement it claims to organize.

const P1_ANSWER: &str = "Keep the report cache on disk. The measured incident was a lost in-memory write, and the on-disk loader survived every restart in the log.";
const P2_ANSWER: &str = "Move the report cache into memory and keep a write-ahead log. The measured incident came from the on-disk loader, not from the cache living on disk.";
const P3_ANSWER: &str = "Keep the report cache on disk, but add a checksum to every entry. The loader incident belongs in the regression suite.";
const REVIEWED_CONCLUSION: &str =
    "Keep the report cache on disk with a checksum; the measured incident is the loader's, and no review produced a measurement that favours a rewrite.";

/// Three advisors, one focus question, and one mapped disagreement quoting all
/// three stances — the shape that mints an issue id (the map itself carries none).
fn divergent_map() -> String {
    json!({
        "consensus": [],
        "issues": [{
            "topic": "Whether the report cache stays on disk",
            "stances": [
                {"participant": "P1", "status": "stated",
                 "position": "Keep the cache on disk",
                 "quote": "Keep the report cache on disk."},
                {"participant": "P2", "status": "stated",
                 "position": "Move the cache into memory behind a write-ahead log",
                 "quote": "Move the report cache into memory and keep a write-ahead log."},
                {"participant": "P3", "status": "stated",
                 "position": "Keep the cache on disk with a checksum",
                 "quote": "Keep the report cache on disk, but add a checksum to every entry."},
            ],
        }],
        "excluded": [],
        "review_focus": ["Which measurement would falsify keeping the report cache on disk?"],
    })
    .to_string()
}

/// Each advisor answers for itself. The participant sentence is the one part of
/// an analysis prompt that differs per worker, so it binds a session to an
/// answer without depending on dispatch order.
fn divergent_panel(fx: &FusionFixture) {
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    for (participant, answer) in [("P1", P1_ANSWER), ("P2", P2_ANSWER), ("P3", P3_ANSWER)] {
        fx.script_phase(&format!("Your participant ID is {participant}.\n"), answer);
    }
}

/// A review that confirms its own position and raises no cross-objection. Its
/// `original_quote` is the reviewer's own answer, which is what the validator
/// checks it against.
fn review_document(participant: &str, answer: &str, current_answer: &str) -> Value {
    json!({
        "participant": participant,
        "current_answer": current_answer,
        "responses": [],
        "objections": [],
        "self_review": [{
            "original_quote": answer,
            "decision": "maintain",
            "updated_position": current_answer,
            "reason": "No participant produced evidence that overturns this position.",
        }],
        "mapping_corrections": [],
        "additions": [],
    })
}

/// Bind each review to the reviewer its packet names. The packet is serialised
/// with the keys in alphabetical order, but both orders are registered so a
/// `serde_json` feature change cannot silently hand one reviewer another's
/// document — both needles of a reviewer carry that reviewer's answer.
fn script_reviews(fx: &FusionFixture, documents: &[Value]) {
    for document in documents {
        let participant = document["participant"].as_str().expect("a participant");
        let text = document.to_string();
        for neighbour in ["task", "source_manifest"] {
            fx.script_phase(
                &format!("\"participant\":\"{participant}\",\"{neighbour}\""),
                &text,
            );
        }
    }
}

/// An accepted disposition citing the reviewed report itself.
fn accepting_support(id: &str) -> Value {
    let participant = id.strip_prefix("support:").expect("a support id");
    json!({
        "id": id,
        "decision": "accepted",
        "reason": "The reviewed report keeps this position, and nothing in the material overturns it.",
        "effect": "Carry the position into the delivered answer.",
        "basis": [{"source_id": format!("report:{participant}"), "source_path": "/response"}],
    })
}

/// A synthesis report under the decision-audit protocol.
fn audited(conclusion: &str, dispositions: Vec<Value>) -> String {
    json!({
        "conclusion": conclusion,
        "unresolved": [],
        "decision_audit": {"resolution": "settled", "dispositions": dispositions},
    })
    .to_string()
}

/// The entire panel reviews the mapped disagreement, so the Host has to mint the
/// issue's id, dispose of it in the audit, and record the run as complete.
#[tokio::test]
async fn a_mapped_issue_is_numbered_and_a_reviewed_run_completes_full() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_reviewed_issue");
    fx.capture_snapshot();
    fx.script_handshake();
    divergent_panel(&fx);
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &divergent_map());
    script_reviews(
        &fx,
        &[
            review_document("P1", P1_ANSWER, P1_ANSWER),
            review_document("P2", P2_ANSWER, P2_ANSWER),
            review_document("P3", P3_ANSWER, P3_ANSWER),
        ],
    );
    fx.script_phase(
        FusionFixture::SYNTHESIS_PROMPT,
        &audited(
            REVIEWED_CONCLUSION,
            vec![
                accepting_support("support:P1"),
                accepting_support("support:P2"),
                accepting_support("support:P3"),
                json!({
                    "id": "I1",
                    "decision": "accepted",
                    "reason": "All three stances keep the measured incident covered; the medium is what differs, and the checksum preserves the loader evidence.",
                    "effect": "Keep the disk cache and add the per-entry checksum.",
                    "basis": [{"source_id": "objection:I1", "source_path": "/topic"}],
                }),
            ],
        ),
    );

    if let Err(error) = fx.execute().await {
        panic!(
            "the reviewed consultation completes: {error:#}\nrequests={:?}",
            fx.agent.requests()
        );
    }

    let run = fx.finished();
    assert_eq!(run.status, "delivering", "{run:?}");
    let report = run.report.as_ref().expect("an execution report");
    // The reviews ran for every advisor and nothing degraded the run: that is
    // the only combination `full` names.
    assert_eq!(
        report.review_participants,
        vec!["P1".to_string(), "P2".to_string(), "P3".to_string()],
        "{report:#?}"
    );
    assert!(report.degradations.is_empty(), "{report:#?}");
    assert!(report.skipped_phases.is_empty(), "{report:#?}");
    assert_eq!(
        run.completeness, "full",
        "a reviewed run without a degradation is complete: {report:#?}"
    );

    // The map carries no id: the Host numbers the issues it stored, and the
    // synthesis had to dispose of that minted id.
    let db = rusqlite::Connection::open(fx.dir.path().join("fusion").join("fusion.db"))
        .expect("the fixture store");
    let stored: Vec<(String, String)> = db
        .prepare("SELECT id,data FROM fusion_issues WHERE run_id=?1 ORDER BY id")
        .expect("read the stored issues")
        .query_map([&fx.run.id], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("read the stored issues")
        .collect::<rusqlite::Result<_>>()
        .expect("read the stored issues");
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].0, "I1", "{stored:?}");
    assert!(
        stored[0]
            .1
            .contains("Whether the report cache stays on disk"),
        "{stored:?}"
    );

    let result = run.result.as_ref().expect("a conclusion");
    assert_eq!(result.conclusion, REVIEWED_CONCLUSION);
    let audit = result.decision_audit.as_ref().expect("the decision audit");
    assert_eq!(
        audit["dispositions"][3]["id"], "I1",
        "the minted id is the one the moderation answered: {audit}"
    );
}

/// A report inside its own capacity can still exceed the share the moderator's
/// room leaves it once every advisor's report is packed for synthesis. The run
/// then has to record the shortening and report itself partial rather than
/// claim a complete answer over material the moderator never saw.
#[tokio::test]
async fn a_report_larger_than_its_share_is_shortened_and_the_run_is_partial() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_shortened_reports");
    fx.capture_snapshot();
    fx.script_handshake();

    // ~40 KiB per report: inside the per-report capacity the panel's window
    // leaves (~55 KiB), and above a sixth of the moderator's room (~166 KiB) that
    // six packed entries have to share once every advisor also reviews.
    let long = |answer: &str| {
        let mut text = answer.to_string();
        while text.len() < 40_000 {
            text.push_str(" The loader log shows each restart survived the copy.");
        }
        text
    };
    let answers = [long(P1_ANSWER), long(P2_ANSWER), long(P3_ANSWER)];
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    for (participant, answer) in ["P1", "P2", "P3"].iter().zip(&answers) {
        fx.script_phase(&format!("Your participant ID is {participant}.\n"), answer);
    }
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &divergent_map());
    script_reviews(
        &fx,
        &[
            review_document("P1", P1_ANSWER, &answers[0]),
            review_document("P2", P2_ANSWER, &answers[1]),
            review_document("P3", P3_ANSWER, &answers[2]),
        ],
    );
    fx.script_phase(
        FusionFixture::SYNTHESIS_PROMPT,
        &audited(
            REVIEWED_CONCLUSION,
            vec![
                accepting_support("support:P1"),
                accepting_support("support:P2"),
                accepting_support("support:P3"),
                json!({
                    "id": "I1",
                    "decision": "accepted",
                    "reason": "The stances differ on the medium, not on keeping the measured incident covered.",
                    "effect": "Keep the disk cache and add the checksum.",
                    "basis": [{"source_id": "objection:I1", "source_path": "/topic"}],
                }),
            ],
        ),
    );

    if let Err(error) = fx.execute().await {
        panic!(
            "the shortened run still concludes: {error:#}\nsteps={:#?}\nrequests={:?}",
            fx.store.steps(&fx.run.id).expect("steps"),
            fx.agent.requests()
        );
    }

    let run = fx.finished();
    let report = run.report.as_ref().expect("an execution report");
    let truncated: Vec<_> = report
        .degradations
        .iter()
        .filter(|note| note.code == "report_truncated")
        .collect();
    assert!(
        !truncated.is_empty(),
        "the packed material was shortened: {report:#?}"
    );
    assert!(
        truncated.iter().any(|note| note.phase == "synthesizing"),
        "the synthesis material is the one over its room: {report:#?}"
    );
    assert_eq!(
        run.completeness, "partial",
        "a shortened run is not complete: {report:#?}"
    );
    assert_eq!(
        run.result.as_ref().expect("a conclusion").conclusion,
        REVIEWED_CONCLUSION
    );
}

// ─── failures the run must not swallow ─────────────────────────────────────

/// A participant's failure is only recorded by the same save that carries the
/// report. A value-gated trigger refuses exactly that save, so the run cannot
/// continue over a panel whose failure it never wrote down: a partial panel that
/// reads as complete is worse than a failed run.
#[tokio::test]
async fn a_participant_failure_that_cannot_be_persisted_fails_the_run() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_refused_note");
    fx.capture_snapshot();
    fx.script_handshake();
    {
        let db = rusqlite::Connection::open(fx.dir.path().join("fusion").join("fusion.db"))
            .expect("the fixture store");
        db.execute_batch(
            "CREATE TRIGGER hostile_note BEFORE UPDATE ON fusion_runs
             WHEN instr(NEW.data,'participant_failed') > 0
              AND instr(coalesce(OLD.data,''),'participant_failed') = 0
             BEGIN SELECT RAISE(ABORT, 'hostile note'); END;",
        )
        .expect("install the trigger");
    }
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    // P1's child refuses the request on every attempt; the note that records it
    // is the write the trigger refuses.
    fx.script_phase_reject(
        "Your participant ID is P1.\n",
        "the provider refused the request",
    );
    fx.script_phase("Your participant ID is P2.\n", P2_ANSWER);
    fx.script_phase("Your participant ID is P3.\n", P3_ANSWER);

    let error = fx
        .execute()
        .await
        .expect_err("the run cannot record its panel's failure");
    let message = format!("{error:#}");
    assert!(message.contains("hostile note"), "{message}");

    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let failed = steps
        .iter()
        .filter(|step| step.phase == "analyzing" && step.participant == "P1")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1, "{steps:?}");
    assert_eq!(failed[0].status, "failed", "{:?}", failed[0]);
    assert!(
        steps.iter().all(|step| step.phase != "synthesizing"),
        "a run that could not record its panel does not synthesize: {steps:?}"
    );
    let run = fx.finished();
    assert_ne!(run.status, "delivering", "{run:?}");
    let report = run.report.clone().unwrap_or_default();
    assert!(
        !report
            .degradations
            .iter()
            .any(|note| note.code == "participant_failed"),
        "the refused note is not on the run row: {report:#?}"
    );
}

/// The readiness probe's child session is refused. The step fails before it has
/// a session, so there is nothing to fence and no abort to send — the branch that
/// must not pretend it fenced a request it never started.
#[tokio::test]
async fn a_step_whose_child_session_was_never_created_is_fenced_without_an_abort() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_refused_session");
    fx.capture_snapshot();
    // A unique revision keeps this run's health key fresh, so the readiness probe
    // is not skipped because another test already proved the provider healthy.
    let mut status = fx.status();
    status["config_revision"] = json!(9_931);
    fx.agent.script("get_fusion_status", true, status, "");
    fx.agent.script("list_models", true, fx.catalog(), "");
    fx.agent.script(
        "new_session",
        false,
        Value::Null,
        "the Agent refused a child session",
    );

    let error = fx.execute().await.expect_err("the probe cannot start");
    let message = format!("{error:#}");
    assert!(message.contains("refused a child session"), "{message}");

    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let ran: Vec<_> = steps
        .iter()
        .filter(|step| step.status != "skipped")
        .collect();
    assert_eq!(ran.len(), 1, "only the refused step ran: {steps:#?}");
    assert_eq!(ran[0].phase, "preflight");
    assert_eq!(ran[0].status, "failed", "{:?}", ran[0]);
    assert!(
        steps.iter().all(|step| step.session_id.is_empty()),
        "no step got a session: {steps:#?}"
    );
    assert!(
        fx.agent
            .requests()
            .iter()
            .all(|(command, _)| command != "abort" && command != "prompt"),
        "there was no accepted child to abort or prompt: {:?}",
        fx.agent.requests()
    );
    assert_ne!(fx.finished().status, "delivering");
}

/// A cancellation that arrives while a child is streaming has to fence that
/// child and end the step with the run's own reason. The test waits for the
/// durable step row and then cancels the run, so the arm is entered by the state
/// the code reads rather than by a sleep.
#[tokio::test]
async fn a_run_cancelled_while_a_child_streams_fences_the_child_and_stops() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_cancel_midstream");
    fx.capture_snapshot();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    // P1 never reports: its child run stays `running` until the row is cancelled.
    fx.script_phase_turns("Your participant ID is P1.\n", &[("running", "")]);
    fx.script_phase("Your participant ID is P2.\n", P2_ANSWER);
    fx.script_phase("Your participant ID is P3.\n", P3_ANSWER);

    let store = fx.store.clone();
    let run_id = fx.run.id.clone();
    let agent = fx.agent.clone();
    let canceller = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let streaming_session = store.steps(&run_id).ok().and_then(|steps| {
                steps
                    .into_iter()
                    .find(|step| {
                        step.phase == "analyzing"
                            && step.participant == "P1"
                            && step.status == "running"
                    })
                    .map(|step| step.session_id)
            });
            // Wait for P1's own state + metrics round trip. The preflight also
            // reads metrics, so a command-only predicate can cancel before P1
            // has reported its active run and content bytes.
            let observed_progress = streaming_session.as_ref().is_some_and(|session| {
                agent.requests().iter().any(|(command, request_session)| {
                    command == "get_runtime_metrics" && request_session == session
                })
            });
            if observed_progress {
                store.cancel(&run_id).expect("cancel the claimed run");
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "P1 never reached a running state + progress observation"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    let error = fx.execute().await.expect_err("a cancelled run stops");
    canceller.await.expect("the canceller finishes");

    let run = fx.finished();
    assert_eq!(run.status, "cancelled", "{run:?}");
    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let p1 = steps
        .iter()
        .find(|step| step.phase == "analyzing" && step.participant == "P1")
        .expect("P1's step");
    assert_eq!(p1.status, "failed", "{p1:?}");
    assert!(
        p1.error
            .as_deref()
            .is_some_and(|error| error.contains("Fusion cancelled")),
        "the step ends for the run's own reason: {p1:?} / {error:#}"
    );
    assert!(
        fx.agent
            .requests()
            .iter()
            .any(|(command, session)| command == "abort" && session == &p1.session_id),
        "the accepted child is fenced: {:?}",
        fx.agent.requests()
    );
}

/// Once the panel's own deadline has passed, the final output read must not
/// accept a child that is still running as though it had completed. With one
/// participant there is no downstream mapping to mask that refusal.
#[tokio::test]
async fn a_panel_deadline_refuses_a_child_that_is_still_running() {
    let _lock = mock_agent_lock();
    let mut configuration = Configuration::default();
    configuration.panel.truncate(2);
    // The configured budget is measured from the start of the panel phase, and
    // the phase's workers create their child sessions inside it. A runner that
    // pays a pipe handshake per RPC (Windows) can spend the whole budget on that
    // setup: an eight-second budget still reproduced "All Fusion participants
    // failed" on CI, because P2 was stopped before it was asked anything. So the
    // deadline is held here and released once both participants are durably in
    // the phase — P2's answer is the mock's own and P1's child is running — which
    // is exactly the premise this arm needs, whatever the runner's speed.
    configuration.panel_timeout_secs = Some(8);
    let fx = FusionFixture::new_with("fusion_deadline_running_child", configuration);
    fx.capture_snapshot();
    let budget = fx.hold_panel_budget();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    fx.script_phase_turns("Your participant ID is P1.\n", &[("running", "")]);
    fx.script_phase("Your participant ID is P2.\n", P2_ANSWER);
    fx.script_phase(
        FusionFixture::SYNTHESIS_PROMPT,
        &audited(P2_ANSWER, vec![accepting_support("support:P2")]),
    );

    let store = fx.store.clone();
    let agent = fx.agent.clone();
    let run_id = fx.run.id.clone();
    let releaser = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let steps = store.steps(&run_id).unwrap_or_default();
            let step = |participant: &str| {
                steps
                    .iter()
                    .find(|step| step.phase == "analyzing" && step.participant == participant)
            };
            // P2's prompt has reached the mock, which answers that run completed,
            // and P1's child is running. The deadline may pass now without
            // costing the survivor anything, whatever order the two workers got
            // their sessions in.
            let survivor_answered = step("P2").is_some_and(|p2| {
                !p2.session_id.is_empty()
                    && agent
                        .requests()
                        .iter()
                        .any(|(command, session)| command == "prompt" && session == &p2.session_id)
            });
            if survivor_answered && step("P1").is_some_and(|p1| p1.status == "running") {
                budget.release();
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the survivor's prompt never reached the Agent while P1 ran: {steps:#?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    fx.execute()
        .await
        .expect("the surviving participant can still answer as a single advisor");
    releaser.await.expect("the releaser finishes");

    let run = fx.finished();
    assert_eq!(run.status, "delivering", "{run:?}");
    assert_eq!(
        run.report.as_ref().expect("report").strategy,
        "single_advisor"
    );
    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let participant = steps
        .iter()
        .find(|step| step.phase == "analyzing" && step.participant == "P1")
        .expect("the timed-out participant step");
    assert_eq!(participant.status, "failed", "{participant:?}");
    assert_eq!(participant.failure_kind, Some(FailureKind::PanelTimeout));
    assert!(
        steps.iter().any(|step| step.phase == "analyzing"
            && step.participant == "P2"
            && step.status == "completed"),
        "the survivor's answer is the one that reached synthesis: {steps:#?}"
    );
}

// ─── a synthesis that never reports ───────────────────────────────────────

/// A moderator that cannot answer the synthesis stops the run with its own
/// error, and the durable report says which phase produced it. The failure is
/// not retried: a refusal by policy is not fixed by asking again. `403` is the
/// one refusal that neither opens the provider's circuit nor is worth a retry,
/// so the arm under test is the failure record itself — an authentication
/// failure would trip the process-global circuit for every later run that
/// shares this fixture's scope.
#[tokio::test]
async fn a_moderator_that_cannot_synthesize_stops_the_run_with_its_own_error() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_synthesis_refused");
    fx.capture_snapshot();
    fx.script_handshake();
    fx.script_phase(FusionFixture::PREFLIGHT_PROMPT, "READY");
    fx.script_phase(FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &mapping());
    fx.script_phase_reject(
        FusionFixture::SYNTHESIS_PROMPT,
        "Model forbidden (HTTP 403)",
    );

    let error = fx
        .execute()
        .await
        .expect_err("a panel with no conclusion fails the run");
    assert!(
        format!("{error:#}").contains("HTTP 403"),
        "the moderator's own refusal is reported: {error:#}"
    );

    let run = fx.finished();
    assert_ne!(run.status, "delivering", "{run:?}");
    let report = run.report.as_ref().expect("an execution report");
    assert!(
        report
            .degradations
            .iter()
            .any(|note| note.code == "moderator_failed"
                && note.phase == "synthesizing"
                && note.kind == Some(FailureKind::Forbidden)),
        "{report:#?}"
    );
    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let synthesizing: Vec<_> = steps
        .iter()
        .filter(|step| step.phase == "synthesizing")
        .collect();
    assert_eq!(
        synthesizing.len(),
        1,
        "a policy refusal is not retried: {steps:#?}"
    );
    assert_eq!(synthesizing[0].status, "failed", "{:?}", synthesizing[0]);
    assert_eq!(
        synthesizing[0].failure_kind,
        Some(FailureKind::Forbidden),
        "{:?}",
        synthesizing[0]
    );
}

// ─── a review phase that answers nothing ──────────────────────────────────

/// Every advisor's review is refused, so the panel reviews nothing at all. The
/// run has to say so — no reviews is a degradation, and the report drops to
/// `analysis_only` — and still deliver the synthesized answer it did produce
/// rather than failing over a phase that produced no material.
#[tokio::test]
async fn a_review_phase_that_answers_nothing_degrades_to_analysis_only() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_no_reviews");
    fx.capture_snapshot();
    fx.script_handshake();
    divergent_panel(&fx);
    fx.script_phase(FusionFixture::MAPPING_PROMPT, &divergent_map());
    // The review packet's own sentence, so this binds the reviewing phase and
    // not the analyses that share the participant sentence above.
    fx.script_phase_reject(
        "revisiting YOUR OWN first-stage answer",
        "moderator unavailable",
    );
    fx.script_phase(
        FusionFixture::SYNTHESIS_PROMPT,
        &audited(
            REVIEWED_CONCLUSION,
            vec![
                accepting_support("support:P1"),
                accepting_support("support:P2"),
                accepting_support("support:P3"),
                json!({
                    "id": "I1",
                    "decision": "accepted",
                    "reason": "The mapped disagreement is answered by the three positions themselves; no review produced evidence that overturns them.",
                    "effect": "Keep the disk cache with the checksum.",
                    "basis": [{"source_id": "objection:I1", "source_path": "/topic"}],
                }),
            ],
        ),
    );

    if let Err(error) = fx.execute().await {
        panic!(
            "a run whose reviews all fail still concludes: {error:#}\nrequests={:?}",
            fx.agent.requests()
        );
    }

    let run = fx.finished();
    assert_eq!(run.status, "delivering", "{run:?}");
    let report = run.report.as_ref().expect("an execution report");
    assert_eq!(report.strategy, "analysis_only", "{report:#?}");
    assert!(
        report.review_participants.is_empty(),
        "no review was accepted: {report:#?}"
    );
    let codes: Vec<&str> = report
        .degradations
        .iter()
        .map(|note| note.code.as_str())
        .collect();
    for code in ["reviews_reduced", "no_reviews"] {
        assert!(codes.contains(&code), "{code} is missing from {codes:?}");
    }
    assert!(
        report
            .skipped_phases
            .iter()
            .any(|phase| phase == "reviewing"),
        "{report:#?}"
    );
    assert_eq!(
        run.result.as_ref().expect("a conclusion").conclusion,
        REVIEWED_CONCLUSION
    );
}

// ─── the one retry a transport failure gets ───────────────────────────────

/// A transport failure is worth exactly one more attempt, and the retry waits
/// before it: two prompts to a provider in trouble are what turns an outage
/// into a storm. The wait is the assertion — it is the only thing that makes
/// the second attempt a backoff rather than an immediate repeat.
#[tokio::test]
async fn a_transport_failure_on_the_probe_waits_before_its_one_retry() {
    let _lock = mock_agent_lock();
    let fx = FusionFixture::new("fusion_transient_probe");
    fx.capture_snapshot();
    // A unique revision keeps this run's health key fresh, so the readiness
    // probe runs even when an earlier test already proved the moderator healthy.
    let mut status = fx.status();
    status["config_revision"] = json!(9_941);
    fx.agent.script("get_fusion_status", true, status, "");
    fx.agent.script("list_models", true, fx.catalog(), "");
    fx.script_phase_reject(
        FusionFixture::PREFLIGHT_PROMPT,
        "[UPSTREAM_DISCONNECTED] connection reset by peer",
    );

    let started = std::time::Instant::now();
    let error = fx
        .execute()
        .await
        .expect_err("a moderator that never reports stops the panel");
    let elapsed = started.elapsed();
    assert!(
        format!("{error:#}").contains("UPSTREAM_DISCONNECTED"),
        "{error:#}"
    );
    assert!(
        elapsed >= std::time::Duration::from_millis(1_000),
        "the transient retry must wait first: {elapsed:?}"
    );

    let steps = fx.store.steps(&fx.run.id).expect("steps");
    let probe: Vec<_> = steps
        .iter()
        .filter(|step| step.phase == "preflight")
        .collect();
    assert_eq!(probe.len(), 2, "one retry, no more: {steps:#?}");
    assert!(
        probe
            .iter()
            .all(|step| step.failure_kind == Some(FailureKind::Transient)),
        "{probe:#?}"
    );
    assert_ne!(fx.finished().status, "delivering");
}
