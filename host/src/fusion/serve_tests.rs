//! The admission loop (`serve_until`) and the service start (`start_until`)
//! driven directly.
//!
//! Production calls both with the process-global `STOPPING` / `STARTED`. The
//! extractions let a test pass its own pair and stop a loop without ending
//! admission for every other test in the binary. One test does drive the
//! production pair through `start()` + `stop_admission()`, and may only do so
//! while holding `mock_agent_lock()` — the lock is what guarantees no other
//! loop is running to inherit those switches.
//!
//! Starting the loop has a side effect the tests have to respect: before its
//! first tick it calls `Store::reconcile`, which marks *every* unfinished row
//! "interrupted" — a row left by a dead Host. So a row created before the loop
//! starts is never admitted, and a test that wants one admitted prepares it
//! after reconcile has demonstrably run (a canary row carries the proof).
//!
//! Lock order is the suite's: `mock_agent_lock()` first, then the `HomeGuard`
//! the fixture takes (a test asserts the reverse order deadlocks).
#![allow(clippy::await_holding_lock)]
use super::*;
use crate::auth_store::test_support::HomeGuard;
use crate::remote::test_support::{ensure_mock_agent, init_store, mock_agent_lock, MockAgent};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A Fusion store in the process HOME — the store `serve_until` opens for
/// itself — plus the mock Agent that answers whatever the loop admits.
struct Admission {
    _home: HomeGuard,
    _dir: tempfile::TempDir,
    workspace: PathBuf,
    store: Store,
    agent: MockAgent,
}

impl Admission {
    /// The scope `execute` builds for this fixture's handshake
    /// (`database_id:agent_instance_id:config_revision`, `fusion.rs:175`) — the
    /// prefix of every health and circuit key, so a test that opens one has to
    /// name it. It mirrors [`Self::script_handshake`]; a drift there shows up as
    /// the circuit never taking effect, which the assertions catch.
    const SCOPE: &'static str = "db-1:mock-agent:7";

    fn new(tag: &str) -> Self {
        let home = HomeGuard::new(tag);
        // The health cache and cooldowns are process-global with a 60 s TTL, so
        // a run's readiness probe would otherwise be decided by whichever test
        // reached the same moderator a moment earlier.
        super::resilience::forget_health();
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.clear_requests();
        let dir = tempfile::tempdir().expect("a temp store root");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("a workspace");
        std::fs::write(
            workspace.join("notes.md"),
            "# notes\n\nKeep the report cache on disk.\n",
        )
        .expect("a file to snapshot");
        let store = Store::open(&crate::future_home_root()).expect("the HOME fusion store");
        Self {
            _home: home,
            _dir: dir,
            workspace,
            store,
            agent,
        }
    }

    /// The same fixture with a policy saved before the row is prepared — the
    /// only way to run a panel the default settings never produce.
    fn new_with(tag: &str, configuration: future_fusion::Configuration) -> Self {
        let fixture = Self::new(tag);
        fixture
            .store
            .update_settings(future_fusion::SettingsPatch {
                expected_revision: 0,
                enabled: None,
                configuration: Some(configuration),
            })
            .expect("save the fixture policy");
        fixture
    }

    /// Prepare a row *without* admitting it: the loop may only see it once the
    /// snapshot and the scripts exist, or it claims a half-built run.
    fn prepare(&self, call: &str) -> Consultation {
        let (run, created) = self
            .store
            .prepare(
                future_fusion::Parent {
                    database_id: "db-1".into(),
                    session_id: "sess-parent".into(),
                    run_id: "run-parent".into(),
                    tool_call_id: call.into(),
                },
                future_fusion::ConsultationInput {
                    question: "Which storage shape should the report cache use?".into(),
                    goal: "Pick one and name what would falsify it".into(),
                    background: "Two candidates, one measured incident".into(),
                    constraints: vec![],
                    parent_request: None,
                    answer_only: false,
                    legacy_options: vec![],
                    evidence: vec![],
                    read_scope: vec![],
                },
                &self.workspace,
            )
            .expect("prepare the consultation");
        assert!(created, "a fresh fixture prepares a consultation");
        run
    }

    /// The same preparation with `answer_only` set: `execute` then validates the
    /// synthesis' source checks against the preserved request before delivering,
    /// which is a path no other fixture in this crate reaches.
    fn prepare_answer_only(&self, call: &str) -> Consultation {
        let (run, created) = self
            .store
            .prepare(
                future_fusion::Parent {
                    database_id: "db-1".into(),
                    session_id: "sess-parent".into(),
                    run_id: "run-parent".into(),
                    tool_call_id: call.into(),
                },
                future_fusion::ConsultationInput {
                    question: "Which storage shape should the report cache use?".into(),
                    goal: "Pick one and name what would falsify it".into(),
                    background: "Two candidates, one measured incident".into(),
                    constraints: vec![],
                    // `answer_only` is refused unless the preserved parent
                    // request is exactly the question (`ConsultationInput::validate`).
                    parent_request: Some("Which storage shape should the report cache use?".into()),
                    answer_only: true,
                    legacy_options: vec![],
                    evidence: vec![],
                    read_scope: vec![],
                },
                &self.workspace,
            )
            .expect("prepare the consultation");
        assert!(created, "a fresh fixture prepares a consultation");
        run
    }

    /// A sealed follow-up of an earlier answer-only decision: same conversation
    /// and workspace, a new parent run and a new user request. This is the only
    /// shape that gives a run a `DecisionLineage` — `Store::prepare_with_revisit`
    /// refuses a revisit without a completed, compatible decision.
    fn prepare_sealed_followup(
        &self,
        call: &str,
        request: &str,
        previous_run: &str,
    ) -> Consultation {
        let (run, created) = self
            .store
            .prepare_with_revisit(
                future_fusion::Parent {
                    database_id: "db-1".into(),
                    session_id: "sess-parent".into(),
                    run_id: format!("run-parent-{call}"),
                    tool_call_id: call.into(),
                },
                future_fusion::ConsultationInput {
                    // A closed answer's scope *is* the preserved request, so the
                    // two must be the same string (`ConsultationInput::validate`).
                    question: request.into(),
                    goal: "Pick one and name what would falsify it".into(),
                    background: "Two candidates, one measured incident".into(),
                    constraints: vec![],
                    parent_request: Some(request.into()),
                    answer_only: true,
                    legacy_options: vec![],
                    evidence: vec![],
                    read_scope: vec![],
                },
                &self.workspace,
                Some(future_fusion::Revisit {
                    previous_run_id: previous_run.into(),
                    kind: future_fusion::RevisitKind::NewEvidence,
                    reason: "A second measurement arrived".into(),
                    user_scope_quote: None,
                }),
            )
            .expect("prepare the sealed follow-up");
        assert!(created, "a fresh follow-up prepares its own row");
        run
    }

