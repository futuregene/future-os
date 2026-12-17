//! A Host-claimed Fusion consultation on a temp HOME, plus one scripted mock Agent.
//!
//! The production path is: the Agent's fusion tool calls `Store::prepare`, the
//! Host captures the workspace snapshot and admits the row (`ready`), and the
//! Host's loop (`serve`) claims it and hands it to `execute`. This fixture does
//! exactly those four steps against public API, then scripts the child sessions
//! `execute` creates. Nothing here changes product behaviour: the mock Agent is
//! the same one the bridge tests use.
//!
//! Every test that uses it must hold `mock_agent_lock()` **before** the fixture
//! (the `HomeGuard` inside takes the process-global HOME lock), and the fixture
//! must outlive the assertions.
#![allow(dead_code)]
use super::*;
use crate::auth_store::test_support::HomeGuard;
use crate::remote::test_support::{ensure_mock_agent, init_store, MockAgent};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// The one owner string every ownership check in `execute` is compared against.
pub(super) const OWNER: &str = "owner-1";

pub(super) struct FusionFixture {
    /// Namespace for the child session ids this fixture scripts, so a straggler
    /// from another test can never consume this one's answers.
    pub tag: String,
    /// Takes and holds the process-global HOME; must be created after
    /// `mock_agent_lock()` and dropped last.
    pub home: HomeGuard,
    pub dir: TempDir,
    pub workspace: PathBuf,
    pub store: Store,
    pub run: Consultation,
    pub agent: MockAgent,
}

impl FusionFixture {
    /// Prepare → admit → claim: the row `execute` expects, and nothing else.
    /// The snapshot is captured separately ([`Self::capture_snapshot`]) so the
    /// preflight refusals — which return before `Snapshot::load` — can skip it.
    pub fn new(tag: &str) -> Self {
        Self::build(tag, None)
    }

    /// The same fixture with a policy saved before the consultation is
    /// prepared — the only way to run a panel the default settings never
    /// produce (a single advisor, a panel whose models are absent).
    pub fn new_with(tag: &str, configuration: Configuration) -> Self {
        Self::build(tag, Some(configuration))
    }

    fn build(tag: &str, configuration: Option<Configuration>) -> Self {
        let home = HomeGuard::new(tag);
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.clear_requests();
        // Role bindings outlive the test that made them and child session ids are
        // deterministic, so a previous test's answer would otherwise be served to
        // this one's participant.
        agent.clear_phases();
        let dir = tempfile::tempdir().expect("a temp store root");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("a workspace");
        std::fs::write(
            workspace.join("notes.md"),
            "# notes\n\nKeep the report cache on disk.\n",
        )
        .expect("a file to snapshot");
        let store = Store::open(dir.path()).expect("a fusion store");
        if let Some(configuration) = configuration {
            store
                .update_settings(future_fusion::SettingsPatch {
                    expected_revision: 0,
                    enabled: None,
                    configuration: Some(configuration),
                })
                .expect("save the fixture policy");
        }
        let (run, created) = store
            .prepare(parent(), input(), &workspace)
            .expect("prepare the consultation");
        assert!(created, "a fresh fixture prepares a new consultation");
        store.ready(&run.id).expect("admit the consultation");
        let run = store
            .claim(OWNER)
            .expect("claim the queued consultation")
            .expect("the fixture's own row is queued");
        Self {
            tag: tag.to_string(),
            home,
            dir,
            workspace,
            store,
            run,
            agent,
        }
    }

    /// The Host's snapshot step, which `execute` loads before any model runs.
    pub fn capture_snapshot(&self) {
        future_fusion::Snapshot::capture(
            &self.workspace,
            Path::new(&self.run.snapshot_root),
            &self.run.input.read_scope,
            &AtomicBool::new(false),
            |_| true,
        )
        .expect("capture the snapshot");
    }

    pub fn config(&self) -> &Configuration {
        self.run
            .configuration
            .as_ref()
            .expect("the store snapshots a configuration")
    }

    /// The policy handshake `execute` refuses to run without.
    pub fn status(&self) -> Value {
        json!({
            "input_policy_version": future_fusion::INPUT_POLICY_VERSION,
            "generation_policy_version": self.config().version,
            "resilience_policy_version": future_fusion::RESILIENCE_POLICY_VERSION,
            "context_budget_version": future_fusion::CONTEXT_POLICY_VERSION,
            "database_id": self.run.parent.database_id,
            "agent_instance_id": "mock-agent",
            "config_revision": 7,
        })
    }

    /// A catalog in which every configured model is callable at its level.
    pub fn catalog(&self) -> Value {
        let models = self
            .config()
            .panel
            .iter()
            .chain([&self.config().moderator])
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

    /// Script the two run-level reads `execute` starts with.
    pub fn script_handshake(&self) {
        self.agent
            .script("get_fusion_status", true, self.status(), "");
        self.agent.script("list_models", true, self.catalog(), "");
    }

    /// The sentence each phase's prompt carries, which is how a script binds to
    /// a phase: the run mints its own session ids and starts the readiness
    /// probe alongside the panel, so ids and timing are both races.
    pub const PREFLIGHT_PROMPT: &'static str = "This is a Fusion readiness check";
    pub const ANALYSIS_PROMPT: &'static str = "Independently answer the discussion task";
    pub const MAPPING_PROMPT: &'static str = "Independent analyses:";
    pub const SYNTHESIS_PROMPT: &'static str = "Current participant material:";

    /// What the phase answering `needle` reports, on every attempt.
    pub fn script_phase(&self, needle: &str, text: &str) {
        self.agent.script_phase(needle, text);
    }

    /// The same, one answer per attempt: the first `prompt` gets the first
    /// answer, a retry the next, and the last answer repeats.
    pub fn script_phase_turns(&self, needle: &str, answers: &[(&str, &str)]) {
        self.agent.script_phase_turns(needle, answers);
    }

    /// Bind a phase that fails instead of answering, so the arm that handles a
    /// moderator or participant which never reports is reachable deterministically.
    pub fn script_phase_reject(&self, needle: &str, error: &str) {
        self.agent.script_phase_reject(needle, error);
    }

    /// The same, with the child left **running**: the failure must be fenced
    /// before any retry is submitted.
    pub fn script_phase_reject_while_running(&self, needle: &str, error: &str) {
        self.agent.script_phase_reject_while_running(needle, error);
    }

    /// Run the executor exactly the way `serve` does, and return its result.
    pub async fn execute(&self) -> Result<()> {
        super::execute(&self.store, OWNER, &self.run).await
    }

    /// Hold this run's configured panel budget until the returned handle
    /// releases it (see `resilience::HeldBudget`), so a deadline test is decided
    /// by the durable steps instead of the runner's child-session setup.
    pub fn hold_panel_budget(&self) -> resilience::HeldBudget {
        resilience::hold_panel_budget(&self.run.id)
    }

    /// The durable state after a run, as the UI would read it.
    pub fn finished(&self) -> Consultation {
        self.store.get(&self.run.id).expect("the run row")
    }
}

/// Drop the role bindings with the fixture: a session id this test bound must
/// not answer the next test's participant.
impl Drop for FusionFixture {
    fn drop(&mut self) {
        self.agent.clear_phases();
    }
}

pub(super) fn parent() -> future_fusion::Parent {
    future_fusion::Parent {
        database_id: "db-1".into(),
        session_id: "sess-parent".into(),
        run_id: "run-parent".into(),
        tool_call_id: "call-1".into(),
    }
}

pub(super) fn input() -> future_fusion::ConsultationInput {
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
    }
}
