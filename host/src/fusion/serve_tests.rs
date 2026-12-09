//! The admission loop (`serve_until`) driven directly.
//!
//! Production calls it with the process-global `STOPPING`, which no test can
//! reach: flipping it would end admission for every other test in the binary.
//! The extraction exists so a test can pass its own flag and stop the loop
//! without touching the service's switch.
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
    fn new(tag: &str) -> Self {
        let home = HomeGuard::new(tag);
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
        self.agent.script(
            "list_models",
            true,
            json!({"models": models, "defaultModel": "", "isScoped": false}),
            "",
        );
    }

    fn script_child(&self, session: &str, report: &str) {
        self.agent
            .script("new_session", true, json!({"sessionId": session}), "");
        for _ in 0..4 {
            self.agent.script_for(
                "get_state",
                session,
                true,
                json!({
                    "sessionId": session,
                    "requestedRun": {"runId": session, "status": "completed", "error": ""},
                    "usage": {"inputTokens": 10, "outputTokens": 5},
                }),
                "",
            );
            self.agent.script_for(
                "get_runtime_metrics",
                session,
                true,
                json!({
                    "eventJournalError": null,
                    "eventJournal": {"modelOutputProgress": {"runId": "", "bytes": 0}},
                }),
                "",
            );
        }
        for _ in 0..2 {
            self.agent.script_for(
                "get_last_assistant_text",
                session,
                true,
                json!({"text": report}),
                "",
            );
        }
    }

    /// Every phase, in the order the session queue hands the ids out.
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
        self.script_child("sess-preflight", "READY");
        for index in 1..=3 {
            self.script_child(&format!("sess-analysis-{index}"), ANALYSIS);
        }
        self.script_child("sess-mapping", &mapping);
        // The deliberation packet lists one `support:*` objection per
        // participant, so the moderator's final report is the audit JSON —
        // plain prose is refused by `deliberation::validate`.
        let dispositions = (1..=3)
            .map(|index| {
                json!({
                    "id": format!("support:P{index}"),
                    "decision": "accepted",
                    "reason": "The participant's reasoning matches the measured incident.",
                    "effect": "It supports keeping the cache on disk.",
                    "basis": [{"source_id": format!("report:P{index}"), "quote": ANALYSIS}],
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
        self.script_child("sess-synthesis", &synthesis);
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