    /// Every phase as an answer document, because `answer_only` runs the report
    /// through `answer::validate_sources` before it may be delivered.
    fn script_answer_only(&self, check_quote: &str, decision_update: Value) {
        const ANSWER: &str = "Keep the report cache on disk.";
        const SUPPORT: &str = "The measured incident was disk-backed, so the shape is settled.";
        let analysis = json!({
            "answer": ANSWER,
            "support": SUPPORT,
            "unresolved": [],
            "checks": [],
        })
        .to_string();
        let mapping = json!({
            "consensus": [{
                "point": "Keep the report cache on disk",
                "sources": [
                    {"participant": "P1", "quote": ANSWER},
                    {"participant": "P2", "quote": ANSWER},
                    {"participant": "P3", "quote": ANSWER},
                ],
            }],
            "issues": [],
            "excluded": [],
            "review_focus": [],
        })
        .to_string();
        let dispositions = (1..=3)
            .map(|index| {
                json!({
                    "id": format!("support:P{index}"),
                    "decision": "accepted",
                    "reason": "The participant's reasoning matches the measured incident.",
                    "effect": "It supports keeping the cache on disk.",
                    "basis": [{"source_id": format!("report:P{index}"), "quote": ANSWER}],
                })
            })
            .collect::<Vec<_>>();
        // One document serves both validators: `deliberation` reads
        // `conclusion`/`decision_audit`, `answer::validate_sources` reads
        // `answer`/`support`/`checks`, and the check's quote must be a span of
        // the preserved request.
        let synthesis = json!({
            "answer": ANSWER,
            "support": SUPPORT,
            "unresolved": [],
            "checks": [{
                "claim": "The cache is already disk-backed.",
                "quote": check_quote,
                "assessment": "supports",
                "effect": "It fixes the storage shape as disk.",
            }],
            "decision_audit": {
                "resolution": "settled",
                "dispositions": dispositions,
                "decision_update": decision_update,
            },
        })
        .to_string();
        self.agent
            .script_phase(super::fixture::FusionFixture::PREFLIGHT_PROMPT, "READY");
        self.agent
            .script_phase(super::fixture::FusionFixture::ANALYSIS_PROMPT, &analysis);
        self.agent
            .script_phase(super::fixture::FusionFixture::MAPPING_PROMPT, &mapping);
        self.agent
            .script_phase(super::fixture::FusionFixture::SYNTHESIS_PROMPT, &synthesis);
    }

    /// Admit a prepared row to the queue the loop reads.
    fn ready(&self, run: &Consultation) {
        self.store.ready(&run.id).expect("admit the consultation");
    }

    /// Prepare → admit, for rows nothing else has to be installed for.
    fn admit(&self, call: &str) -> Consultation {
        let run = self.prepare(call);
        self.ready(&run);
        run
    }

    fn capture_snapshot(&self, run: &Consultation) {
        future_fusion::Snapshot::capture(
            &self.workspace,
            Path::new(&run.snapshot_root),
            &run.input.read_scope,
            &AtomicBool::new(false),
            |_| true,
        )
        .expect("capture the snapshot");
    }

