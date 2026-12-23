//! Pure, deterministic continuation policy for per-session Persistent Mode.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistentLimits {
    pub max_rounds: u32,
    pub max_duration_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_credits_micros: Option<u64>,
    /// Optional warning-only threshold. Crossing it never pauses the task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soft_credit_limit_micros: Option<u64>,
}
impl Default for PersistentLimits {
    fn default() -> Self {
        Self {
            max_rounds: 12,
            max_duration_ms: 1_800_000,
            // Credits are an explicit opt-in cap; round and time limits still
            // bound unattended work by default.
            max_credits_micros: None,
            soft_credit_limit_micros: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    #[default]
    Paused,
    Active,
    Waiting,
    Done,
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub objective: String,
    pub root_user_entry_id: String,
    /// Question waiting for the user when the current goal cannot yet be
    /// derived from the conversation. Empty objective + this set means the
    /// mode waits for the answer instead of starting an automatic round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clarification: Option<String>,
    /// Earlier clarification exchanges, kept for the next objective proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clarification_context: Option<String>,
    pub revision: u64,
    pub generation: u64,
    /// First control revision of this generation. Legacy records default to
    /// zero and require an exact match until the next generation.
    pub generation_revision: u64,
    pub phase: TaskPhase,
    pub enabled: bool,
    pub current_run_id: Option<String>,
    pub rounds: u32,
    pub limits: PersistentLimits,
    pub spent_micros: u64,
    /// Amount reserved for the model request currently in flight.
    pub reserved_micros: u64,
    /// Conservative budget hold for interrupted requests with no final usage.
    /// This is not an actual provider charge.
    pub unconfirmed_micros: u64,
    pub soft_limit_warned: bool,
    pub pending_ticket: bool,
    pub ticket_id: Option<String>,
    pub wake_at_ms: Option<i64>,
    pub wake_condition: Option<String>,
    pub progress: String,
    pub evidence_refs: Vec<String>,
    pub stagnation: u32,
    pub last_progress_fingerprint: Option<String>,
    pub last_round_fingerprint: Option<String>,
    pub verification: Option<String>,
    pub finish_summary: Option<String>,
    pub finish_pending: bool,
    pub started_at_ms: i64,
    pub deadline_ms: i64,
    pub paused_at_ms: Option<i64>,
    pub human_wait_ms: i64,
    pub pause_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Start {
        objective: String,
        root_user_entry_id: String,
    },
    Off,
    Pause {
        reason: String,
    },
    Resume,
    Stop,
    SetLimits(PersistentLimits),
    ResumeFromRestart,
    UpdateProgress {
        summary: String,
        evidence_refs: Vec<String>,
        /// Host-computed content fingerprint for file evidence. When present,
        /// wording changes alone do not reset stagnation.
        artifact_fingerprint: Option<String>,
    },
    SetVerification(Option<String>),
    Rebind {
        objective: String,
        root_user_entry_id: String,
    },
    Charge {
        micros: u64,
    },
    /// Host-side round settlement. Progress is judged once per round from
    /// verifiable evidence, independently of model-authored progress wording.
    RoundSettled {
        fingerprint: String,
    },
    /// Hold an estimated amount before a paid model request.
    Reserve {
        micros: u64,
    },
    /// Settle the current reservation with the actual charge and release it.
    Settle {
        micros: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Continue,
    WaitUntil(i64),
    WaitHuman,
    Done,
    Stop(String),
}

impl Task {
    pub fn new(
        id: String,
        objective: String,
        root_user_entry_id: String,
        now_ms: i64,
        limits: PersistentLimits,
    ) -> Self {
        Self {
            id,
            objective,
            root_user_entry_id,
            revision: 1,
            generation: 1,
            generation_revision: 1,
            phase: TaskPhase::Active,
            enabled: true,
            limits: limits.clone(),
            deadline_ms: now_ms.saturating_add(limits.max_duration_ms),
            started_at_ms: now_ms,
            ..Default::default()
        }
    }
    fn advance_generation(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.generation_revision = self.revision.saturating_add(1);
    }
    fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
    fn terminal(&self) -> bool {
        matches!(self.phase, TaskPhase::Done | TaskPhase::Stopped)
    }
    pub fn committed_micros(&self) -> u64 {
        self.spent_micros
            .saturating_add(self.reserved_micros)
            .saturating_add(self.unconfirmed_micros)
    }
    fn invalidate_finish(&mut self) {
        self.finish_pending = false;
        self.finish_summary = None;
    }
    fn mark_soft_limit(&mut self) {
        if self
            .limits
            .soft_credit_limit_micros
            .is_some_and(|limit| self.committed_micros() >= limit)
        {
            self.soft_limit_warned = true;
        }
    }
    pub fn apply(&mut self, c: Control, now_ms: i64) -> Result<(), &'static str> {
        match c {
            Control::Off => {
                if matches!(self.phase, TaskPhase::Active | TaskPhase::Waiting)
                    || (self.phase == TaskPhase::Paused && self.enabled)
                {
                    self.invalidate_finish();
                    self.pause_reason = Some("user_off".into());
                    self.enabled = false;
                    self.pending_ticket = false;
                    self.ticket_id = None;
                    self.wake_at_ms = None;
                    self.advance_generation();
                    if matches!(self.phase, TaskPhase::Active | TaskPhase::Waiting) {
                        self.phase = TaskPhase::Paused;
                        self.paused_at_ms = Some(now_ms);
                    }
                    self.bump();
                }
            }
            Control::Pause { reason } => {
                if !self.terminal() && self.enabled {
                    if self.paused_at_ms.is_none() {
                        self.paused_at_ms = Some(now_ms);
                    }
                    self.invalidate_finish();
                    self.pause_reason = Some(reason);
                    self.phase = TaskPhase::Paused;
                    self.pending_ticket = false;
                    self.ticket_id = None;
                    self.wake_at_ms = None;
                    self.advance_generation();
                    self.bump();
                }
            }
            Control::Resume => {
                if self.terminal() {
                    return Err("completed task cannot resume");
                }
                if !self.enabled || self.phase == TaskPhase::Paused {
                    if let Some(p) = self.paused_at_ms.take() {
                        let paused = (now_ms - p).max(0);
                        self.human_wait_ms = self.human_wait_ms.saturating_add(paused);
                        self.deadline_ms = self.deadline_ms.saturating_add(paused);
                    }
                    self.enabled = true;
                    self.phase = TaskPhase::Active;
                    self.pause_reason = None;
                    self.pending_ticket = false;
                    self.advance_generation();
                    self.bump();
                }
            }
            Control::Stop => {
                if !self.terminal() {
                    self.enabled = false;
                    self.pending_ticket = false;
                    self.wake_at_ms = None;
                    self.invalidate_finish();
                    self.phase = TaskPhase::Stopped;
                    self.ticket_id = None;
                    self.advance_generation();
                    self.bump();
                }
            }
            Control::SetLimits(l) => {
                if l.max_rounds == 0 {
                    return Err("maxRounds must be positive");
                }
                if l.max_duration_ms <= 0 {
                    return Err("maxDurationMs must be positive");
                }
                let elapsed = now_ms
                    .saturating_sub(self.started_at_ms)
                    .saturating_sub(self.human_wait_ms);
                self.limits = l;
                self.soft_limit_warned = self
                    .limits
                    .soft_credit_limit_micros
                    .is_some_and(|limit| self.committed_micros() >= limit);
                self.deadline_ms = self
                    .started_at_ms
                    .saturating_add(self.human_wait_ms)
                    .saturating_add(self.limits.max_duration_ms)
                    .max(self.started_at_ms.saturating_add(elapsed));
                self.bump();
            }
            Control::ResumeFromRestart => {
                if self.finish_pending {
                    self.invalidate_finish();
                }
                self.current_run_id = None;
                if !self.terminal()
                    && (matches!(self.phase, TaskPhase::Active | TaskPhase::Waiting)
                        || self.pending_ticket)
                {
                    self.phase = TaskPhase::Paused;
                    self.pause_reason = Some("restart".into());
                    self.pending_ticket = false;
                    self.ticket_id = None;
                    self.paused_at_ms = Some(now_ms);
                    self.advance_generation();
                    self.bump();
                }
            }
            Control::UpdateProgress {
                summary,
                evidence_refs,
                artifact_fingerprint,
            } => {
                self.last_progress_fingerprint = Some(
                    artifact_fingerprint
                        .map(|fingerprint| format!("artifact:{fingerprint}"))
                        .unwrap_or_else(|| {
                            format!("{}|{}", summary.trim(), evidence_refs.join(","))
                        }),
                );
                self.progress = summary;
                self.evidence_refs = evidence_refs;
                self.bump();
            }
            Control::SetVerification(v) => {
                self.invalidate_finish();
                self.verification = v;
                self.bump();
            }
            Control::Rebind {
                objective,
                root_user_entry_id,
            } => {
                if objective.trim().is_empty() {
                    return Err("objective cannot be empty");
                }
                self.verification = None;
                self.objective = objective;
                self.root_user_entry_id = root_user_entry_id;
                self.clarification = None;
                self.clarification_context = None;
                self.progress.clear();
                self.evidence_refs.clear();
                self.stagnation = 0;
                self.last_progress_fingerprint = None;
                self.last_round_fingerprint = None;
                self.finish_pending = false;
                self.finish_summary = None;
                self.pending_ticket = false;
                self.ticket_id = None;
                self.wake_at_ms = None;
                self.wake_condition = None;
                self.current_run_id = None;
                self.enabled = true;
                self.phase = TaskPhase::Active;
                self.pause_reason = None;
                self.paused_at_ms = None;
                self.advance_generation();
                self.bump();
            }
            Control::Charge { micros } => {
                self.spent_micros = self.spent_micros.saturating_add(micros);
                self.mark_soft_limit();
                self.bump();
            }
            Control::RoundSettled { fingerprint } => {
                if self.last_round_fingerprint.as_deref() == Some(fingerprint.as_str()) {
                    self.stagnation = self.stagnation.saturating_add(1);
                } else {
                    self.stagnation = 0;
                    self.last_round_fingerprint = Some(fingerprint);
                }
                self.bump();
            }
            // Accounting changes are protected by storage compare-and-swap.
            // They must not invalidate a client's control revision.
            Control::Reserve { micros } => {
                if let Some(limit) = self.limits.max_credits_micros {
                    let committed = self.committed_micros();
                    if committed.saturating_add(micros) > limit {
                        return Err("credit_limit");
                    }
                }
                self.reserved_micros = self.reserved_micros.saturating_add(micros);
                self.mark_soft_limit();
            }
            Control::Settle { micros } => {
                self.reserved_micros = 0;
                self.spent_micros = self.spent_micros.saturating_add(micros);
                self.mark_soft_limit();
            }
            Control::Start { .. } => return Err("Start creates a task"),
        }
        Ok(())
    }
    pub fn can_continue(&self, now_ms: i64) -> Result<(), &'static str> {
        if !self.enabled || self.terminal() || self.phase == TaskPhase::Paused {
            return Err("not_active");
        }
        if self.rounds >= self.limits.max_rounds {
            return Err("round_limit");
        }
        if now_ms >= self.deadline_ms {
            return Err("time_limit");
        }
        if self
            .limits
            .max_credits_micros
            .is_some_and(|l| self.committed_micros() >= l)
        {
            return Err("credit_limit");
        }
        if self.stagnation >= 3 {
            return Err("no_progress");
        }
        Ok(())
    }
    pub fn next_action(&self, now_ms: i64, human_input: bool, approval_pending: bool) -> Action {
        if self.phase == TaskPhase::Done {
            return Action::Done;
        }
        if self.phase == TaskPhase::Stopped || !self.enabled {
            return Action::Stop("mode_off".into());
        }
        if human_input || approval_pending || self.phase == TaskPhase::Paused {
            return Action::WaitHuman;
        }
        if let Err(r) = self.can_continue(now_ms) {
            return Action::Stop(r.into());
        }
        if let Some(u) = self.wake_at_ms {
            if u > now_ms {
                return Action::WaitUntil(u);
            }
        }
        Action::Continue
    }
    pub fn render_context(&self, verifier: Option<&str>, max_chars: usize) -> String {
        let mut t=format!("Persistent Mode is active for this session. Objective: {}\nRound {}/{}; progress:\n{}\nCall persistent_finish when the objective is verified complete; persistent_wait to wait without polling; persistent_pause when only the user can decide. Normal end without finish will continue automatically. Scope and permissions are unchanged. Do not repeat completed side effects or claim unverified success.",self.objective.trim(),self.rounds+1,self.limits.max_rounds,if self.progress.trim().is_empty(){"(none yet)"}else{self.progress.trim()});
        if let Some(v) = verifier.filter(|v| !v.trim().is_empty()) {
            t.push_str(&format!("\nUser verification command (host-enforced): {v}"));
        }
        if t.chars().count() > max_chars {
            t = t
                .chars()
                .take(max_chars.saturating_sub(1))
                .collect::<String>()
                + "…";
        }
        t
    }
}
pub fn next_action(task: &Task, now_ms: i64, human: bool, approval: bool) -> Action {
    task.next_action(now_ms, human, approval)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task() -> Task {
        Task::new(
            "p".into(),
            "fix tests".into(),
            "u1".into(),
            1000,
            PersistentLimits::default(),
        )
    }
    #[test]
    fn off_resume_preserves_progress_and_revokes_generation() {
        let mut t = task();
        t.progress = "two fixed".into();
        let g = t.generation;
        t.apply(Control::Off, 2000).unwrap();
        assert_eq!(
            t.next_action(2100, false, false),
            Action::Stop("mode_off".into())
        );
        t.apply(Control::Resume, 3000).unwrap();
        assert!(t.enabled && t.generation > g);
        assert_eq!(t.progress, "two fixed");
    }
    #[test]
    fn terminal_not_resurrected() {
        let mut t = task();
        t.apply(Control::Stop, 2).unwrap();
        assert!(t.apply(Control::Resume, 3).is_err());
    }
    #[test]
    fn stagnation_pauses_automatic_work() {
        let mut t = task();
        for _ in 0..4 {
            t.apply(
                Control::RoundSettled {
                    fingerprint: "host:same".into(),
                },
                2,
            )
            .unwrap();
        }
        assert_eq!(t.can_continue(10), Err("no_progress"));
    }
    #[test]
    fn artifact_fingerprint_overrides_rewording_but_changed_artifact_progresses() {
        let mut t = task();
        for _ in 0..4 {
            t.apply(
                Control::UpdateProgress {
                    summary: "rewording".into(),
                    evidence_refs: vec!["answer.txt".into()],
                    artifact_fingerprint: Some("answer.txt:1:aaa".into()),
                },
                2,
            )
            .unwrap();
            t.apply(
                Control::RoundSettled {
                    fingerprint: "host:answer.txt:1:aaa".into(),
                },
                2,
            )
            .unwrap();
        }
        assert_eq!(t.can_continue(10), Err("no_progress"));
        t.apply(
            Control::RoundSettled {
                fingerprint: "host:answer.txt:2:bbb".into(),
            },
            2,
        )
        .unwrap();
        assert_eq!(t.stagnation, 0);
        assert_eq!(t.can_continue(10), Ok(()));
    }

    #[test]
    fn reservation_holds_cap_and_soft_threshold_is_warning_only() {
        let mut t = task();
        t.limits.max_credits_micros = Some(100);
        t.limits.soft_credit_limit_micros = Some(50);
        t.apply(Control::Reserve { micros: 60 }, 2).unwrap();
        assert_eq!((t.spent_micros, t.reserved_micros), (0, 60));
        assert!(t.soft_limit_warned);
        assert_eq!(
            t.apply(Control::Reserve { micros: 41 }, 2),
            Err("credit_limit")
        );
        t.apply(Control::Settle { micros: 40 }, 2).unwrap();
        assert_eq!((t.spent_micros, t.reserved_micros), (40, 0));
        t.apply(Control::Reserve { micros: 60 }, 2).unwrap();
        assert_eq!(t.spent_micros + t.reserved_micros, 100);
        t.apply(Control::Settle { micros: 65 }, 2).unwrap();
        assert_eq!(t.spent_micros, 105);
        assert_eq!(t.can_continue(2), Err("credit_limit"));
    }

    #[test]
    fn reservation_without_hard_cap_never_blocks() {
        let mut t = task();
        t.limits.soft_credit_limit_micros = Some(10);
        t.apply(Control::Reserve { micros: 20 }, 2).unwrap();
        assert_eq!(t.reserved_micros, 20);
        assert!(t.soft_limit_warned);
        assert_eq!(t.can_continue(2), Ok(()));
    }

    #[test]
    fn default_budget_has_no_credit_cap() {
        let limits = PersistentLimits::default();
        assert_eq!(limits.max_credits_micros, None);
        let mut t = task();
        t.spent_micros = 5_000_000;
        assert_eq!(t.can_continue(2), Ok(()));
    }
    #[test]
    fn budgets_are_hard() {
        let mut t = task();
        t.rounds = 12;
        assert_eq!(t.can_continue(2), Err("round_limit"));
        let mut t = task();
        t.limits.max_credits_micros = Some(5);
        t.spent_micros = 5;
        assert_eq!(t.can_continue(2), Err("credit_limit"));
        let t = task();
        assert_eq!(t.can_continue(1_801_000), Err("time_limit"));
    }
    #[test]
    fn human_and_approval_win() {
        let mut t = task();
        t.wake_at_ms = Some(500);
        assert_eq!(t.next_action(1, false, false), Action::WaitUntil(500));
        assert_eq!(t.next_action(1, true, false), Action::WaitHuman);
        assert_eq!(t.next_action(1, false, true), Action::WaitHuman);
        assert_eq!(t.next_action(600, false, false), Action::Continue);
    }
    #[test]
    fn restart_pauses_and_clears_ticket() {
        let mut t = task();
        t.phase = TaskPhase::Waiting;
        t.wake_at_ms = Some(99);
        t.pending_ticket = true;
        t.finish_pending = true;
        t.finish_summary = Some("stale".into());
        t.apply(Control::ResumeFromRestart, 20).unwrap();
        assert_eq!(t.phase, TaskPhase::Paused);
        assert!(!t.pending_ticket);
        assert!(!t.finish_pending && t.finish_summary.is_none());
        assert_eq!(t.current_run_id, None);
    }
    #[test]
    fn thousand_hot_switches_preserve_budget() {
        let mut t = task();
        let mut seed = 7u64;
        for i in 0..1000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            match seed % 6 {
                0 => {
                    let _ = t.apply(Control::Off, i);
                }
                1 => {
                    let _ = t.apply(Control::Resume, i);
                }
                2 => {
                    let _ = t.apply(Control::Pause { reason: "x".into() }, i);
                }
                3 => t.apply(Control::Charge { micros: 1 }, i).unwrap(),
                4 => t
                    .apply(
                        Control::UpdateProgress {
                            summary: format!("s{}", t.spent_micros),
                            evidence_refs: vec![],
                            artifact_fingerprint: None,
                        },
                        i,
                    )
                    .unwrap(),
                _ => {
                    let _ = t.apply(
                        Control::SetLimits(PersistentLimits {
                            max_rounds: 100,
                            max_duration_ms: 10_000_000,
                            max_credits_micros: None,
                            soft_credit_limit_micros: None,
                        }),
                        i,
                    );
                }
            }
            assert!(t.spent_micros <= 1000);
        }
    }
    #[test]
    fn context_bounded_and_roundtrips() {
        let t = task();
        let s = t.render_context(Some("cargo test"), 40);
        assert!(s.chars().count() <= 40);
        let raw = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Task>(&raw).unwrap(), t);
    }

    #[test]
    fn pause_reason_survives_until_resume_and_tracks_user_off() {
        let mut t = task();
        t.apply(
            Control::Pause {
                reason: "credit_limit".into(),
            },
            2_000,
        )
        .unwrap();
        assert_eq!(t.pause_reason.as_deref(), Some("credit_limit"));
        t.apply(Control::Resume, 3_000).unwrap();
        assert_eq!(t.pause_reason, None);
        t.apply(Control::Off, 4_000).unwrap();
        assert_eq!(t.pause_reason.as_deref(), Some("user_off"));
    }

    #[test]
    fn repeated_off_is_idempotent() {
        let mut t = task();
        t.apply(Control::Off, 2_000).unwrap();
        let (rev, gen) = (t.revision, t.generation);
        t.apply(Control::Off, 3_000).unwrap();
        assert_eq!((t.revision, t.generation), (rev, gen));
    }

    #[test]
    fn pause_time_is_not_charged_and_expired_task_stays_expired() {
        let mut t = task();
        t.apply(
            Control::Pause {
                reason: "human".into(),
            },
            11_000,
        )
        .unwrap();
        t.apply(Control::Resume, 41_000).unwrap();
        assert_eq!(t.deadline_ms, 1_000 + 1_800_000 + 30_000);
        assert_eq!(t.human_wait_ms, 30_000);
        let mut expired = task();
        expired
            .apply(
                Control::Pause {
                    reason: "human".into(),
                },
                2_000_000,
            )
            .unwrap();
        expired.apply(Control::Resume, 2_010_000).unwrap();
        assert_eq!(expired.can_continue(2_010_000), Err("time_limit"));
    }

    #[test]
    fn rebind_replaces_objective_but_keeps_spent_budget() {
        let mut t = task();
        t.verification = Some("old check".into());
        t.spent_micros = 77;
        let old = t.generation;
        t.apply(
            Control::Rebind {
                objective: "new task".into(),
                root_user_entry_id: "u2".into(),
            },
            5_000,
        )
        .unwrap();
        assert_eq!(t.objective, "new task");
        assert!(t.verification.is_none());
        assert_eq!(t.spent_micros, 77);
        assert!(t.generation > old);
        assert!(t.progress.is_empty());
    }

    #[test]
    fn json_wire_is_camel_case() {
        let raw = serde_json::to_value(task()).unwrap();
        assert!(raw.get("spentMicros").is_some());
        assert!(raw.get("rootUserEntryId").is_some());
        assert!(raw.get("limits").unwrap().get("maxDurationMs").is_some());
    }
}