    fn config<'a>(&self, run: &'a Consultation) -> &'a Configuration {
        run.configuration
            .as_ref()
            .expect("the store snapshots a configuration")
    }

    /// The policy handshake, with `database_id` overridable so the refusal arm
    /// can hand `execute` a parent from another Agent database.
    fn script_handshake(&self, run: &Consultation, database_id: &str) {
        self.script_handshake_with_catalog(run, database_id, self.catalog(run));
    }

    /// The catalog the mock advertises: every configured model, callable at its
    /// own thinking level. A test that needs a model *absent* filters this and
    /// passes the result to [`Self::script_handshake_with_catalog`].
    fn catalog(&self, run: &Consultation) -> Value {
        let config = self.config(run);
        let models = config
            .panel
            .iter()
            .chain([&config.moderator])
            .map(|profile| {
                let (provider, id) = profile.model.split_once('/').expect("provider/model");
                json!({
                    "provider": provider,
                    "id": id,
                    "contextWindow": 200_000,
                    "maxTokens": 8_192,
                    "thinkingLevels": [profile.thinking_level],
                })
            })
            .collect::<Vec<_>>();
        json!({"models": models, "defaultModel": "", "isScoped": false})
    }

    /// The handshake with a caller-supplied catalog. It is scripted **twice**:
    /// a panel holding an unusable `future/*` model makes `execute` sync the
    /// catalog and list it again, and both calls have to see the same answer.
    fn script_handshake_with_catalog(&self, run: &Consultation, database_id: &str, catalog: Value) {
        let config = self.config(run);
        self.agent.script(
            "get_fusion_status",
            true,
            json!({
                "input_policy_version": future_fusion::INPUT_POLICY_VERSION,
                "generation_policy_version": config.version,
                "resilience_policy_version": future_fusion::RESILIENCE_POLICY_VERSION,
                "context_budget_version": future_fusion::CONTEXT_POLICY_VERSION,
                "database_id": database_id,
                "agent_instance_id": "mock-agent",
                "config_revision": 7,
            }),
            "",
        );
        self.agent.script("list_models", true, catalog.clone(), "");
        self.agent.script("list_models", true, catalog, "");
    }

    /// Every phase, answered by what its prompt says rather than by the order
    /// the process-global mock hands session ids out.
    ///
    /// The positional form this replaced (`new_session` + `get_state` queued per
    /// id) shared its queues with every other test in the binary: with the
    /// `execute_tests` fixtures in the same run its ids shifted by one, the
    /// mapping phase was served the analysis prose, `deliberation::validate`
    /// refused it, and the run degraded — measured as the only failure of
    /// `-- fusion::` (98 passed / 1 failed) while both module selections were
    /// green on their own. [`MockAgent::script_phase`] binds a session the first
    /// time its prompt matches, so nothing depends on ordering any more.
    fn script_whole_run(&self) {
        const ANALYSIS: &str = "Keep the report cache on disk; measure before changing it.";
        let mapping = json!({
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
        .to_string();
        self.agent
            .script_phase(super::fixture::FusionFixture::PREFLIGHT_PROMPT, "READY");
        self.agent
            .script_phase(super::fixture::FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
        self.agent
            .script_phase(super::fixture::FusionFixture::MAPPING_PROMPT, &mapping);
        self.script_report(ANALYSIS);
    }

    /// The moderator's final report. The deliberation packet lists one
    /// `support:*` objection per participant, so it must be the audit JSON —
    /// plain prose is refused by `deliberation::validate`.
    fn script_report(&self, analysis: &str) {
        self.script_report_for(analysis, &[1, 2, 3]);
    }

    /// The moderator's final report, disposing exactly `participants`. The audit
    /// may only dispose IDs the packet lists, so a run with one advisor must be
    /// answered with one disposition.
    fn script_report_for(&self, analysis: &str, participants: &[usize]) {
        let dispositions = participants
            .iter()
            .map(|index| {
                json!({
                    "id": format!("support:P{index}"),
                    "decision": "accepted",
                    "reason": "The participant's reasoning matches the measured incident.",
                    "effect": "It supports keeping the cache on disk.",
                    "basis": [{"source_id": format!("report:P{index}"), "quote": analysis}],
                })
            })
            .collect::<Vec<_>>();
        let synthesis = json!({
            "conclusion": "Keep the cache on disk.",
            "unresolved": [],
            "decision_audit": {
                "resolution": "settled",
                "dispositions": dispositions,
                "decision_update": null,
            },
        })
        .to_string();
        self.agent
            .script_phase(super::fixture::FusionFixture::SYNTHESIS_PROMPT, &synthesis);
    }

    /// The same run with a map that asks the panel for cross-review. A
    /// non-empty `review_focus` is the only thing that turns `direct_synthesis`
    /// off (`mapping::can_synthesize_directly` accepts an empty array only), so
    /// every `review_focus: []` map in this module short-circuits past the
    /// `reviewing` panel and leaves that branch unmeasured.
    fn script_whole_run_with_reviews(&self) {
        const ANALYSIS: &str = "Keep the report cache on disk; measure before changing it.";
        let mapping = json!({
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
            "review_focus": ["Which measurement would falsify keeping the cache on disk?"],
        })
        .to_string();
        // `validate_review` checks the reviewer's identity against its own
        // prompt, so one scripted document cannot answer for three
        // participants: P1 reviews and the other two fall out of the panel,
        // which is the `reviews_reduced` arm rather than a failed run.
        let review = json!({
            "participant": "P1",
            "current_answer": ANALYSIS,
            "recommendation": null,
            "responses": [],
            "self_review": [],
            "mapping_corrections": [],
            "additions": [],
        })
        .to_string();
        self.agent
            .script_phase(super::fixture::FusionFixture::PREFLIGHT_PROMPT, "READY");
        self.agent
            .script_phase(super::fixture::FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
        self.agent
            .script_phase(super::fixture::FusionFixture::MAPPING_PROMPT, &mapping);
        self.agent.script_phase("Review packet:", &review);
        self.script_report(ANALYSIS);
    }

    /// Everything but a usable readiness probe: the moderator's own turn is
    /// rejected, so the preflight fails before any participant is dispatched.
    fn script_without_a_moderator(&self) {
        const ANALYSIS: &str = "Keep the report cache on disk; measure before changing it.";
        self.agent.script_phase_reject(
            super::fixture::FusionFixture::PREFLIGHT_PROMPT,
            "moderator offline",
        );
        let mapping = json!({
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
        .to_string();
        self.agent
            .script_phase(super::fixture::FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
        self.agent
            .script_phase(super::fixture::FusionFixture::MAPPING_PROMPT, &mapping);
        self.script_report(ANALYSIS);
    }

    /// A moderator whose mapping turn fails while its child keeps running: the
    /// failure must be fenced before anything else is submitted.
    fn script_mapping_that_keeps_running(&self) {
        const ANALYSIS: &str = "Keep the report cache on disk; measure before changing it.";
        self.agent
            .script_phase(super::fixture::FusionFixture::PREFLIGHT_PROMPT, "READY");
        self.agent
            .script_phase(super::fixture::FusionFixture::ANALYSIS_PROMPT, ANALYSIS);
        self.agent.script_phase_reject_while_running(
            super::fixture::FusionFixture::MAPPING_PROMPT,
            "moderator mapping stream died",
        );
        self.script_report(ANALYSIS);
    }

    fn status(&self, id: &str) -> String {
        self.store.get(id).expect("the run row").status
    }
}

/// Poll a row without spinning the runtime. A concurrent heartbeat can hold the
/// database for a moment, so a failed read is retried rather than fatal.
fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(value) = probe() {
            return value;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

/// Start the loop and wait until its startup reconcile has run, proven by a
/// canary row that was queued before the loop existed.
async fn started(
    fx: &Admission,
) -> (
    std::sync::Arc<AtomicBool>,
    tokio::task::JoinHandle<Result<()>>,
    String,
) {
    let canary = fx.admit("call-canary");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let handle = tokio::spawn(async move { super::serve_until(&flag).await });
    let store = fx.store.clone();
    let id = canary.id.clone();
    tokio::task::spawn_blocking(move || {
        wait_for("the startup reconcile to interrupt the canary", || {
            (store.get(&id).ok()?.status == "interrupted").then_some(())
        })
    })
    .await
    .expect("the canary probe");
    (stop, handle, canary.id)
}

/// The idle admission loop must keep its startup connection, not reopen the
/// store twice per 500 ms tick: each reopen on a grown WAL discards the WAL
/// index and rescans the file, which kept Windows idle CPU at ~0.8 core.
#[tokio::test]
async fn idle_admission_ticks_reuse_the_startup_connection() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_idle_connection");
    let (stop, handle, _canary) = started(&fx).await;
    let db_path = crate::future_home_root().join("fusion").join("fusion.db");
    let baseline = future_fusion::connection_open_count_at(&db_path);
    // Let at least two ticks run past the immediate first one.
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("join")
        .expect("admission stops cleanly");
    let opened = future_fusion::connection_open_count_at(&db_path) - baseline;
    assert!(
        opened <= 1,
        "idle admission ticks must reuse the startup connection, opened {opened} more"
    );
}

#[tokio::test]
async fn a_stopped_loop_still_reconciles_what_a_dead_host_left() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_stopped_first");
    let run = fx.admit("call-1");
    // The flag is already set: the loop returns without ever claiming, which is
    // what `stop_admission()` + shutdown rely on — but the startup cleanup of a
    // previous Host's rows still runs, because a queued row from a dead Host
    // must not stay claimable.
    let stop = AtomicBool::new(true);
    let started_at = Instant::now();
    super::serve_until(&stop)
        .await
        .expect("a stopped loop returns");
    assert!(
        started_at.elapsed() < Duration::from_secs(5),
        "a stopped loop must not wait for a tick, waited {:?}",
        started_at.elapsed()
    );
    let row = fx.store.get(&run.id).expect("the run row");
    assert_eq!(row.status, "interrupted", "{row:?}");
    assert_eq!(
        row.error.as_deref(),
        Some("Host restarted; original consultation was interrupted. Do not silently repeat it.")
    );
    assert!(fx.agent.requests().is_empty(), "{:?}", fx.agent.requests());
}

// `start_until` takes `&'static` flags, so this test's own pair are statics.
static SERVICE_STARTED: AtomicBool = AtomicBool::new(false);
static SERVICE_STOP: AtomicBool = AtomicBool::new(true);

#[tokio::test]
async fn the_service_refuses_a_second_start_and_can_start_again_once_its_loop_ends() {
    let _lock = mock_agent_lock();
    let _fx = Admission::new("serve_start_lifecycle");

    // A service that is already running does not start a second loop, and does
    // not clear the stop flag on its way out — that clear is the first thing a
    // real start does, so leaving it set proves the guard returned early.
    SERVICE_STARTED.store(true, Ordering::Release);
    SERVICE_STOP.store(true, Ordering::Release);
    super::start_until(&SERVICE_STARTED, &SERVICE_STOP);
    assert!(
        SERVICE_STOP.load(Ordering::Acquire),
        "a refused start must not touch the stop flag"
    );
    assert!(
        SERVICE_STARTED.load(Ordering::Acquire),
        "the running service stays marked started"
    );

    // With the service marked stopped, a start clears the flag and spawns the
    // loop; stopping it then makes the spawned task clear `STARTED`, which is
    // what lets a later start be accepted again.
    SERVICE_STARTED.store(false, Ordering::Release);
    super::start_until(&SERVICE_STARTED, &SERVICE_STOP);
    assert!(
        !SERVICE_STOP.load(Ordering::Acquire),
        "a start clears the stop flag it is handed"
    );
    SERVICE_STOP.store(true, Ordering::Release);
    wait_for(
        "the spawned loop to stop and clear its started flag",
        || (!SERVICE_STARTED.load(Ordering::Acquire)).then_some(()),
    );

    // `stop_admission` sets the process-global switch production reads. No test
    // runs the production loop, and this flag is restored so one that did would
    // not inherit it.
    super::stop_admission();
    assert!(
        super::STOPPING.load(Ordering::Acquire),
        "stop_admission is what ends production admission"
    );
    super::STOPPING.store(false, Ordering::Release);

    // The production entry point itself, end to end: `start()` marks the service
    // started, `stop_admission()` ends the loop it spawned, and the loop's own
    // exit clears the flag so a later start is accepted. Holding the mock lock
    // means no other loop is running to inherit either switch.
    super::start();
    assert!(
        super::STARTED.load(Ordering::Acquire),
        "start marks the service started before it spawns"
    );
    super::stop_admission();
    wait_for(
        "the production loop to stop and clear its started flag",
        || (!super::STARTED.load(Ordering::Acquire)).then_some(()),
    );
    super::start();
    assert!(
        super::STARTED.load(Ordering::Acquire),
        "a service whose loop ended can be started again"
    );
    super::stop_admission();
    wait_for("the second production loop to stop", || {
        (!super::STARTED.load(Ordering::Acquire)).then_some(())
    });
    // The production stop is process-global; do not leak it into the next
    // serialized admission fixture.
    super::STOPPING.store(false, Ordering::Release);
}

#[tokio::test]
async fn the_loop_claims_a_row_that_arrives_after_startup_and_runs_it() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_claims_and_runs");
    let (stop, handle, _canary) = started(&fx).await;
    // Arrives after the reconcile — and only after its snapshot and scripts
    // exist, so the loop cannot claim a half-built run.
    let run = fx.prepare("call-real");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_whole_run();
    fx.ready(&run);
    // A whole consultation — reconcile, snapshot, twelve scripted verbs, the
    // report — through a mock Agent on a loaded machine. Measured 2026-12-09:
    // it finishes in well under a second alone, and this same assertion failed
    // in two full-suite runs at load 13-15 while the budget was 30 s, which is
    // the rule the stop barrier above already follows: a slow-but-passing run
    // under load must not fail the assertion that governs the outcome. The
    // assertion itself is unchanged.
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status == "delivering" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        fx.store.get(&run.id).expect("the run row").status,
        "delivering",
        "the admitted run finished; last seen {last}; rpcs={:?}",
        fx.agent.requests()
    );

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    // The work the loop admitted really ran: every phase wrote a completed step
    // against the session the mock handed out.
    let steps = fx.store.steps(&run.id).expect("steps");
    assert!(!steps.is_empty(), "the admitted run recorded steps");
    assert!(
        steps.iter().all(|step| step.status == "completed"),
        "{steps:?}"
    );
    assert!(
        steps.iter().any(|step| step.phase == "analyzing"),
        "{steps:?}"
    );
    assert_eq!(fx.status(&run.id), "delivering");
    let row = fx.store.get(&run.id).expect("the run row");
    let result = row.result.as_ref().expect("a conclusion");
    assert_eq!(result.conclusion, "Keep the cache on disk.");
    assert!(
        result.decision_audit.is_some(),
        "the audit the moderator returned is durable: {result:?}"
    );
}

#[tokio::test]
async fn an_admitted_row_that_refuses_at_preflight_is_marked_failed() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_refuses_at_preflight");
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-refused");
    // No snapshot and a foreign database: `execute` returns from its preflight,
    // so the loop's failure arm is the one that writes the row.
    fx.script_handshake(&run, "some-other-database");
    fx.ready(&run);
    let store = fx.store.clone();
    let id = run.id.clone();
    let status = tokio::task::spawn_blocking(move || {
        wait_for("the refused row to be marked failed", || {
            let status = store.get(&id).ok()?.status;
            (status == "failed").then_some(status)
        })
    })
    .await
    .expect("the refusal probe");
    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    let row = fx.store.get(&run.id).expect("the run row");
    assert_eq!(row.status, status);
    assert_eq!(row.completeness, "none");
    let error = row.error.clone().unwrap_or_default();
    assert!(
        error.contains("another Agent database"),
        "the durable error names the refusal: {error}"
    );
    // The refusal happened before any child session existed.
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, _)| command == "new_session"),
        "{:?}",
        fx.agent.requests()
    );
}

/// A mapping step that fails while its child is still running must be fenced
/// before the moderator is asked again — and the run then degrades to
/// `analysis_only` through the generic failure arm rather than the two arms that
/// match a specific kind.
#[tokio::test]
async fn a_mapping_that_fails_while_its_child_runs_is_fenced_before_any_retry() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_mapping_running");
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-running-map");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_mapping_that_keeps_running();
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status != "queued" && row.status != "claimed" && row.status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let status = fx.store.get(&run.id).expect("the run row").status;

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    // The child never reached a terminal state, so the fence gave up and the
    // step was reported unfenced instead of being retried blindly.
    let steps = fx.store.steps(&run.id).expect("steps");
    let mapping: Vec<&_> = steps
        .iter()
        .filter(|step| step.phase == "issue_mapping")
        .collect();
    assert!(
        mapping.iter().all(|step| step.status != "completed"),
        "no mapping step may be recorded as completed: {mapping:?}"
    );
    assert!(
        mapping.iter().any(|step| step
            .error
            .as_deref()
            .is_some_and(|e| e.contains("stream died"))),
        "the rejection is what failed the step: {mapping:?}"
    );
    // Degrading is not failing: the analyses survive and the run is delivered.
    assert_eq!(status, "delivering", "observed: {last}");
}

/// A moderator that never reports stops the run at the readiness probe, and
/// every participant it would have consulted is recorded as skipped rather than
/// dispatched into a known outage.
#[tokio::test]
async fn an_unreachable_moderator_skips_every_participant_it_would_consult() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_moderator_silent");
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-silent");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_without_a_moderator();
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status != "queued" && row.status != "claimed" && row.status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let status = fx.store.get(&run.id).expect("the run row").status;

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    assert_eq!(status, "failed", "observed: {last}");
    // Nobody was dispatched: each participant the moderator would have
    // consulted is recorded as skipped, and no analysis prompt ever left.
    let steps = fx.store.steps(&run.id).expect("steps");
    let skipped: Vec<&_> = steps
        .iter()
        .filter(|step| step.phase == "analyzing")
        .collect();
    assert_eq!(
        skipped.len(),
        3,
        "one skipped row per participant: {steps:?}"
    );
    assert!(
        skipped.iter().all(|step| step.status == "skipped"
            && step.error.as_deref() == Some("moderator_unavailable")),
        "every participant is skipped for the same reason: {skipped:?}"
    );
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, data)| command == "prompt"
                && data.contains(super::fixture::FusionFixture::ANALYSIS_PROMPT)),
        "the analysis prompt was never sent: {:?}",
        fx.agent.requests()
    );
}

/// The default policy with the panel moved onto a provider of its own, so a
/// tripped circuit silences the participants without silencing the moderator
/// whose readiness probe has to pass before anything is dispatched.
fn panel_on_its_own_provider() -> future_fusion::Configuration {
    let mut configuration = future_fusion::Configuration::default();
    for (index, profile) in configuration.panel.iter_mut().enumerate() {
        profile.model = format!("panel/advisor-{}", index + 1);
    }
    configuration
}

/// An open circuit is checked before an attempt is assembled and again at the
/// top of the retry loop, so a provider known to be down costs no prompt: each
/// participant is recorded as skipped and the run degrades.
#[tokio::test]
async fn an_open_panel_circuit_is_skipped_before_any_prompt_is_dispatched() {
    let _lock = mock_agent_lock();
    let fx = Admission::new_with("serve_circuit", panel_on_its_own_provider());
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-circuit");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_whole_run();
    // The moderator stays on `future`, whose health and circuit this leaves
    // alone; only the panel's provider is down before the run is admitted.
    super::resilience::declare_provider_down("panel");
    // The declaration must be visible through the very function the product
    // calls; if it is not, the arms below cannot be reached at all.
    let probe =
        super::resilience::Runtime::new(&fx.store, "owner-1", &run, Admission::SCOPE.to_string())
            .expect("a probe runtime");
    assert!(
        probe.ensure_provider("panel/advisor-1").is_err(),
        "a declared-down provider is refused"
    );
    assert!(
        probe.ensure_provider("future/qwen3.8-flash").is_ok(),
        "the moderator's provider is untouched"
    );
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status != "queued" && row.status != "claimed" && row.status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let status = fx.store.get(&run.id).expect("the run row").status;

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    let steps = fx.store.steps(&run.id).expect("steps");
    assert_eq!(status, "failed", "observed: {last}\nsteps: {steps:?}");
    let analysing: Vec<&_> = steps
        .iter()
        .filter(|step| step.phase == "analyzing")
        .collect();
    assert_eq!(
        analysing.len(),
        3,
        "one refusal per participant, none dispatched: {steps:?}"
    );
    assert!(
        analysing.iter().all(|step| step.status == "skipped"
            && step.error.as_deref() == Some("step_skipped")
            && step.failure_kind == Some(FailureKind::CircuitOpen)),
        "every participant is skipped for the open circuit: {analysing:?}"
    );
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, data)| command == "prompt"
                && data.contains(super::fixture::FusionFixture::ANALYSIS_PROMPT)),
        "the analysis prompt was never sent: {:?}",
        fx.agent.requests()
    );
}

/// A child whose session ends outside a normal completion — `failed`, `error`,
/// `cancelled`, `interrupted`, `interrupted_by_restart`, `incomplete` — is a
/// terminal condition of its own: the poll releases the run handle and reports
/// the child's status. Each status is a separate alternative in the product's
/// match, so all six are driven rather than one stranger standing in for five.
#[tokio::test]
async fn a_child_session_that_ends_outside_completion_degrades_the_mapping() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_child_failed");
    let (stop, handle, _canary) = started(&fx).await;
    let mut observed: Vec<(String, String, Option<String>)> = Vec::new();
    for status in [
        "failed",
        "error",
        "cancelled",
        "interrupted",
        "interrupted_by_restart",
        "incomplete",
    ] {
        let run = fx.prepare(&format!("call-child-{status}"));
        fx.capture_snapshot(&run);
        fx.script_handshake(&run, "db-1");
        fx.script_whole_run();
        // The mapping prompt is accepted, but its session reports a terminal
        // status: the reply is a success and only the polled state says otherwise.
        fx.agent.script_phase_turns(
            super::fixture::FusionFixture::MAPPING_PROMPT,
            &[(status, "")],
        );
        fx.ready(&run);

        let deadline = Instant::now() + Duration::from_secs(120);
        let mut last = String::new();
        while Instant::now() < deadline {
            let row = fx.store.get(&run.id).expect("the run row");
            last = format!(
                "status={} phase={} error={:?}",
                row.status, row.phase, row.error
            );
            if row.status != "queued" && row.status != "claimed" && row.status != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let row = fx.store.get(&run.id).expect("the run row");
        observed.push((status.to_string(), row.status.clone(), row.error.clone()));
        assert!(
            row.status == "delivering" || row.status == "failed",
            "a {status} child leaves the run terminal: {last}"
        );
        let steps = fx.store.steps(&run.id).expect("steps");
        let mapping: Vec<&_> = steps
            .iter()
            .filter(|step| step.phase == "issue_mapping")
            .collect();
        let expected = format!("Inner model {status}: null");
        assert!(
            mapping
                .iter()
                .any(|step| step.error.as_deref() == Some(expected.as_str())),
            "the child's own status is recorded on the mapping step for \
             {status}: {mapping:?}"
        );
    }

    // Measured, not assumed: five of the six statuses cost the map and the run
    // still delivers from the analyses; only a cancellation ends it. A future
    // change that promoted any of the other five to a run-level failure would
    // fail here, which is the point of driving all six.
    let expected: Vec<(String, String, Option<String>)> = [
        ("failed", "delivering", None),
        ("error", "delivering", None),
        ("cancelled", "failed", Some("Inner model cancelled: null")),
        ("interrupted", "delivering", None),
        ("interrupted_by_restart", "delivering", None),
        ("incomplete", "delivering", None),
    ]
    .into_iter()
    .map(|(status, run, error)| {
        (
            status.to_string(),
            run.to_string(),
            error.map(str::to_string),
        )
    })
    .collect();
    assert_eq!(
        observed, expected,
        "each terminal child status has its own run outcome"
    );
    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");
}

/// A two-advisor panel whose second model the catalog does not offer. One
/// advisor is left, which is the `single_advisor` strategy the default policy
/// never produces — its panel is three models, all callable.
fn panel_with_one_absent_model() -> future_fusion::Configuration {
    let mut configuration = future_fusion::Configuration::default();
    configuration.panel.truncate(2);
    configuration.panel[1].model = "future/absent-9".into();
    configuration
}

/// One advisor is not a panel: the run still answers, but the map and the
/// cross-review are skipped and the durable report says which strategy decided
/// it — so a later reader of the decision knows no consultation happened.
#[tokio::test]
async fn a_panel_with_one_callable_advisor_skips_the_map_and_the_review() {
    let _lock = mock_agent_lock();
    let fx = Admission::new_with("serve_single_advisor", panel_with_one_absent_model());
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-single");
    fx.capture_snapshot(&run);
    // The catalog omits the second advisor, so it is ineligible and skipped; the
    // moderator and the first advisor stay callable.
    let mut catalog = fx.catalog(&run);
    catalog["models"] = Value::Array(
        catalog["models"]
            .as_array()
            .expect("a catalog")
            .iter()
            .filter(|model| model["id"] != "absent-9")
            .cloned()
            .collect(),
    );
    fx.script_handshake_with_catalog(&run, "db-1", catalog);
    fx.script_whole_run();
    // One advisor means one `support:` objection in the packet, so the report
    // must dispose exactly that one.
    fx.script_report_for(
        "Keep the report cache on disk; measure before changing it.",
        &[1],
    );
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status != "queued" && row.status != "claimed" && row.status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = fx.store.get(&run.id).expect("the run row");

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    assert_eq!(row.status, "delivering", "observed: {last}");
    // The ineligible advisor is recorded, not silently dropped.
    let steps = fx.store.steps(&run.id).expect("steps");
    assert!(
        steps.iter().any(|step| step.phase == "analyzing"
            && step.participant == "P2"
            && step.error.as_deref() == Some("participant_unavailable")),
        "the absent advisor is recorded as skipped: {steps:?}"
    );
    let report = row.report.expect("the durable execution report");
    assert_eq!(
        report.strategy, "single_advisor",
        "one advisor is not a panel: {report:?}"
    );
    assert!(
        report
            .skipped_phases
            .iter()
            .any(|phase| phase == "issue_mapping")
            && report
                .skipped_phases
                .iter()
                .any(|phase| phase == "reviewing"),
        "the map and the review are both skipped: {report:?}"
    );
    assert_eq!(report.analysis_participants, vec!["P1".to_string()]);
}

/// `deliberation::packet` decides which objections the moderator **must** answer.
/// Its review half and its lineage half are `pub(super)` over plain values, so
/// they are testable without a run — and no run reached them: a fixture review
/// with empty `objections`/`responses` and no lineage produces only `support:*`.
#[test]
fn the_packet_lists_review_objections_responses_and_the_previous_decision() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_packet");
    let mut run = fx.prepare("call-packet");
    let review = json!({
        "participant": "P1",
        "objections": [{"participant": "P2", "quote": "q", "reason": "r", "effect": "e"}],
        "responses": [
            {"participant": "P2", "quote": "q", "decision": "disagree", "reason": "r"},
            {"participant": "P3", "quote": "q", "decision": "agree", "reason": "r"},
        ],
    })
    .to_string();
    let reviews = vec![json!({
        "participant": "P1",
        "validation_errors": [],
        "response": review,
    })];
    const RECOMMENDATION: &str = "{\"recommendation\":\"Keep it on disk\"}";
    let current = vec![
        json!({
            "participant": "P1", "response": RECOMMENDATION, "source_phase": "reviewing",
            "validation_errors": [], "forwarded_truncated": null,
        }),
        json!({
            "participant": "P2", "response": RECOMMENDATION, "source_phase": "reviewing",
            "validation_errors": [], "forwarded_truncated": null,
        }),
        // An invalid review may not manufacture a majority: it is counted as a
        // report but never as a reviewed position.
        json!({
            "participant": "P3", "response": RECOMMENDATION, "source_phase": "reviewing",
            "validation_errors": ["unmatched quotation"], "forwarded_truncated": null,
        }),
    ];
    let mapping = json!({"issues": [{"id": "I1", "topic": "existing disagreement"}],
        "consensus": [], "excluded": []});
    run.lineage = Some(future_fusion::DecisionLineage {
        revisit: future_fusion::Revisit {
            previous_run_id: "run-prev".into(),
            kind: future_fusion::RevisitKind::NewEvidence,
            reason: "a measurement arrived".into(),
            user_scope_quote: None,
        },
        previous_input: future_fusion::ConsultationInput {
            question: "Which storage shape should the cache use?".into(),
            goal: "Pick one".into(),
            background: "One measured incident".into(),
            constraints: vec![],
            parent_request: None,
            answer_only: false,
            legacy_options: vec![],
            evidence: vec!["The incident was disk-backed.".into()],
            read_scope: vec![],
        },
        previous_result: future_fusion::Conclusion {
            conclusion: "Keep it on disk.".into(),
            unresolved: vec!["Whether the incident repeats.".into()],
            ..Default::default()
        },
    });

    let packet = super::deliberation::packet(&run, &mapping, &reviews, &current);
    let objections = packet["objections"].as_object().expect("objections");
    // One `support:*` per report, the mapped issue, the review's objection and
    // its non-agreeing response — the agreeing one is not an objection.
    assert!(objections.contains_key("support:P1"), "{objections:?}");
    assert!(objections.contains_key("I1"), "{objections:?}");
    assert!(objections.contains_key("OP1-1"), "{objections:?}");
    assert!(objections.contains_key("RP1-1"), "{objections:?}");
    assert!(!objections.contains_key("RP1-2"), "{objections:?}");
    // Two agreeing reports carry the majority; the invalid third does not vote.
    let majority = objections
        .values()
        .find(|objection| objection["recommendation"].as_str() == Some("Keep it on disk"))
        .expect("the post-review majority is an objection the moderator must address");
    assert_eq!(majority["participating_count"], 3, "{majority:?}");
    // The lineage is addressable: the previous decision, its request and its
    // evidence are sources, and its unresolved item is an objection.
    let sources = packet["sources"].as_object().expect("sources");
    assert_eq!(
        sources["previous_decision"]["conclusion"],
        json!("Keep it on disk."),
        "the previous decision is addressable as a source: {:?}",
        sources["previous_decision"]
    );
    assert_eq!(
        sources["previous_request"],
        json!("Which storage shape should the cache use?")
    );
    assert_eq!(
        sources["previous_evidence:0"],
        json!("The incident was disk-backed.")
    );
    assert!(
        objections.contains_key("previous:run-prev:U1"),
        "the previous run's unresolved item is still open: {objections:?}"
    );
}

/// A map that asks the panel for cross-review is the only way into the
/// `reviewing` branch: `direct_synthesis` fires whenever `review_focus` is
/// empty, which is every other map in this module.
#[tokio::test]
async fn a_map_that_asks_for_cross_review_runs_the_panel_and_records_it() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_cross_review");
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-review");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_whole_run_with_reviews();
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status == "delivering" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        fx.store.get(&run.id).expect("the run row").status,
        "delivering",
        "the reviewed run finished; last seen {last}; rpcs={:?}",
        fx.agent.requests()
    );

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    // The panel really ran rather than being skipped: its phase has a completed
    // step against the session the mock handed the reviewer.
    let steps = fx.store.steps(&run.id).expect("steps");
    assert!(
        steps
            .iter()
            .any(|step| step.phase == "reviewing" && step.status == "completed"),
        "the cross-review phase recorded a completed step: {steps:?}"
    );
    let row = fx.store.get(&run.id).expect("the run row");
    let result = row.result.as_ref().expect("a conclusion");
    assert_eq!(result.conclusion, "Keep the cache on disk.");
}

/// `answer_only` runs report the source checks against the preserved request
/// before the row may be delivered — the arm at `fusion.rs`'s `validate_sources`
/// call, which no other fixture reaches.
#[tokio::test]
async fn an_answer_only_run_checks_its_sources_against_the_preserved_request() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_answer_only");
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare_answer_only("call-answer-only");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_answer_only("report cache", json!(null));
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status == "delivering" || row.status == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = fx.store.get(&run.id).expect("the run row");
    assert_eq!(row.status, "delivering", "last seen {last}");

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    // The source check really was carried into the durable report, which is what
    // makes this a test of the validated path rather than of the loop. An
    // answer-only report splits the two fields: `conclusion` is the public
    // justification and `final_answer` the user-facing answer
    // (`fusion.rs:618`, `Conclusion { conclusion: parsed.support, … }`).
    let result = row.result.as_ref().expect("a conclusion");
    assert_eq!(
        result.conclusion,
        "The measured incident was disk-backed, so the shape is settled."
    );
    assert_eq!(
        result.final_answer.as_deref(),
        Some("Keep the report cache on disk.")
    );
    assert!(
        result.decision_audit.is_some(),
        "the moderator's audit is durable: {result:?}"
    );
}

/// A sealed follow-up may check its answer against the **previous** request:
/// `execute` adds `lineage.previous_input.parent_request` as a second task
/// (`fusion.rs:1213-1219`), so a quote from the earlier turn is a valid source.
#[tokio::test]
async fn a_sealed_follow_up_may_check_its_answer_against_the_previous_request() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_sealed_followup");
    let (stop, handle, _canary) = started(&fx).await;

    // The first decision must be *completed*: a revisit is refused until the
    // conversation holds a completed, compatible result with a conclusion.
    let first = fx.prepare_answer_only("call-first");
    fx.capture_snapshot(&first);
    fx.script_handshake(&first, "db-1");
    fx.script_answer_only("report cache", json!(null));
    fx.ready(&first);
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if fx.store.get(&first.id).expect("the first row").status == "delivering" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        fx.store.get(&first.id).expect("the first row").status,
        "delivering",
        "the first decision has to be deliverable before it can be revisited"
    );
    fx.store
        .delivered(&first.id)
        .expect("the agent delivers the first decision");

    // A new user turn. Its source check quotes a phrase only the *previous*
    // request contains, so the run can only pass by treating that request as a
    // supplied source.
    let second = fx.prepare_sealed_followup(
        "call-followup",
        "Which storage shape should the report cache use, given the parity budget?",
        &first.id,
    );
    assert!(
        second.lineage.is_some(),
        "a revisit carries the previous decision as a lineage"
    );
    fx.capture_snapshot(&second);
    fx.script_handshake(&second, "db-1");
    fx.script_answer_only(
        "parity budget",
        json!({"decision": "maintain", "reason": "The parity budget does not change the measured shape."}),
    );
    fx.ready(&second);

    let mut last = String::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let row = fx.store.get(&second.id).expect("the follow-up row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status == "delivering" || row.status == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = fx.store.get(&second.id).expect("the follow-up row");
    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");
    assert_eq!(
        row.status, "delivering",
        "the previous request is a source for the follow-up's checks; last seen {last}"
    );
}

/// A run stopped **while its readiness round trip is in flight** must be
/// refused at the budget check, not executed.
///
/// `execute` reads the Agent's policy, and only then asks whether it still has
/// budget (`fusion.rs:185`). The row can therefore go terminal inside that one
/// round trip — a client aborting a discussion it has changed its mind about —
/// and the executor has to notice: it stops before any panel prompt, leaves the
/// cancellation as the row's outcome rather than overwriting it, and does not
/// get to write its "budget reserved" note, because the store refuses writes to
/// a terminal run.
///
/// That last refusal is the whole point of the assertion: it is why the arm's
/// `return Err(error)` line is unreachable — the note write fails first, so the
/// error that surfaces is the store's, not the timeout's.
#[tokio::test]
async fn a_run_stopped_during_its_readiness_round_trip_is_refused_at_the_budget_check() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_stopped_in_flight");
    let run = fx.prepare("call-stopped");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_whole_run();
    fx.ready(&run);
    let owner = "owner-stopped-in-flight";
    let claimed = fx
        .store
        .claim(owner)
        .expect("claim the queued row")
        .expect("a queued row");
    assert_eq!(
        claimed.id, run.id,
        "the loop claims the run it will execute"
    );
    // Hold the readiness answer so the cancellation lands inside the round trip
    // rather than before or after it.
    fx.agent
        .delay_command("get_fusion_status", Duration::from_millis(600));
    let stop = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        fx.store.cancel(&run.id).expect("stop the run");
    };
    let (result, ()) = tokio::join!(super::execute(&fx.store, owner, &run), stop);
    let error = result.expect_err("a stopped run is not executed");
    assert!(
        error.to_string().contains("Fusion stopped"),
        "the stop is what refuses it: {error}"
    );
    let row = fx.store.get(&run.id).expect("the row");
    assert_eq!(
        row.status, "cancelled",
        "the executor does not overwrite the stop with a failure"
    );
    let degradations = row
        .report
        .as_ref()
        .map(|report| report.degradations.clone())
        .unwrap_or_default();
    assert!(
        !degradations
            .iter()
            .any(|entry| entry.code == "summary_budget_reserved"),
        "a stopped run's report is not rewritten: {degradations:?}"
    );
    assert!(
        !fx.agent
            .requests()
            .iter()
            .any(|(command, _)| command == "prompt"),
        "no panel prompt may be sent for a run that stopped at preflight"
    );
}

#[tokio::test]
async fn a_panel_past_its_configured_deadline_stops_the_participants_it_waits_for() {
    let _lock = mock_agent_lock();
    let configuration = future_fusion::Configuration {
        panel_timeout_secs: Some(5),
        ..Default::default()
    };
    let fx = Admission::new_with("serve_panel_deadline", configuration);
    let (stop, handle, _canary) = started(&fx).await;
    let run = fx.prepare("call-deadline");
    fx.capture_snapshot(&run);
    fx.script_handshake(&run, "db-1");
    fx.script_whole_run();
    // The panel clock starts before its workers create their child sessions,
    // and a slow runner (Windows CI handshakes per RPC) can spend a fixed
    // budget entirely on that setup, stopping every participant before it is
    // asked anything — the failure mode `HeldBudget` exists for. Hold the
    // configured budget and release it once every participant's analysis prompt
    // is in flight, so the deadline arrives mid-prompt whatever the runner.
    let budget = super::resilience::hold_panel_budget(&run.id);
    // Only the analysis prompts need to outlive the deadline. Delaying the
    // preflight and synthesis prompts adds suite time without changing the arm.
    fx.agent.delay_prompt_containing(
        super::fixture::FusionFixture::ANALYSIS_PROMPT,
        Duration::from_millis(4500),
    );
    fx.ready(&run);

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    let mut released = false;
    while Instant::now() < deadline {
        if !released
            && fx
                .agent
                .delayed_prompts_containing(super::fixture::FusionFixture::ANALYSIS_PROMPT)
                >= 3
        {
            budget.release();
            released = true;
        }
        let row = fx.store.get(&run.id).expect("the run row");
        last = format!(
            "status={} phase={} error={:?}",
            row.status, row.phase, row.error
        );
        if row.status != "queued" && row.status != "claimed" && row.status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = fx.store.get(&run.id).expect("the run row");
    assert!(
        released,
        "every participant's analysis prompt must reach the Agent before the deadline: {last}"
    );

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");

    let steps = fx.store.steps(&run.id).expect("steps");
    let dump: Vec<String> = steps
        .iter()
        .map(|s| {
            format!(
                "{}/{} err={:?} kind={:?}",
                s.phase, s.participant, s.error, s.failure_kind
            )
        })
        .collect();
    // The stop itself leaves no trace in the durable row — the participants'
    // answers were already in flight and the drain accepted them — so what this
    // test pins is the contract the drain exists for: a deadline that fires
    // mid-prompt neither loses an accepted answer nor fails the run. That
    // `fusion.rs:739-745` executed is proven by the line measurement recorded in
    // the lane ledger, not by this assertion.
    assert_eq!(
        row.status, "delivering",
        "a panel deadline does not fail the run it interrupts: {last}"
    );
    for participant in ["P1", "P2", "P3"] {
        assert!(
            steps.iter().any(|step| step.phase == "analyzing"
                && step.participant == participant
                && step.error.is_none()),
            "the drained answer from {participant} is kept: {dump:#?}"
        );
    }
    let report = row.report.expect("the durable execution report");
    assert_eq!(
        report.strategy, "direct_synthesis",
        "synthesis ran on the drained analyses: {report:?}"
    );
    assert!(
        report.degradations.is_empty(),
        "a deadline is not recorded as a participant failure: {:?}",
        report.degradations
    );
}

/// A step row a crashed Host would leave behind: mid-flight, naming the child
/// request it started. `serve_until` reads exactly these (`unfinished_steps`)
/// and a real run cannot produce one that outlives its own executor, so the
/// restart fence can only be driven by seeding it.
fn running_step(run: &str, session: &str, agent_run: &str) -> Step {
    serde_json::from_value(json!({
        "id": format!("step-{session}"),
        "fusion_run_id": run,
        "phase": "analyzing",
        "model": "future/qwen3.8-flash",
        "participant": "P1",
        "attempt": 1,
        "input": "analyse",
        "session_id": session,
        "agent_run_id": agent_run,
        "status": "running",
        "output": "",
        "started_at": 1,
        "usage": {},
    }))
    .expect("a step record")
}

/// The startup fence: a child request that outlived a crashed Host is aborted
/// before admission, and the step that named it is closed rather than left
/// looking live.
#[tokio::test]
async fn the_restart_fence_aborts_the_child_a_dead_host_left_running() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_restart_fence");
    let run = fx.prepare("call-orphan");
    // What a Host killed mid-participant leaves: the run unfinished and the
    // step it was streaming still `running` with its child named.
    fx.store
        .record_step(&running_step(&run.id, "child-orphan", "run-orphan"))
        .expect("seed the orphan step");

    // The flag is already set, so the loop reconciles and fences and returns
    // without claiming anything: the abort can only be the fence's.
    super::serve_until(&AtomicBool::new(true))
        .await
        .expect("a stopped loop returns");

    let sent = fx
        .agent
        .last_full_request("abort")
        .expect("the orphaned child is aborted before admission");
    assert_eq!(
        sent.session_id, "child-orphan",
        "the child the dead Host started"
    );
    assert_eq!(
        sent.run_id, "run-orphan",
        "the exact child run, not its session"
    );

    // The fence is not only the abort: what reconcile returned is closed, so a
    // later reader cannot take the step for one still in flight.
    let steps = fx.store.steps(&run.id).expect("steps");
    let step = steps.first().expect("the seeded step");
    assert_eq!(step.status, "interrupted");
    assert_eq!(
        step.error.as_deref(),
        Some("Host restarted; this step was interrupted")
    );
    assert!(step.finished_at.is_some(), "the fence stamps the step");
    assert_eq!(fx.status(&run.id), "interrupted");
}

/// A run the loop claimed and then lost leaves nothing in flight: every step it
/// had open is aborted and closed, even when the store refuses to record the
/// failure itself — which is precisely the case where that bookkeeping is the
/// only durable evidence the failure happened.
#[tokio::test]
async fn a_failure_the_store_refuses_to_record_still_closes_the_steps_it_left() {
    let _lock = mock_agent_lock();
    let fx = Admission::new("serve_refused_failure");
    let (stop, handle, _canary) = started(&fx).await;

    // A second connection to the same database, so the refusal is a state of
    // the store rather than a stub of the executor. The gate is this failure's
    // own text: the handshake refuses a parent from another Agent database, and
    // nothing else ever writes that sentence into a run row.
    let db = rusqlite::Connection::open(crate::future_home_root().join("fusion").join("fusion.db"))
        .expect("the fixture store");
    db.execute_batch(
        "CREATE TRIGGER hostile_failure BEFORE UPDATE ON fusion_runs
         WHEN instr(NEW.data,'restore generation') > 0
          AND instr(coalesce(OLD.data,''),'restore generation') = 0
         BEGIN SELECT RAISE(ABORT, 'hostile failure'); END;",
    )
    .expect("install the trigger");

    let refused = fx.prepare("call-refused-failure");
    fx.store
        .record_step(&running_step(&refused.id, "child-refused", "run-refused"))
        .expect("seed the run's open step");
    fx.script_handshake(&refused, "some-other-database");
    fx.ready(&refused);

    let store = fx.store.clone();
    let id = refused.id.clone();
    let closed = tokio::task::spawn_blocking(move || {
        wait_for("the refused run's step to be closed", || {
            store
                .steps(&id)
                .ok()?
                .into_iter()
                .find(|step| step.status == "interrupted")
        })
    })
    .await
    .expect("the step probe");
    assert_eq!(
        closed.failure_kind,
        Some(FailureKind::Cancelled),
        "a step the Host gave up on is a cancellation, not a model failure"
    );
    assert!(closed.finished_at.is_some(), "{closed:?}");
    let sent = fx
        .agent
        .last_full_request("abort")
        .expect("the step's child is aborted, not left running");
    assert_eq!(sent.session_id, "child-refused");

    // The trigger did its job: the failure itself could not be written, so the
    // row stays exactly as the loop claimed it. That is what makes the mark
    // above the only record that the attempt ended.
    let row = fx.store.get(&refused.id).expect("the refused row");
    assert_eq!(row.status, "running", "{row:?}");
    assert_eq!(row.error, None, "{row:?}");

    // The positive control, same failure without the trigger: the row *does*
    // fail, and its step is closed by the same arm — so what the case above
    // measures is the store's refusal, not a different code path.
    db.execute_batch("DROP TRIGGER hostile_failure;")
        .expect("drop the trigger");
    let recorded = fx.prepare("call-recorded-failure");
    fx.store
        .record_step(&running_step(
            &recorded.id,
            "child-recorded",
            "run-recorded",
        ))
        .expect("seed the second run's open step");
    fx.script_handshake(&recorded, "some-other-database");
    fx.ready(&recorded);
    let store = fx.store.clone();
    let id = recorded.id.clone();
    let error = tokio::task::spawn_blocking(move || {
        wait_for("the recorded failure", || {
            let row = store.get(&id).ok()?;
            (row.status == "failed").then_some(row.error)
        })
    })
    .await
    .expect("the failure probe");
    assert!(
        error.unwrap_or_default().contains("another Agent database"),
        "the durable failure names the refusal"
    );
    // The row is written *before* its steps are closed — the failure arm calls
    // `store.fail` and only then interrupts what the run left open — so a step
    // read taken the moment the row turns "failed" can still see the step
    // "running". Wait for the close itself; the row's status is not that signal.
    let store = fx.store.clone();
    let id = recorded.id.clone();
    tokio::task::spawn_blocking(move || {
        wait_for("the recorded failure's step to be closed", || {
            store
                .steps(&id)
                .ok()?
                .iter()
                .any(|step| step.status == "interrupted")
                .then_some(())
        })
    })
    .await
    .expect("the step probe");
    let steps = fx.store.steps(&recorded.id).expect("steps");
    assert!(
        steps.iter().any(|step| step.status == "interrupted"),
        "the control closes its step too: {steps:?}"
    );

    stop.store(true, Ordering::Release);
    handle
        .await
        .expect("the loop returns")
        .expect("admission stops cleanly");
}
