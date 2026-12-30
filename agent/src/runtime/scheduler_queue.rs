use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use super::{BusyPolicy, RunAck};

pub const DEFAULT_SESSION_QUEUE_CAPACITY: usize = 128;
pub const DEFAULT_SESSION_QUEUE_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_REQUEST_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_GLOBAL_QUEUE_CAPACITY: usize = 4_096;
pub const DEFAULT_GLOBAL_QUEUE_BYTES: usize = 512 * 1024 * 1024;

/// How long a queued prompt may wait *with nothing running in front of it* and
/// still start by itself.
///
/// A queue entry is a message written against a run that was in flight. While
/// that run is finishing, running it is what the writer asked for — however
/// long the run takes. An hour of *silence* is a different thing: the
/// conversation has moved on, the reader is elsewhere, and the Agent spending
/// their credits on it is the expensive kind of being wrong. Past this age,
/// measured only over time the session spent idle, a queued prompt is parked as
/// `stale` — still listed, still theirs, started only when they say so.
///
/// The distinction is the whole rule (see [`QueueBoundary`]): a message queued
/// into a 57-minute turn is fresh when that turn ends, because that wait is the
/// wait it signed up for. A message left behind by a session that stopped
/// without draining it is not.
///
/// One definition, read by the dequeue path; clients never keep their own copy
/// of the rule.
pub const QUEUED_RUN_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

/// Which boundary is draining the queue, because it decides what "too old" means.
///
/// The age of a queued prompt is only evidence of abandonment when nothing was
/// running in front of it. Measured from acceptance alone it says something
/// else entirely: a long turn — the normal shape of an Agent working session,
/// where an hour is unremarkable — ages out everything written into it, so the
/// messages a reader sent *while the work was going* are exactly the ones that
/// never run. That is backwards, and it is what the first version of this rule
/// did: a 57-minute run parked four reports in a row at its own turn boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueBoundary {
    /// A run just ended and what waited behind it is starting right now. Every
    /// row's wait was served by that run (or by the stretch of work it belongs
    /// to), so nothing here is stale: the writer asked for exactly this.
    AfterRun,
    /// Nothing was running in front of the queue: a send arriving on an idle
    /// session, a reader releasing a parked row, recovery after a restart. Age
    /// now means what the rule intends — it waited while nothing happened.
    Idle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledRunRequest {
    pub session_id: String,
    pub run_id: String,
    pub run_sequence: u64,
    pub client_request_id: String,
    pub request_digest: String,
    pub busy_policy: BusyPolicy,
    pub payload: Value,
    pub accepted_at: String,
    pub payload_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuedCancellationReason {
    Cancelled,
    Superseded,
    SessionDeleted,
}

impl QueuedCancellationReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
            Self::SessionDeleted => "session_deleted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TerminalRunAck {
    pub run_id: String,
    pub run_sequence: u64,
    pub client_request_id: String,
    pub state: String,
    pub reason: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RunQueueError {
    #[error("session is being deleted")]
    Deleting,
    #[error("session persistence is unavailable: {0}")]
    PersistenceUnavailable(String),
    #[error("run_id `{0}` contains unsafe characters")]
    InvalidRunId(String),
    #[error("client_request_id must not be empty")]
    MissingClientRequestId,
    #[error("client_request_id `{0}` was already used with a different request")]
    DuplicateRequestConflict(String),
    #[error("run_id `{0}` already exists in this Agent instance")]
    DuplicateRunId(String),
    #[error("supersede_session requires the atomic session scheduler operation")]
    SupersedeRequiresSessionOperation,
    #[error("session queue is full (limit {limit})")]
    QueueFull { limit: usize },
    #[error("request snapshot is too large ({actual} bytes; limit {limit})")]
    RequestTooLarge { actual: usize, limit: usize },
    #[error("session queue memory limit exceeded ({actual} bytes; limit {limit})")]
    QueueBytesExceeded { actual: usize, limit: usize },
    #[error("global queue is full (limit {limit})")]
    GlobalQueueFull { limit: usize },
    #[error("global queue memory limit exceeded ({actual} bytes; limit {limit})")]
    GlobalQueueBytesExceeded { actual: usize, limit: usize },
    #[error("session already has active run `{0}`")]
    ActiveRunExists(String),
    #[error("there is no queued run to start")]
    QueueEmpty,
    #[error("run `{0}` is not queued")]
    RunNotQueued(String),
    #[error("run `{0}` has no editable prompt payload")]
    PayloadNotEditable(String),
    #[error("run `{actual}` cannot become terminal; active run is {expected:?}")]
    RunNotActive {
        expected: Option<String>,
        actual: String,
    },
    #[error("run sequence space is exhausted for this Agent instance")]
    SequenceExhausted,
}

#[derive(Debug, Clone)]
struct RequestIdentity {
    digest: String,
    run_id: String,
    run_sequence: u64,
}

/// Why a queued prompt is waiting for a person instead of running itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkReason {
    /// It waited past `stale_after`.
    TooOld,
    /// Its `queuedAt` could not be read, so its age is unknowable.
    UnknownAge,
}

impl ParkReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooOld => "stale",
            Self::UnknownAge => "unknown_age",
        }
    }
}

/// One prompt parked by this pass, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedRun {
    pub run_id: String,
    pub reason: ParkReason,
}

/// A queued prompt set aside until someone releases it, with the reason it was.
#[derive(Debug, Clone)]
struct HeldRun {
    request: ScheduledRunRequest,
    reason: ParkReason,
}

/// Where one waiting prompt currently lives: the startable queue or the parked
/// list. Both are the reader's rows; a command that takes one back, or corrects
/// its words, has to reach either.
#[derive(Debug, Clone, Copy)]
enum At {
    Queued(usize),
    Held(usize),
}

#[derive(Debug)]
struct QueueState {
    next_sequence: u64,
    active: Option<(ScheduledRunRequest, u64)>,
    queued: VecDeque<ScheduledRunRequest>,
    /// Queued prompts too old to start on their own (or with no readable age).
    /// They keep their place in the order the reader sees, and are moved back
    /// into `queued` only when someone asks for them.
    held: Vec<HeldRun>,
    queued_bytes: usize,
    requests: HashMap<String, RequestIdentity>,
    run_ids: HashSet<String>,
    terminal_acks: VecDeque<TerminalRunAck>,
}

#[derive(Debug, Default)]
struct GlobalBudgetState {
    count: usize,
    bytes: usize,
}

#[derive(Debug)]
pub struct GlobalQueueBudget {
    max_count: usize,
    max_bytes: usize,
    state: Mutex<GlobalBudgetState>,
}

impl GlobalQueueBudget {
    pub fn new(max_count: usize, max_bytes: usize) -> Self {
        Self {
            max_count,
            max_bytes,
            state: Mutex::new(GlobalBudgetState::default()),
        }
    }

    pub fn defaults() -> Self {
        Self::new(DEFAULT_GLOBAL_QUEUE_CAPACITY, DEFAULT_GLOBAL_QUEUE_BYTES)
    }

    fn reserve(&self, bytes: usize) -> Result<(), RunQueueError> {
        let mut state = self.state.lock();
        if state.count >= self.max_count {
            return Err(RunQueueError::GlobalQueueFull {
                limit: self.max_count,
            });
        }
        let new_bytes = state.bytes.saturating_add(bytes);
        if new_bytes > self.max_bytes {
            return Err(RunQueueError::GlobalQueueBytesExceeded {
                actual: new_bytes,
                limit: self.max_bytes,
            });
        }
        state.count += 1;
        state.bytes = new_bytes;
        Ok(())
    }

    fn release(&self, bytes: usize) {
        let mut state = self.state.lock();
        state.count = state.count.saturating_sub(1);
        state.bytes = state.bytes.saturating_sub(bytes);
    }

    fn replace_queued(
        &self,
        released_count: usize,
        released_bytes: usize,
        new_bytes: usize,
    ) -> Result<(), RunQueueError> {
        let mut state = self.state.lock();
        let base_count = state.count.saturating_sub(released_count);
        let base_bytes = state.bytes.saturating_sub(released_bytes);
        if base_count >= self.max_count {
            return Err(RunQueueError::GlobalQueueFull {
                limit: self.max_count,
            });
        }
        let projected_bytes = base_bytes.saturating_add(new_bytes);
        if projected_bytes > self.max_bytes {
            return Err(RunQueueError::GlobalQueueBytesExceeded {
                actual: projected_bytes,
                limit: self.max_bytes,
            });
        }
        state.count = base_count + 1;
        state.bytes = projected_bytes;
        Ok(())
    }

    /// Same reservation, new size: one waiting prompt was edited in place, so
    /// the row count does not move and only its bytes change.
    fn resize(&self, from_bytes: usize, to_bytes: usize) -> Result<(), RunQueueError> {
        let mut state = self.state.lock();
        let projected_bytes = state
            .bytes
            .saturating_sub(from_bytes)
            .saturating_add(to_bytes);
        if projected_bytes > self.max_bytes {
            return Err(RunQueueError::GlobalQueueBytesExceeded {
                actual: projected_bytes,
                limit: self.max_bytes,
            });
        }
        state.bytes = projected_bytes;
        Ok(())
    }

    pub fn usage(&self) -> (usize, usize) {
        let state = self.state.lock();
        (state.count, state.bytes)
    }
}

/// Process-local FIFO for one session.
///
/// This deliberately has no persistence hooks. GUI/TUI reconnects to the same
/// Agent instance can query it; an Agent restart drops queued work and changes
/// the process `agent_instance_id` exposed by the control plane.
#[derive(Debug)]
pub struct InMemoryRunQueue {
    session_id: String,
    capacity: usize,
    max_queue_bytes: usize,
    max_request_bytes: usize,
    global_budget: std::sync::Arc<GlobalQueueBudget>,
    recent_ack_limit: usize,
    stale_after: std::time::Duration,
    state: Mutex<QueueState>,
}

impl InMemoryRunQueue {
    pub fn new(session_id: impl Into<String>, next_sequence: u64) -> Self {
        Self::with_limits_and_global(
            session_id,
            next_sequence,
            DEFAULT_SESSION_QUEUE_CAPACITY,
            DEFAULT_SESSION_QUEUE_BYTES,
            DEFAULT_REQUEST_BYTES,
            256,
            std::sync::Arc::new(GlobalQueueBudget::new(usize::MAX, usize::MAX)),
        )
    }

    pub fn with_limits(
        session_id: impl Into<String>,
        next_sequence: u64,
        capacity: usize,
        max_queue_bytes: usize,
        max_request_bytes: usize,
        recent_ack_limit: usize,
    ) -> Self {
        Self::with_limits_and_global(
            session_id,
            next_sequence,
            capacity,
            max_queue_bytes,
            max_request_bytes,
            recent_ack_limit,
            std::sync::Arc::new(GlobalQueueBudget::new(usize::MAX, usize::MAX)),
        )
    }

    pub fn with_limits_and_global(
        session_id: impl Into<String>,
        next_sequence: u64,
        capacity: usize,
        max_queue_bytes: usize,
        max_request_bytes: usize,
        recent_ack_limit: usize,
        global_budget: std::sync::Arc<GlobalQueueBudget>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            capacity,
            max_queue_bytes,
            max_request_bytes,
            global_budget,
            recent_ack_limit,
            stale_after: QUEUED_RUN_STALE_AFTER,
            state: Mutex::new(QueueState {
                next_sequence: next_sequence.max(1),
                active: None,
                queued: VecDeque::new(),
                held: Vec::new(),
                queued_bytes: 0,
                requests: HashMap::new(),
                run_ids: HashSet::new(),
                terminal_acks: VecDeque::new(),
            }),
        }
    }

    /// Shorten the staleness window for a test.
    #[cfg(test)]
    pub fn set_stale_after(&mut self, stale_after: std::time::Duration) {
        self.stale_after = stale_after;
    }

    /// Age one queued prompt, so a test can reach the staleness line without
    /// waiting for it.
    #[cfg(test)]
    pub fn test_backdate(&self, run_id: &str, age: std::time::Duration) {
        let stamped =
            (chrono::Utc::now() - chrono::Duration::from_std(age).expect("sane age")).to_rfc3339();
        let mut state = self.state.lock();
        if let Some(run) = state.queued.iter_mut().find(|run| run.run_id == run_id) {
            run.accepted_at = stamped;
        }
    }

    /// Stamp one queued prompt with whatever a test needs — including a value
    /// that cannot be parsed at all.
    #[cfg(test)]
    pub fn test_stamp_queued_at(&self, run_id: &str, stamped: &str) {
        let mut state = self.state.lock();
        if let Some(run) = state.queued.iter_mut().find(|run| run.run_id == run_id) {
            run.accepted_at = stamped.to_string();
        }
    }

    /// Accept a request into the process-local FIFO. The payload freezes run
    /// configuration and attachment metadata; path-backed attachment contents
    /// remain live and are resolved only when the run consumes them.
    pub fn accept(
        &self,
        client_request_id: &str,
        requested_run_id: Option<&str>,
        busy_policy: BusyPolicy,
        payload: Value,
    ) -> Result<RunAck, RunQueueError> {
        if client_request_id.trim().is_empty() {
            return Err(RunQueueError::MissingClientRequestId);
        }
        let digest = request_digest(requested_run_id, busy_policy, &payload);
        let payload_bytes = serde_json::to_vec(&payload)
            .expect("JSON value serialization cannot fail")
            .len();
        let mut state = self.state.lock();

        if let Some(identity) = state.requests.get(client_request_id) {
            if identity.digest != digest {
                return Err(RunQueueError::DuplicateRequestConflict(
                    client_request_id.to_string(),
                ));
            }
            return Ok(existing_ack(&state, identity));
        }

        // reject_if_busy is gone: a busy session simply enqueues (the default
        // follow-up policy). Supersede is never honored through plain accept;
        // it must go through the atomic `supersede` operation.
        if busy_policy == BusyPolicy::SupersedeSession {
            return Err(RunQueueError::SupersedeRequiresSessionOperation);
        }
        if payload_bytes > self.max_request_bytes {
            return Err(RunQueueError::RequestTooLarge {
                actual: payload_bytes,
                limit: self.max_request_bytes,
            });
        }
        if state.queued.len() >= self.capacity {
            return Err(RunQueueError::QueueFull {
                limit: self.capacity,
            });
        }
        let new_bytes = state.queued_bytes.saturating_add(payload_bytes);
        if new_bytes > self.max_queue_bytes {
            return Err(RunQueueError::QueueBytesExceeded {
                actual: new_bytes,
                limit: self.max_queue_bytes,
            });
        }
        let run_id = requested_run_id
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("run_{}", Uuid::new_v4().simple()));
        if run_id.len() > 128
            || run_id.is_empty()
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(RunQueueError::InvalidRunId(run_id));
        }
        if state.run_ids.contains(&run_id) {
            return Err(RunQueueError::DuplicateRunId(run_id));
        }
        if state.next_sequence.checked_add(1).is_none() {
            return Err(RunQueueError::SequenceExhausted);
        }
        self.global_budget.reserve(payload_bytes)?;
        let run_sequence = next_sequence(&mut state).expect("sequence capacity preflighted");
        let request = ScheduledRunRequest {
            session_id: self.session_id.clone(),
            run_id: run_id.clone(),
            run_sequence,
            client_request_id: client_request_id.to_string(),
            request_digest: digest.clone(),
            busy_policy,
            payload,
            accepted_at: chrono::Utc::now().to_rfc3339(),
            payload_bytes,
        };
        state.requests.insert(
            client_request_id.to_string(),
            RequestIdentity {
                digest,
                run_id: run_id.clone(),
                run_sequence,
            },
        );
        state.run_ids.insert(run_id.clone());
        state.queued_bytes = new_bytes;
        state.queued.push_back(request);

        Ok(RunAck::queued(
            run_id,
            run_sequence,
            state.queued.len() as u64,
        ))
    }

    pub fn start_next(&self, epoch: u64) -> Result<(ScheduledRunRequest, RunAck), RunQueueError> {
        let mut state = self.state.lock();
        if let Some((active, _)) = &state.active {
            return Err(RunQueueError::ActiveRunExists(active.run_id.clone()));
        }
        let request = state.queued.pop_front().ok_or(RunQueueError::QueueEmpty)?;
        state.queued_bytes = state.queued_bytes.saturating_sub(request.payload_bytes);
        self.global_budget.release(request.payload_bytes);
        let ack = RunAck {
            run_id: request.run_id.clone(),
            run_epoch: epoch,
            accepted_state: super::RunAcceptedState::Running,
            run_sequence: Some(request.run_sequence),
            queue_position: None,
        };
        state.active = Some((request.clone(), epoch));
        Ok((request, ack))
    }

    /// Take the maximal prefix of coalescing requests queued behind the front
    /// one out of the queue, so the caller can fold their content into the
    /// front run's payload before it starts.
    ///
    /// The following boundaries preserve order:
    ///
    /// - the front request must itself have opted in ([`BusyPolicy::
    ///   coalesces`]); a plain `enqueue_if_busy` request absorbs nothing;
    /// - a goal supervisor batch and an ordinary prompt never fold together;
    /// - folding stops at the first request that did not opt in, and at the
    ///   first request that would push the *merged* payload past
    ///   `max_request_bytes` (the front was validated on its own, and folding
    ///   happens after admission, so this is the only place that bounds the
    ///   combined size). Whatever is left stays queued, in order, and runs on
    ///   its own.
    ///
    /// Folded requests never run: they leave the queue, release their quota,
    /// and are recorded terminal with reason `merged`, which is how their
    /// clients learn the submission was answered as part of another run.
    pub fn drain_coalescing_after_first(&self) -> Vec<ScheduledRunRequest> {
        let mut state = self.state.lock();
        let Some(front) = state.queued.front() else {
            return Vec::new();
        };
        if !front.busy_policy.coalesces() {
            return Vec::new();
        }
        // Goal supervision namespaces its delivery IDs. This client-supplied
        // marker groups requests only; it grants no authority over a turn.
        let is_batch = |r: &ScheduledRunRequest| r.client_request_id.starts_with("goal-batch:");
        let front_is_batch = is_batch(front);
        let mut remaining = self.max_request_bytes.saturating_sub(front.payload_bytes);
        let mut count = 0usize;
        for request in state.queued.iter().skip(1) {
            if !request.busy_policy.coalesces()
                || is_batch(request) != front_is_batch
                || request.payload_bytes > remaining
            {
                break;
            }
            remaining -= request.payload_bytes;
            count += 1;
        }
        if count == 0 {
            return Vec::new();
        }
        let folded: Vec<_> = state.queued.drain(1..=count).collect();
        for request in &folded {
            state.queued_bytes = state.queued_bytes.saturating_sub(request.payload_bytes);
            self.global_budget.release(request.payload_bytes);
        }
        for request in &folded {
            remember_terminal(
                &mut state,
                request,
                "terminal",
                "merged",
                self.recent_ack_limit,
            );
        }
        folded
    }

    /// Atomically replace every queued request with one successor while
    /// leaving the current active request owned until cooperative abort
    /// completes. Validation and quota projection happen before mutation.
    ///
    /// `replace_queued` exists for the one situation where a supersede cannot
    /// do its own job. A manual compaction owns the transcript, so the messages
    /// waiting in front are not stale leftovers to cancel — they are peers that
    /// have waited exactly as long — and there is no active run to interrupt.
    /// Passing `false` appends instead: same admission checks as `accept`, the
    /// real queue position in the acknowledgement, and nothing cancelled. The
    /// request is still *recorded* under the superseding policy, so its
    /// idempotency digest is identical either way and a retried submission
    /// resolves to the acceptance it already has rather than a duplicate
    /// request conflict.
    pub fn supersede(
        &self,
        client_request_id: &str,
        requested_run_id: Option<&str>,
        payload: Value,
        replace_queued: bool,
    ) -> Result<(RunAck, Vec<ScheduledRunRequest>, Option<String>), RunQueueError> {
        if client_request_id.trim().is_empty() {
            return Err(RunQueueError::MissingClientRequestId);
        }
        let policy = BusyPolicy::SupersedeSession;
        let digest = request_digest(requested_run_id, policy, &payload);
        let payload_bytes = serde_json::to_vec(&payload)
            .expect("JSON value serialization cannot fail")
            .len();
        let mut state = self.state.lock();
        if let Some(identity) = state.requests.get(client_request_id) {
            if identity.digest != digest {
                return Err(RunQueueError::DuplicateRequestConflict(
                    client_request_id.to_string(),
                ));
            }
            return Ok((existing_ack(&state, identity), Vec::new(), None));
        }
        if payload_bytes > self.max_request_bytes || payload_bytes > self.max_queue_bytes {
            return Err(RunQueueError::RequestTooLarge {
                actual: payload_bytes,
                limit: self.max_request_bytes.min(self.max_queue_bytes),
            });
        }
        let run_id = requested_run_id
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("run_{}", Uuid::new_v4().simple()));
        if run_id.len() > 128
            || run_id.is_empty()
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(RunQueueError::InvalidRunId(run_id));
        }
        if state.run_ids.contains(&run_id) {
            return Err(RunQueueError::DuplicateRunId(run_id));
        }
        if state.next_sequence.checked_add(1).is_none() {
            return Err(RunQueueError::SequenceExhausted);
        }

        let cancelled = if replace_queued {
            let released_count = state.queued.len();
            let released_bytes = state.queued_bytes;
            self.global_budget
                .replace_queued(released_count, released_bytes, payload_bytes)?;

            let cancelled: Vec<_> = state.queued.drain(..).collect();
            state.queued_bytes = 0;
            for request in &cancelled {
                remember_terminal(
                    &mut state,
                    request,
                    "cancelled",
                    "superseded",
                    self.recent_ack_limit,
                );
            }
            cancelled
        } else {
            if state.queued.len() >= self.capacity {
                return Err(RunQueueError::QueueFull {
                    limit: self.capacity,
                });
            }
            let new_bytes = state.queued_bytes.saturating_add(payload_bytes);
            if new_bytes > self.max_queue_bytes {
                return Err(RunQueueError::QueueBytesExceeded {
                    actual: new_bytes,
                    limit: self.max_queue_bytes,
                });
            }
            self.global_budget.replace_queued(0, 0, payload_bytes)?;
            Vec::new()
        };
        let run_sequence = next_sequence(&mut state).expect("sequence capacity preflighted");
        let request = ScheduledRunRequest {
            session_id: self.session_id.clone(),
            run_id: run_id.clone(),
            run_sequence,
            client_request_id: client_request_id.to_string(),
            request_digest: digest.clone(),
            busy_policy: policy,
            payload,
            accepted_at: chrono::Utc::now().to_rfc3339(),
            payload_bytes,
        };
        state.requests.insert(
            client_request_id.to_string(),
            RequestIdentity {
                digest,
                run_id: run_id.clone(),
                run_sequence,
            },
        );
        state.run_ids.insert(run_id.clone());
        let queue_position = if replace_queued {
            1
        } else {
            state.queued.len() as u64 + 1
        };
        state.queued_bytes = state.queued_bytes.saturating_add(payload_bytes);
        state.queued.push_back(request);
        // Nothing was replaced, so nothing was interrupted either: the caller
        // must not abort a run on this request's behalf.
        let active_run_id = if replace_queued {
            state.active.as_ref().map(|(run, _)| run.run_id.clone())
        } else {
            None
        };
        Ok((
            RunAck::queued(run_id, run_sequence, queue_position),
            cancelled,
            active_run_id,
        ))
    }

    pub fn finish_active(&self, run_id: &str) -> Result<(), RunQueueError> {
        let mut state = self.state.lock();
        let active_id = state.active.as_ref().map(|(run, _)| run.run_id.clone());
        if active_id.as_deref() != Some(run_id) {
            return Err(RunQueueError::RunNotActive {
                expected: active_id,
                actual: run_id.to_string(),
            });
        }
        let (finished, _) = state.active.take().expect("active run checked");
        remember_terminal(
            &mut state,
            &finished,
            "terminal",
            "settled",
            self.recent_ack_limit,
        );
        Ok(())
    }

    pub fn cancel_queued(
        &self,
        run_id: &str,
        reason: QueuedCancellationReason,
    ) -> Result<ScheduledRunRequest, RunQueueError> {
        let mut state = self.state.lock();
        // A parked prompt is still the reader's to take back, so deleting from
        // the panel has to reach it too.
        let held = state
            .held
            .iter()
            .position(|held| held.request.run_id == run_id);
        let cancelled = if let Some(index) = held {
            state.held.remove(index).request
        } else {
            let Some(index) = state.queued.iter().position(|run| run.run_id == run_id) else {
                return Err(RunQueueError::RunNotQueued(run_id.to_string()));
            };
            state
                .queued
                .remove(index)
                .expect("queued run index checked")
        };
        state.queued_bytes = state.queued_bytes.saturating_sub(cancelled.payload_bytes);
        self.global_budget.release(cancelled.payload_bytes);
        remember_terminal(
            &mut state,
            &cancelled,
            "cancelled",
            reason.as_str(),
            self.recent_ack_limit,
        );
        Ok(cancelled)
    }

    /// Replace the words of one waiting prompt, leaving its place in the queue
    /// and everything else about it exactly as accepted.
    ///
    /// Editing is not a removal followed by a re-send. A re-send enters at the
    /// back of the queue, so a reader who fixes a typo in the second of four
    /// waiting messages would send it *after* the fourth — the queue they built
    /// would arrive in an order they never chose (reported 2026-11-14). Swapping
    /// the payload's `message` keeps the row where it is: same run id, same
    /// sequence, same position, and the same frozen settings, images, model
    /// context and attachments the prompt was accepted with. A correction can
    /// therefore change the words and nothing else.
    ///
    /// A parked row is editable too — the reader is looking right at it — and
    /// stays parked: editing is not the press that starts it, and refreshing its
    /// acceptance time would silently extend the window the parking rule
    /// applied.
    pub fn edit_queued(
        &self,
        run_id: &str,
        message: &str,
    ) -> Result<ScheduledRunRequest, RunQueueError> {
        self.edit_queued_with_choice(run_id, message, None, Vec::new())
    }

    /// The same in-place edit, restating the answer the corrected words send and
    /// appending the files the reader just added.
    ///
    /// `None` leaves the payload's answer untouched — a words-only correction
    /// keeps the pick — and `Some` replaces it, which is what changing the answer
    /// on a waiting row does. The two cases travel through one function because
    /// they are one write: the queue must never hold a text and an answer that
    /// disagree about what will be sent.
    ///
    /// `append_attachments` is what makes adding a file to a waiting message the
    /// same kind of write. The caller uploads the new files and names them as the
    /// payload's own attachment records; they are appended to the list the prompt
    /// was accepted with, which is why a client that never saw those earlier paths
    /// can still add to a row without restating them. Appending — never replacing —
    /// is also what keeps the two `+` cases apart: a phone that removes a file is
    /// cancelling and sending again (see `cancel_queued`), because only a caller
    /// holding the whole list may state it.
    pub fn edit_queued_with_choice(
        &self,
        run_id: &str,
        message: &str,
        choice: Option<future_rpc::payloads::QueuedRunChoice>,
        append_attachments: Vec<Value>,
    ) -> Result<ScheduledRunRequest, RunQueueError> {
        let mut state = self.state.lock();
        let at = if let Some(index) = state.queued.iter().position(|run| run.run_id == run_id) {
            At::Queued(index)
        } else if let Some(index) = state
            .held
            .iter()
            .position(|held| held.request.run_id == run_id)
        {
            At::Held(index)
        } else {
            return Err(RunQueueError::RunNotQueued(run_id.to_string()));
        };
        let (old_bytes, mut fields) = {
            let request = match at {
                At::Queued(index) => &state.queued[index],
                At::Held(index) => &state.held[index].request,
            };
            let Value::Object(fields) = request.payload.clone() else {
                return Err(RunQueueError::PayloadNotEditable(run_id.to_string()));
            };
            (request.payload_bytes, fields)
        };
        // Words are only written when there are words: a row that carries files
        // and no text is a legitimate row, and an edit that adds a file to it must
        // not blank the message it was accepted with.
        if !message.trim().is_empty() {
            fields.insert("message".to_string(), Value::String(message.to_string()));
        }
        if !append_attachments.is_empty() {
            let entry = fields
                .entry("attachments".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            match entry {
                Value::Array(items) => items.extend(append_attachments),
                // A payload written by a build that stored no list at all: the new
                // files are the list.
                _ => *entry = Value::Array(append_attachments),
            }
        }
        // Restate the answer only when the caller sent one: a words-only edit
        // must not clear the pick, and an answer-only edit must not leave the
        // old sentence in the text (the caller derives both from one state).
        if let Some(choice) = choice.as_ref() {
            // Restated as sent, including an answer with nothing selected: that
            // is "this message still comes from the card, with no option picked",
            // which is different from "its answer did not change" (`None`).
            fields.insert(
                "choice".to_string(),
                serde_json::to_value(choice).unwrap_or(Value::Null),
            );
        }
        let payload = Value::Object(fields);
        let new_bytes = serde_json::to_vec(&payload)
            .expect("JSON value serialization cannot fail")
            .len();
        if new_bytes > self.max_request_bytes {
            return Err(RunQueueError::RequestTooLarge {
                actual: new_bytes,
                limit: self.max_request_bytes,
            });
        }
        let projected_bytes = state
            .queued_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        if projected_bytes > self.max_queue_bytes {
            return Err(RunQueueError::QueueBytesExceeded {
                actual: projected_bytes,
                limit: self.max_queue_bytes,
            });
        }
        // One row, still one row: only its weight changes.
        self.global_budget.resize(old_bytes, new_bytes)?;
        state.queued_bytes = projected_bytes;
        let request = match at {
            At::Queued(index) => {
                let row = &mut state.queued[index];
                row.payload = payload;
                row.payload_bytes = new_bytes;
                row
            }
            At::Held(index) => {
                let row = &mut state.held[index].request;
                row.payload = payload;
                row.payload_bytes = new_bytes;
                row
            }
        };
        Ok(request.clone())
    }

    pub fn cancel_all_queued(&self, reason: QueuedCancellationReason) -> Vec<ScheduledRunRequest> {
        let mut state = self.state.lock();
        let mut cancelled: Vec<_> = state.queued.drain(..).collect();
        cancelled.extend(state.held.drain(..).map(|held| held.request));
        cancelled.sort_by_key(|request| request.run_sequence);
        state.queued_bytes = 0;
        for request in &cancelled {
            self.global_budget.release(request.payload_bytes);
        }
        for request in &cancelled {
            remember_terminal(
                &mut state,
                request,
                "cancelled",
                reason.as_str(),
                self.recent_ack_limit,
            );
        }
        cancelled
    }

    /// Park every queued prompt that has waited longer than `stale_after` while
    /// nothing ran in front of it.
    ///
    /// Called at the boundary, right before something is picked to run: that is
    /// the only moment a queued prompt would start by itself, so it is the only
    /// moment the rule has to be applied. Parked prompts keep their place in the
    /// order the reader sees and their quota, but the dequeue path no longer
    /// sees them — they move back only through [`Self::release_held`].
    ///
    /// `boundary` decides whether the queue has been waiting or working (see
    /// [`QueueBoundary`]): at a boundary that follows a run, every row's wait
    /// was served by that run and no age is charged — the length of a turn is
    /// not evidence that its queue was abandoned. Only a boundary with nothing
    /// in front of it charges time, which is the silence the rule is about.
    ///
    /// A prompt whose timestamp cannot be read is parked either way, as
    /// `UnknownAge`. The two mistakes do not cost the same: parking wrongly
    /// costs the reader one press, while letting an unknown-age prompt through
    /// spends their money on a run written days ago. "I cannot tell how old this
    /// is" is therefore a reason to ask, not a reason to proceed — and it is
    /// loud, because an unreadable timestamp is a data problem somebody has to
    /// look at.
    ///
    /// Returns what was parked now, so the caller can tell clients the queue
    /// changed shape.
    pub fn park_stale(&self, boundary: QueueBoundary) -> Vec<ParkedRun> {
        let now = chrono::Utc::now();
        let mut state = self.state.lock();
        let mut parked = Vec::new();
        let mut kept = VecDeque::with_capacity(state.queued.len());
        let mut held = Vec::new();
        for request in state.queued.drain(..) {
            let reason = match chrono::DateTime::parse_from_rfc3339(&request.accepted_at) {
                // A row that waited behind live work is not stale, however long
                // that work took; only an idle boundary charges the wait.
                Ok(_) if boundary == QueueBoundary::AfterRun => None,
                Ok(at) => {
                    let age = now.signed_duration_since(at.with_timezone(&chrono::Utc));
                    (age.num_seconds() >= self.stale_after.as_secs() as i64)
                        .then_some(ParkReason::TooOld)
                }
                Err(error) => {
                    tracing::warn!(
                        event = "queue_unparsable_queued_at",
                        session_id = %self.session_id,
                        run_id = %request.run_id,
                        accepted_at = %request.accepted_at,
                        %error,
                        "queued prompt parked: its queuedAt could not be read"
                    );
                    Some(ParkReason::UnknownAge)
                }
            };
            match reason {
                Some(reason) => {
                    parked.push(ParkedRun {
                        run_id: request.run_id.clone(),
                        reason,
                    });
                    held.push(HeldRun { request, reason });
                }
                None => kept.push_back(request),
            }
        }
        state.queued = kept;
        state.held.extend(held);
        state.held.sort_by_key(|held| held.request.run_sequence);
        parked
    }

    /// Whether this run is parked waiting for the reader's word.
    pub fn is_held(&self, run_id: &str) -> bool {
        self.state
            .lock()
            .held
            .iter()
            .any(|held| held.request.run_id == run_id)
    }

    /// Why this run is parked, if it is.
    pub fn held_reason(&self, run_id: &str) -> Option<ParkReason> {
        self.state
            .lock()
            .held
            .iter()
            .find(|held| held.request.run_id == run_id)
            .map(|held| held.reason)
    }

    /// Put a parked prompt back in line, in its original order, so the next
    /// boundary may start it.
    pub fn release_held(&self, run_id: &str) -> Result<ScheduledRunRequest, RunQueueError> {
        let mut state = self.state.lock();
        let index = state
            .held
            .iter()
            .position(|held| held.request.run_id == run_id)
            .ok_or_else(|| RunQueueError::RunNotQueued(run_id.to_string()))?;
        let mut request = state.held.remove(index).request;
        // The reader just answered the question the parking asked, so the clock
        // that asked it starts again: without this the boundary would park it
        // straight back, and "send it now" would be a button that does nothing.
        request.accepted_at = chrono::Utc::now().to_rfc3339();
        let at = state
            .queued
            .iter()
            .position(|queued| queued.run_sequence > request.run_sequence)
            .unwrap_or(state.queued.len());
        state.queued.insert(at, request.clone());
        Ok(request)
    }

    pub fn active(&self) -> Option<(ScheduledRunRequest, u64)> {
        self.state.lock().active.clone()
    }

    pub fn has_pending(&self) -> bool {
        let state = self.state.lock();
        // Parked prompts are not pending work: they wait for a person, so a
        // boundary that sees only parkable rows has nothing to start.
        state.active.is_some() || !state.queued.is_empty()
    }

    pub fn release_active_payload(&self, run_id: &str) {
        let mut state = self.state.lock();
        if let Some((active, _)) = state
            .active
            .as_mut()
            .filter(|(active, _)| active.run_id == run_id)
        {
            active.payload = Value::Null;
            active.payload_bytes = 0;
        }
    }

    /// The prompt that would start now, if any: the dequeue front, which is
    /// never a parked one.
    pub fn next_startable(&self) -> Option<ScheduledRunRequest> {
        self.state.lock().queued.front().cloned()
    }

    /// Everything waiting, in the order the reader queued it: parked prompts
    /// keep their slot rather than being pushed to the end, so the list a client
    /// shows does not reorder itself when one crosses the staleness line.
    pub fn queued(&self) -> Vec<ScheduledRunRequest> {
        let state = self.state.lock();
        let mut all: Vec<ScheduledRunRequest> =
            state.held.iter().map(|held| held.request.clone()).collect();
        all.extend(state.queued.iter().cloned());
        all.sort_by_key(|request| request.run_sequence);
        all
    }

    /// Test-only seam: push a copy of the ACTIVE request back onto the
    /// queue, forging the active+queued-same-run-id state that `accept`
    /// makes impossible through the public API (`DuplicateRunId`). The
    /// session's dequeue error handling defends against that inconsistency;
    /// this lets tests reach the arm.
    #[cfg(test)]
    pub fn test_requeue_active_duplicate(&self) {
        let mut state = self.state.lock();
        if let Some(active) = state.active.as_ref().map(|(active, _)| active.clone()) {
            state.queued.push_front(active);
        }
    }

    /// Test-only: move the front queued run to the back, so `start_next`
    /// pops a different run than the one `start_next_scheduled` just peeked
    /// — reaching the scheduler FIFO-mismatch defensive arm.
    #[cfg(test)]
    pub fn test_move_front_to_back(&self) {
        let mut state = self.state.lock();
        if let Some(front) = state.queued.pop_front() {
            state.queued.push_back(front);
        }
    }

    pub fn queued_bytes(&self) -> usize {
        self.state.lock().queued_bytes
    }

    pub fn knows_request(&self, client_request_id: &str) -> bool {
        self.state.lock().requests.contains_key(client_request_id)
    }

    pub fn recent_terminal_acks(&self) -> Vec<TerminalRunAck> {
        self.state.lock().terminal_acks.iter().cloned().collect()
    }
}

fn remember_terminal(
    state: &mut QueueState,
    request: &ScheduledRunRequest,
    terminal_state: &str,
    reason: &str,
    limit: usize,
) {
    state.terminal_acks.push_back(TerminalRunAck {
        run_id: request.run_id.clone(),
        run_sequence: request.run_sequence,
        client_request_id: request.client_request_id.clone(),
        state: terminal_state.to_string(),
        reason: reason.to_string(),
    });
    while state.terminal_acks.len() > limit {
        if let Some(evicted) = state.terminal_acks.pop_front() {
            state.requests.remove(&evicted.client_request_id);
            state.run_ids.remove(&evicted.run_id);
        }
    }
}

fn next_sequence(state: &mut QueueState) -> Result<u64, RunQueueError> {
    let sequence = state.next_sequence;
    state.next_sequence = sequence
        .checked_add(1)
        .ok_or(RunQueueError::SequenceExhausted)?;
    Ok(sequence)
}

fn existing_ack(state: &QueueState, identity: &RequestIdentity) -> RunAck {
    if let Some((run, epoch)) = &state.active {
        if run.run_id == identity.run_id {
            let mut ack = RunAck::existing(identity.run_id.clone(), *epoch);
            ack.run_sequence = Some(identity.run_sequence);
            return ack;
        }
    }
    if let Some((index, _)) = state
        .queued
        .iter()
        .enumerate()
        .find(|(_, run)| run.run_id == identity.run_id)
    {
        let mut ack = RunAck::existing(identity.run_id.clone(), 0);
        ack.run_sequence = Some(identity.run_sequence);
        ack.queue_position = Some(index as u64 + 1);
        return ack;
    }
    let mut ack = RunAck::existing(identity.run_id.clone(), 0);
    ack.run_sequence = Some(identity.run_sequence);
    ack
}

fn request_digest(
    requested_run_id: Option<&str>,
    busy_policy: BusyPolicy,
    payload: &Value,
) -> String {
    let envelope = serde_json::json!({
        "busy_policy": busy_policy.as_str(),
        "payload": canonicalize(payload),
        "requested_run_id": requested_run_id,
    });
    let bytes = serde_json::to_vec(&envelope).expect("JSON value serialization cannot fail");
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn canonicalize(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), canonicalize(value)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.iter().map(canonicalize).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::RunAcceptedState;

    fn queue() -> InMemoryRunQueue {
        InMemoryRunQueue::new("session-a", 1)
    }

    /// A prompt whose age cannot be read is parked, not let through: the two
    /// mistakes are not equally expensive, and "I cannot tell how old this is"
    /// is a reason to ask rather than a reason to proceed. That holds at either
    /// boundary — an unreadable timestamp is a data problem, not a wait.
    #[test]
    fn a_prompt_with_no_readable_age_is_parked_rather_than_let_through() {
        for boundary in [QueueBoundary::AfterRun, QueueBoundary::Idle] {
            let queue = queue();
            queue
                .accept(
                    "request-1",
                    Some("run-unknown"),
                    BusyPolicy::EnqueueCoalescing,
                    serde_json::json!({"message":"age unknown"}),
                )
                .unwrap();
            queue.test_stamp_queued_at("run-unknown", "not a timestamp");

            let parked = queue.park_stale(boundary);
            assert_eq!(
                parked,
                vec![ParkedRun {
                    run_id: "run-unknown".to_string(),
                    reason: ParkReason::UnknownAge,
                }],
                "{boundary:?} parks a row whose age nobody can read"
            );
            assert_eq!(
                queue.held_reason("run-unknown"),
                Some(ParkReason::UnknownAge),
                "the reason travels with the row, so the reader is not told 'long ago'"
            );
            // Not startable, still listed, still theirs.
            assert_eq!(queue.next_startable(), None);
            assert_eq!(queue.queued().len(), 1);
            // And releasing it makes it runnable again, with a timestamp now.
            queue.release_held("run-unknown").expect("release");
            assert!(!queue.is_held("run-unknown"));
            assert_eq!(
                queue.next_startable().map(|run| run.run_id),
                Some("run-unknown".to_string())
            );
        }
    }

    /// A prompt that waited past the window with nothing running in front of it
    /// stops being automatic: it keeps its place in the list the reader sees, and
    /// the dequeue path no longer reaches it until someone releases it.
    #[test]
    fn a_prompt_past_the_window_is_parked_but_keeps_its_place() {
        use std::time::Duration;

        let queue = queue();
        queue
            .accept(
                "request-old",
                Some("run-old"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"written an hour ago"}),
            )
            .unwrap();
        queue
            .accept(
                "request-new",
                Some("run-new"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"written now"}),
            )
            .unwrap();
        queue.test_backdate("run-old", Duration::from_secs(3_600));

        assert_eq!(
            queue.park_stale(QueueBoundary::Idle),
            vec![ParkedRun {
                run_id: "run-old".to_string(),
                reason: ParkReason::TooOld,
            }]
        );
        // Both are still listed, in the order they were written: a row that
        // crossed the line must not jump to the end of the panel.
        let listed: Vec<String> = queue.queued().into_iter().map(|run| run.run_id).collect();
        assert_eq!(listed, vec!["run-old", "run-new"]);
        assert!(queue.is_held("run-old"));
        assert!(!queue.is_held("run-new"));
        // The dequeue path only sees the startable one.
        assert_eq!(
            queue.next_startable().map(|run| run.run_id),
            Some("run-new".to_string())
        );
        // Parking is not a verdict: nothing was cancelled, and nothing was acked
        // as terminal.
        assert!(queue.recent_terminal_acks().is_empty());
        // Releasing puts it back where it was, ahead of the newer prompt.
        queue.release_held("run-old").expect("release");
        assert!(!queue.is_held("run-old"));
        assert_eq!(
            queue.next_startable().map(|run| run.run_id),
            Some("run-old".to_string())
        );
        assert!(!queue.has_pending() || queue.next_startable().is_some());
    }

    /// The boundary that follows a run charges no age: a message written into a
    /// long turn was waiting for exactly that turn, and its length is not
    /// evidence that the reader walked away. Measured on this machine
    /// (2026-11-05): four child-session reports queued into a 57-minute run were
    /// parked by that run's own boundary, and nothing ran at all.
    #[test]
    fn a_prompt_written_into_a_long_run_runs_when_that_run_ends() {
        use std::time::Duration;

        let queue = queue();
        queue
            .accept(
                "req-first",
                Some("run-first"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"message":"first"}),
            )
            .unwrap();
        queue.start_next(1).unwrap();
        queue
            .accept(
                "req-report",
                Some("run-report"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"a child session reporting back"}),
            )
            .unwrap();
        // It grew old while the turn it was waiting for kept working.
        queue.test_backdate("run-report", Duration::from_secs(3_600));

        queue.finish_active("run-first").unwrap();
        assert!(
            queue.park_stale(QueueBoundary::AfterRun).is_empty(),
            "a long turn is not the reader walking away"
        );
        assert!(!queue.is_held("run-report"));
        assert_eq!(
            queue.next_startable().map(|run| run.run_id),
            Some("run-report".to_string()),
            "it is what runs next"
        );
    }

    /// Two devices queueing inside the same turn: the boundary must run the
    /// folded result ONCE, with both texts — not two runs, and not one of them
    /// twice. A client-side queue could not get this wrong (each device had its
    /// own) ; a shared one can, so it is asserted here.
    #[test]
    fn two_clients_queueing_in_one_turn_start_once_with_both_texts() {
        let queue = queue();
        // A run is already going, so both submissions are held.
        queue
            .accept(
                "device-a",
                Some("run-a"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"message":"first"}),
            )
            .unwrap();
        let (_, _) = queue.start_next(1).unwrap();
        queue
            .accept(
                "device-b:first",
                Some("run-b1"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"from the phone"}),
            )
            .unwrap();
        queue
            .accept(
                "device-c:first",
                Some("run-c1"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"from the laptop"}),
            )
            .unwrap();

        // Exactly one fold, taken from the front, leaving nothing behind it.
        let folded = queue.drain_coalescing_after_first();
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].run_id, "run-c1");
        // The run ahead ends, and the boundary picks up what is queued.
        queue.finish_active("run-a").expect("finish");
        let (started, ack) = queue.start_next(1).unwrap();
        assert_eq!(started.run_id, "run-b1", "the front one carries the turn");
        assert_eq!(ack.run_epoch, 1);
        assert!(
            queue.queued().is_empty(),
            "nothing left to run a second time"
        );
        let merged: Vec<String> = queue
            .recent_terminal_acks()
            .into_iter()
            .filter(|ack| ack.reason == "merged")
            .map(|ack| ack.run_id)
            .collect();
        assert_eq!(
            merged,
            vec!["run-c1".to_string()],
            "the second device is told its words went with the first"
        );
    }

    /// pays one cheap scan and changes nothing.
    #[test]
    fn a_fresh_queue_is_left_alone() {
        let queue = queue();
        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"hi"}),
            )
            .unwrap();
        assert!(queue.park_stale(QueueBoundary::Idle).is_empty());
        assert!(!queue.is_held("run-1"));
        assert_eq!(
            queue.next_startable().map(|run| run.run_id),
            Some("run-1".to_string())
        );
    }

    /// A parked prompt can still be taken back, and cancelling everything takes
    /// the parked ones too — otherwise a stale row would outlive the purge.
    #[test]
    fn a_parked_prompt_can_still_be_deleted() {
        use std::time::Duration;

        let queue = queue();
        queue
            .accept(
                "request-old",
                Some("run-old"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message":"old"}),
            )
            .unwrap();
        queue.test_backdate("run-old", Duration::from_secs(3_600));
        queue.park_stale(QueueBoundary::Idle);

        let cancelled = queue
            .cancel_queued("run-old", QueuedCancellationReason::Cancelled)
            .expect("a parked prompt is still the reader's");
        assert_eq!(cancelled.run_id, "run-old");
        assert!(!queue.is_held("run-old"));
        assert!(queue.queued().is_empty());
        assert_eq!(
            queue
                .recent_terminal_acks()
                .into_iter()
                .map(|ack| ack.state)
                .collect::<Vec<_>>(),
            vec!["cancelled"]
        );
    }

    /// Payload size as the queue measures and budgets it.
    fn bytes(value: &Value) -> usize {
        serde_json::to_vec(value).unwrap().len()
    }

    #[test]
    fn assigns_monotonic_sequence_and_starts_fifo() {
        let queue = queue();
        let first = queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"text":"a"}),
            )
            .unwrap();
        let second = queue
            .accept(
                "request-2",
                Some("run-2"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"text":"b"}),
            )
            .unwrap();
        assert_eq!(first.run_sequence, Some(1));
        assert_eq!(second.run_sequence, Some(2));
        let (started, ack) = queue.start_next(7).unwrap();
        assert_eq!(started.run_id, "run-1");
        assert_eq!(ack.accepted_state, RunAcceptedState::Running);
        queue.finish_active("run-1").unwrap();
        assert_eq!(queue.start_next(8).unwrap().0.run_id, "run-2");
    }

    #[test]
    fn busy_accept_enqueues_when_a_run_is_pending() {
        // With reject_if_busy removed, the default (enqueue) policy appends a
        // new request behind the already-accepted one instead of rejecting it.
        let queue = queue();
        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap();
        let second = queue
            .accept(
                "request-2",
                Some("run-2"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap();
        assert_eq!(second.accepted_state, RunAcceptedState::Queued);
        assert_eq!(queue.queued().len(), 2);
    }

    #[test]
    fn coalescing_folds_the_coalescing_prefix_and_marks_it_merged() {
        let queue = queue();
        for (request, run) in [
            ("request-1", "run-1"),
            ("request-2", "run-2"),
            ("request-3", "run-3"),
        ] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueCoalescing,
                    Value::Null,
                )
                .unwrap();
        }
        let folded = queue.drain_coalescing_after_first();
        assert_eq!(
            folded
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-2", "run-3"]
        );
        // The front stays queued: the caller folds, then starts it.
        assert_eq!(queue.queued().len(), 1);
        assert_eq!(queue.queued()[0].run_id, "run-1");
        // Folded requests never run, so each is terminal with reason `merged`.
        let acks = queue.recent_terminal_acks();
        assert_eq!(acks.len(), 2);
        assert!(acks
            .iter()
            .all(|ack| ack.state == "terminal" && ack.reason == "merged"));
        assert_eq!(acks[0].run_id, "run-2");
        assert_eq!(acks[0].run_sequence, 2);
        assert_eq!(acks[0].client_request_id, "request-2");
        // Nothing left to fold once the prefix is gone, and an empty queue is a
        // no-op rather than a panic.
        assert!(queue.drain_coalescing_after_first().is_empty());
        assert!(InMemoryRunQueue::new("session-empty", 1)
            .drain_coalescing_after_first()
            .is_empty());
    }

    #[test]
    fn coalescing_never_skips_an_intervening_source() {
        for ids in [
            ["user-a", "goal-batch:b", "user-c"],
            ["goal-batch:a", "user-b", "goal-batch:c"],
        ] {
            let queue = queue();
            for id in ids {
                queue
                    .accept(id, None, BusyPolicy::EnqueueCoalescing, Value::Null)
                    .unwrap();
            }
            for id in ids {
                assert!(queue.drain_coalescing_after_first().is_empty());
                let (request, _) = queue.start_next(1).unwrap();
                assert_eq!(request.client_request_id, id);
                queue.finish_active(&request.run_id).unwrap();
            }
            assert!(queue.queued().is_empty());
        }
    }

    #[test]
    fn coalescing_stops_at_the_first_request_that_did_not_opt_in() {
        let queue = queue();
        queue
            .accept(
                "r1",
                Some("run-1"),
                BusyPolicy::EnqueueCoalescing,
                Value::Null,
            )
            .unwrap();
        queue
            .accept(
                "r2",
                Some("run-2"),
                BusyPolicy::EnqueueCoalescing,
                Value::Null,
            )
            .unwrap();
        // A caller that streams its own run keeps its own identity...
        queue
            .accept("r3", Some("run-3"), BusyPolicy::EnqueueIfBusy, Value::Null)
            .unwrap();
        // ...and its content is never folded away from it.
        queue
            .accept(
                "r4",
                Some("run-4"),
                BusyPolicy::EnqueueCoalescing,
                Value::Null,
            )
            .unwrap();

        let folded = queue.drain_coalescing_after_first();
        assert_eq!(
            folded
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-2"]
        );
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-3", "run-4"]
        );
    }

    #[test]
    fn a_plain_enqueue_front_absorbs_nothing() {
        let queue = queue();
        queue
            .accept("r1", Some("run-1"), BusyPolicy::EnqueueIfBusy, Value::Null)
            .unwrap();
        queue
            .accept(
                "r2",
                Some("run-2"),
                BusyPolicy::EnqueueCoalescing,
                Value::Null,
            )
            .unwrap();
        assert!(queue.drain_coalescing_after_first().is_empty());
        assert_eq!(queue.queued().len(), 2);
        assert!(queue.recent_terminal_acks().is_empty());
    }

    #[test]
    fn coalescing_stops_before_the_merged_payload_exceeds_the_request_cap() {
        let front = serde_json::json!({"message": "x".repeat(32)});
        let second = serde_json::json!({"message": "y".repeat(8)});
        let third = serde_json::json!({"message": "z".repeat(64)});
        // Every payload was admitted on its own (each is under the cap), but the
        // merged payload only fits the front and the second: the third would
        // push it over, so the fold has to stop before it.
        let cap = bytes(&third) + 1;
        assert!(bytes(&front) + bytes(&second) < cap);
        assert!(bytes(&front) + bytes(&second) + bytes(&third) > cap);
        let queue = InMemoryRunQueue::with_limits(
            "session-a",
            1,
            DEFAULT_SESSION_QUEUE_CAPACITY,
            DEFAULT_SESSION_QUEUE_BYTES,
            cap,
            256,
        );
        for (request, run, payload) in [
            ("r1", "run-1", &front),
            ("r2", "run-2", &second),
            ("r3", "run-3", &third),
        ] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueCoalescing,
                    payload.clone(),
                )
                .unwrap();
        }
        let folded = queue.drain_coalescing_after_first();
        assert_eq!(
            folded
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-2"]
        );
        // The oversized candidate keeps its own run instead of being dropped.
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-3"]
        );
        assert!(queue
            .recent_terminal_acks()
            .iter()
            .all(|ack| ack.run_id != "run-3"));
    }

    #[test]
    fn folding_releases_the_folded_requests_quota() {
        let global = std::sync::Arc::new(GlobalQueueBudget::new(8, 4_096));
        let queue = InMemoryRunQueue::with_limits_and_global(
            "session-a",
            1,
            8,
            4_096,
            4_096,
            256,
            global.clone(),
        );
        let payload = serde_json::json!({"m": "x".repeat(32)});
        for (request, run) in [("r1", "run-1"), ("r2", "run-2"), ("r3", "run-3")] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueCoalescing,
                    payload.clone(),
                )
                .unwrap();
        }
        assert_eq!(global.usage(), (3, bytes(&payload) * 3));
        assert_eq!(queue.drain_coalescing_after_first().len(), 2);
        // Only the front run still holds a reservation.
        assert_eq!(global.usage(), (1, bytes(&payload)));
        assert_eq!(queue.queued_bytes(), bytes(&payload));
    }

    #[test]
    fn retry_returns_existing_and_changed_payload_conflicts() {
        let queue = queue();
        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"a":1,"b":2}),
            )
            .unwrap();
        let retry = queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"b":2,"a":1}),
            )
            .unwrap();
        assert_eq!(retry.accepted_state, RunAcceptedState::Existing);
        let error = queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"a":2,"b":2}),
            )
            .unwrap_err();
        assert!(matches!(error, RunQueueError::DuplicateRequestConflict(_)));
    }

    /// Editing a waiting message corrects its words and nothing else: the queue
    /// is an order the reader built, so a fix to the second of four messages must
    /// not send it after the fourth (reported 2026-11-14).
    #[test]
    fn an_edited_prompt_keeps_its_place_and_its_other_fields() {
        let queue = queue();
        for (request, run) in [("r1", "run-1"), ("r2", "run-2"), ("r3", "run-3")] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"message":run, "model_context":"sidecar"}),
                )
                .unwrap();
        }
        let edited = queue.edit_queued("run-2", "corrected").expect("edit");
        assert_eq!(edited.run_id, "run-2");
        assert_eq!(edited.run_sequence, 2, "the sequence is the row's identity");
        assert_eq!(edited.client_request_id, "r2");
        assert_eq!(edited.payload["message"], "corrected");
        assert_eq!(
            edited.payload["model_context"], "sidecar",
            "everything the prompt was accepted with stays"
        );
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-2", "run-3"],
            "the row did not move"
        );
        assert_eq!(queue.next_startable().unwrap().run_id, "run-1");
        // The queue's own visibility reads the same field, so the client sees the
        // corrected words without any other change.
        assert_eq!(queue.queued()[1].payload["message"], "corrected");
        // It still runs exactly once, second.
        queue.start_next(1).unwrap();
        queue.finish_active("run-1").unwrap();
        assert_eq!(queue.start_next(2).unwrap().0.run_id, "run-2");
    }

    /// A parked row is still the reader's to correct, and correcting it is not
    /// the press that starts it: it stays parked, keeping both its place and the
    /// wait that parked it.
    #[test]
    fn an_edited_parked_row_stays_parked_in_its_place() {
        use std::time::Duration;

        let queue = queue();
        for (request, run) in [("r1", "run-old"), ("r2", "run-new")] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueCoalescing,
                    serde_json::json!({"message":run}),
                )
                .unwrap();
        }
        queue.test_backdate("run-old", Duration::from_secs(3_600));
        assert_eq!(queue.park_stale(QueueBoundary::Idle).len(), 1);

        let edited = queue.edit_queued("run-old", "fixed typo").expect("edit");
        assert_eq!(edited.accepted_at, queue.queued()[0].accepted_at);
        assert!(queue.is_held("run-old"), "editing does not start it");
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-old", "run-new"],
            "a parked row keeps its slot"
        );
        assert_eq!(queue.queued()[0].payload["message"], "fixed typo");
        assert_eq!(
            queue.next_startable().unwrap().run_id,
            "run-new",
            "editing is not the release that makes it startable"
        );
    }

    /// A file added to a waiting message lands in the row that already waits.
    ///
    /// Adding is not a re-send: the amended message used to be cancelled and
    /// sent again, which put it at the back of a queue the reader ordered by hand
    /// (reported 2026-12-09: two waiting messages swapped places after a photo was
    /// added to the first). The files the prompt was accepted with are still
    /// there, and the new one is appended behind them.
    #[test]
    fn a_file_added_to_a_waiting_prompt_appends_in_its_place() {
        let queue = queue();
        for (request, run) in [("r1", "run-1"), ("r2", "run-2")] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueCoalescing,
                    serde_json::json!({
                        "message": run,
                        "attachments": [{"path": "/tmp/kept.png", "kind": "image", "name": "kept.png"}]
                    }),
                )
                .unwrap();
        }
        let edited = queue
            .edit_queued_with_choice(
                "run-1",
                "run-1",
                None,
                vec![serde_json::json!({"path": "/tmp/added.png", "kind": "image", "name": "added.png"})],
            )
            .expect("add the file in place");
        assert_eq!(
            edited.payload["attachments"]
                .as_array()
                .expect("a list")
                .iter()
                .map(|item| item["name"].as_str().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["kept.png", "added.png"],
            "the file it carried stays; the new one is appended behind it"
        );
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-2"],
            "the row kept the place it was given"
        );
    }

    /// An edit that names only files must not blank the words already there: a
    /// caller adding a photo to a row has nothing new to say about its text.
    #[test]
    fn adding_a_file_without_restating_the_words_keeps_them() {
        let queue = queue();
        queue
            .accept(
                "r1",
                Some("run-1"),
                BusyPolicy::EnqueueCoalescing,
                serde_json::json!({"message": "look at this"}),
            )
            .unwrap();
        let edited = queue
            .edit_queued_with_choice(
                "run-1",
                "",
                None,
                vec![serde_json::json!({"path": "/tmp/added.png", "kind": "image", "name": "added.png"})],
            )
            .expect("add the file in place");
        assert_eq!(edited.payload["message"], "look at this");
        assert_eq!(
            edited.payload["attachments"]
                .as_array()
                .expect("a list")
                .len(),
            1
        );
    }

    /// An edit the queue cannot hold is refused whole: no partial reservation, no
    /// changed row.
    #[test]
    fn an_edit_that_does_not_fit_changes_nothing() {
        let payload = serde_json::json!({"message":"x".repeat(8)});
        let cap = bytes(&payload) + 1;
        let global = std::sync::Arc::new(GlobalQueueBudget::new(8, cap));
        let queue = InMemoryRunQueue::with_limits_and_global(
            "session-a",
            1,
            8,
            cap,
            cap,
            256,
            global.clone(),
        );
        queue
            .accept(
                "r1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                payload.clone(),
            )
            .unwrap();
        let error = queue
            .edit_queued("run-1", &"y".repeat(cap))
            .expect_err("the corrected text does not fit");
        assert!(matches!(error, RunQueueError::RequestTooLarge { .. }));
        assert_eq!(queue.queued()[0].payload, payload);
        assert_eq!(queue.queued_bytes(), bytes(&payload));
        assert_eq!(global.usage(), (1, bytes(&payload)));
    }

    #[test]
    fn editing_a_prompt_that_is_not_queued_is_refused() {
        let queue = queue();
        assert!(matches!(
            queue.edit_queued("run-ghost", "words").unwrap_err(),
            RunQueueError::RunNotQueued(id) if id == "run-ghost"
        ));
        // A prompt that already started is not the queue's any more: the words the
        // model is reading are not something an edit can reach.
        queue
            .accept("r1", Some("run-1"), BusyPolicy::EnqueueIfBusy, Value::Null)
            .unwrap();
        queue.start_next(1).unwrap();
        assert!(matches!(
            queue.edit_queued("run-1", "words").unwrap_err(),
            RunQueueError::RunNotQueued(_)
        ));
        queue.finish_active("run-1").unwrap();
        assert!(matches!(
            queue.edit_queued("run-1", "words").unwrap_err(),
            RunQueueError::RunNotQueued(_)
        ));
    }

    #[test]
    fn queued_cancel_releases_memory_and_keeps_other_order() {
        let queue = queue();
        for number in 1..=3 {
            queue
                .accept(
                    &format!("request-{number}"),
                    Some(&format!("run-{number}")),
                    BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"text":"payload"}),
                )
                .unwrap();
        }
        let before = queue.queued_bytes();
        queue
            .cancel_queued("run-2", QueuedCancellationReason::Cancelled)
            .unwrap();
        assert!(queue.queued_bytes() < before);
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-3"]
        );
    }

    #[test]
    fn count_and_byte_limits_fail_without_partial_acceptance() {
        let queue = InMemoryRunQueue::with_limits("session-a", 1, 1, 20, 16, 2);
        let error = queue
            .accept(
                "large",
                Some("run-large"),
                BusyPolicy::EnqueueIfBusy,
                Value::String("0123456789abcdef".into()),
            )
            .unwrap_err();
        assert!(matches!(error, RunQueueError::RequestTooLarge { .. }));
        assert!(queue.queued().is_empty());

        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap();
        let error = queue
            .accept(
                "request-2",
                Some("run-2"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap_err();
        assert!(matches!(error, RunQueueError::QueueFull { limit: 1 }));
    }

    #[test]
    fn new_agent_instance_has_no_queued_state_by_construction() {
        let old = queue();
        old.accept(
            "request-1",
            Some("run-1"),
            BusyPolicy::EnqueueIfBusy,
            Value::Null,
        )
        .unwrap();
        let restarted = InMemoryRunQueue::new("session-a", 1);
        assert_eq!(old.queued().len(), 1);
        assert!(restarted.queued().is_empty());
    }

    #[test]
    fn a_supersede_that_cannot_replace_appends_and_keeps_every_peer() {
        // A manual compaction owns the transcript, so a "replace what is
        // waiting" prompt has nothing it may replace: the queued messages are
        // peers waiting behind the same summary, not stale leftovers. It must
        // append, report its real place, cancel nobody and interrupt nothing.
        let queue = queue();
        for (request, run, text) in [
            ("request-1", "run-1", "first"),
            ("request-2", "run-2", "second"),
        ] {
            queue
                .accept(
                    request,
                    Some(run),
                    BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({ "text": text }),
                )
                .unwrap();
        }
        let (ack, cancelled, active) = queue
            .supersede(
                "request-3",
                Some("run-3"),
                serde_json::json!({ "text": "latest" }),
                false,
            )
            .unwrap();
        assert!(cancelled.is_empty());
        assert_eq!(active, None);
        assert_eq!(ack.accepted_state, RunAcceptedState::Queued);
        assert_eq!(ack.queue_position, Some(3));
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|request| request.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-1", "run-2", "run-3"]
        );

        // The request is recorded under the superseding policy either way, so a
        // retry that lands once the fence is open resolves to the acceptance it
        // already has instead of a duplicate-request conflict — and it must not
        // drain the queue on the way through.
        let retry = queue
            .supersede(
                "request-3",
                Some("run-3"),
                serde_json::json!({ "text": "latest" }),
                true,
            )
            .unwrap();
        assert_eq!(retry.0.accepted_state, RunAcceptedState::Existing);
        assert!(retry.1.is_empty());
        assert_eq!(queue.queued().len(), 3);
    }

    #[test]
    fn a_gated_supersede_respects_the_queue_limits_it_cannot_replace() {
        // Appending means the queue can be full when the prompt arrives; the
        // refusal has to be the ordinary one a plain send gets.
        let queue = InMemoryRunQueue::with_limits("s", 1, 1, 1024, 256, 8);
        queue
            .accept(
                "request-1",
                None,
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({ "m": "a" }),
            )
            .unwrap();
        let refused = queue.supersede("request-2", None, serde_json::json!({ "m": "b" }), false);
        assert!(matches!(
            refused.unwrap_err(),
            RunQueueError::QueueFull { .. }
        ));
    }

    #[test]
    fn supersede_atomically_replaces_queued_and_preserves_active() {
        let queue = queue();
        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap();
        queue.start_next(1).unwrap();
        for number in 2..=3 {
            queue
                .accept(
                    &format!("request-{number}"),
                    Some(&format!("run-{number}")),
                    BusyPolicy::EnqueueIfBusy,
                    Value::Null,
                )
                .unwrap();
        }
        let (ack, cancelled, active) = queue
            .supersede(
                "request-4",
                Some("run-4"),
                serde_json::json!({"text":"latest"}),
                true,
            )
            .unwrap();
        assert_eq!(active.as_deref(), Some("run-1"));
        assert_eq!(
            cancelled
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-2", "run-3"]
        );
        assert_eq!(
            queue
                .queued()
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-4"]
        );
        assert_eq!(ack.run_sequence, Some(4));

        let retry = queue
            .supersede(
                "request-4",
                Some("run-4"),
                serde_json::json!({"text":"latest"}),
                true,
            )
            .unwrap();
        assert_eq!(retry.0.accepted_state, RunAcceptedState::Existing);
        assert!(retry.1.is_empty());
        assert_eq!(queue.queued().len(), 1);
    }

    #[test]
    fn global_budget_is_shared_and_released() {
        let global = std::sync::Arc::new(GlobalQueueBudget::new(1, 1_024));
        let first =
            InMemoryRunQueue::with_limits_and_global("s1", 1, 8, 1_024, 1_024, 8, global.clone());
        let second =
            InMemoryRunQueue::with_limits_and_global("s2", 1, 8, 1_024, 1_024, 8, global.clone());
        first
            .accept("a", Some("run-a"), BusyPolicy::EnqueueIfBusy, Value::Null)
            .unwrap();
        assert!(matches!(
            second.accept("b", Some("run-b"), BusyPolicy::EnqueueIfBusy, Value::Null),
            Err(RunQueueError::GlobalQueueFull { limit: 1 })
        ));
        first.cancel_all_queued(QueuedCancellationReason::Cancelled);
        second
            .accept("b", Some("run-b"), BusyPolicy::EnqueueIfBusy, Value::Null)
            .unwrap();
        assert_eq!(global.usage().0, 1);
    }

    #[test]
    fn randomized_scheduler_preserves_single_active_unique_ids_and_order() {
        use rand::{Rng, SeedableRng};
        let queue = queue();
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x51_7e_55);
        let mut next = 0_u64;
        let mut last_started_sequence = 0_u64;
        for _ in 0..10_000 {
            match rng.gen_range(0..4) {
                0 | 1 => {
                    next += 1;
                    let _ = queue.accept(
                        &format!("request-{next}"),
                        Some(&format!("run-{next}")),
                        BusyPolicy::EnqueueIfBusy,
                        serde_json::json!({"n": next}),
                    );
                }
                2 if queue.active().is_none() && !queue.queued().is_empty() => {
                    let (started, _) = queue.start_next(next + 1).unwrap();
                    assert!(started.run_sequence > last_started_sequence);
                    last_started_sequence = started.run_sequence;
                }
                3 if queue.active().is_some() => {
                    let active = queue.active().unwrap().0.run_id;
                    queue.finish_active(&active).unwrap();
                }
                _ if !queue.queued().is_empty() => {
                    let run_id = queue.queued().last().unwrap().run_id.clone();
                    queue
                        .cancel_queued(&run_id, QueuedCancellationReason::Cancelled)
                        .unwrap();
                }
                _ => {}
            }
            let queued = queue.queued();
            assert!(queued
                .windows(2)
                .all(|pair| pair[0].run_sequence < pair[1].run_sequence));
            if let Some((active, _)) = queue.active() {
                assert!(queued.iter().all(|run| run.run_id != active.run_id));
            }
        }
    }

    #[test]
    fn terminal_ack_lru_is_bounded_and_releases_old_request_identity() {
        let queue = InMemoryRunQueue::with_limits("s", 1, 8, 1024, 1024, 2);
        for n in 1..=3 {
            queue
                .accept(
                    &format!("request-{n}"),
                    Some(&format!("run-{n}")),
                    BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"n":n}),
                )
                .unwrap();
            let (run, _) = queue.start_next(n).unwrap();
            queue.finish_active(&run.run_id).unwrap();
        }
        let recent = queue.recent_terminal_acks();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].run_id, "run-2");
        assert!(!queue.knows_request("request-1"));
        assert!(queue.knows_request("request-3"));
    }

    // ─── coverage batch: error arms ────────────────────────────────────────

    #[test]
    fn cancellation_reason_names() {
        assert_eq!(QueuedCancellationReason::Cancelled.as_str(), "cancelled");
        assert_eq!(QueuedCancellationReason::Superseded.as_str(), "superseded");
        assert_eq!(
            QueuedCancellationReason::SessionDeleted.as_str(),
            "session_deleted"
        );
    }

    #[test]
    fn accept_requires_client_request_id() {
        let queue = queue();
        let result = queue.accept("  ", None, BusyPolicy::EnqueueIfBusy, serde_json::json!({}));
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::MissingClientRequestId
        ));
    }

    #[test]
    fn accept_rejects_supersede_policy_via_plain_accept() {
        let queue = queue();
        let result = queue.accept(
            "r1",
            None,
            BusyPolicy::SupersedeSession,
            serde_json::json!({}),
        );
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::SupersedeRequiresSessionOperation
        ));
    }

    #[test]
    fn accept_reports_queue_bytes_exceeded() {
        let queue = InMemoryRunQueue::with_limits("s", 1, 128, 60, 64, 256);
        let big = serde_json::json!({"message": "x".repeat(32)});
        let first = queue.accept("r1", None, BusyPolicy::EnqueueIfBusy, big.clone());
        assert!(first.is_ok());
        let second = queue.accept("r2", None, BusyPolicy::EnqueueIfBusy, big);
        assert!(matches!(
            second.unwrap_err(),
            RunQueueError::QueueBytesExceeded { .. }
        ));
    }

    #[test]
    fn accept_reports_duplicate_run_id() {
        let queue = queue();
        queue
            .accept(
                "r1",
                Some("run-x"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({}),
            )
            .unwrap();
        let result = queue.accept(
            "r2",
            Some("run-x"),
            BusyPolicy::EnqueueIfBusy,
            serde_json::json!({}),
        );
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::DuplicateRunId(id) if id == "run-x"
        ));
    }

    #[test]
    fn start_next_reports_active_and_empty() {
        let queue = queue();
        assert!(matches!(
            queue.start_next(1).unwrap_err(),
            RunQueueError::QueueEmpty
        ));
        queue
            .accept(
                "r1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({}),
            )
            .unwrap();
        queue.start_next(1).unwrap();
        assert!(matches!(
            queue.start_next(2).unwrap_err(),
            RunQueueError::ActiveRunExists(id) if id == "run-1"
        ));
    }

    #[test]
    fn finish_active_rejects_unknown_or_stale_run() {
        let queue = queue();
        let result = queue.finish_active("run-ghost");
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::RunNotActive { expected: None, actual } if actual == "run-ghost"
        ));
    }

    #[test]
    fn supersede_validates_request_and_run_ids() {
        let queue = queue();
        // Empty request id.
        let result = queue.supersede(" ", None, serde_json::json!({}), true);
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::MissingClientRequestId
        ));
        // Unsafe requested run id.
        let result = queue.supersede("r1", Some("bad id!"), serde_json::json!({}), true);
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::InvalidRunId(_)
        ));
        // Conflicting reuse of a client_request_id.
        queue
            .supersede("r1", None, serde_json::json!({"message": "one"}), true)
            .unwrap();
        let result = queue.supersede("r1", None, serde_json::json!({"message": "two"}), true);
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::DuplicateRequestConflict(_)
        ));
        // Identical reuse returns the existing ack.
        let (ack, cancelled, _) = queue
            .supersede("r1", None, serde_json::json!({"message": "one"}), true)
            .unwrap();
        assert!(cancelled.is_empty());
        assert_eq!(ack.accepted_state, RunAcceptedState::Existing);
        // Duplicate requested run id across different requests.
        queue
            .supersede("r2", Some("run-dup"), serde_json::json!({}), true)
            .unwrap();
        let result = queue.supersede("r3", Some("run-dup"), serde_json::json!({}), true);
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::DuplicateRunId(_)
        ));
    }

    #[test]
    fn supersede_reports_oversized_request() {
        let queue = InMemoryRunQueue::with_limits("s", 1, 128, 1024, 8, 256);
        let big = serde_json::json!({"message": "x".repeat(64)});
        let result = queue.supersede("r1", None, big, true);
        assert!(matches!(
            result.unwrap_err(),
            RunQueueError::RequestTooLarge { .. }
        ));
    }

    #[test]
    fn supersede_respects_global_budget_on_replace() {
        let budget = std::sync::Arc::new(GlobalQueueBudget::new(1, usize::MAX));
        let queue =
            InMemoryRunQueue::with_limits_and_global("s", 1, 128, 65536, 65536, 256, budget);
        queue
            .accept(
                "r1",
                None,
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"m": "a"}),
            )
            .unwrap();
        // The global budget is exhausted by the queued run; supersede's
        // replace path must still work (it releases first) — and the count
        // arm fires when the replacement would exceed the count limit.
        let result = queue.supersede("r2", None, serde_json::json!({"m": "b"}), true);
        assert!(result.is_ok());
    }

    #[test]
    fn existing_ack_for_queued_request_reports_position() {
        let queue = queue();
        // An active run makes subsequent accepts queue with positions.
        queue
            .accept(
                "r1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({}),
            )
            .unwrap();
        queue.start_next(1).unwrap();
        queue
            .accept(
                "r2",
                Some("run-2"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"m": 1}),
            )
            .unwrap();
        // Same payload + request id → the existing ack carries the position.
        let ack = queue
            .accept(
                "r2",
                Some("run-2"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"m": 1}),
            )
            .unwrap();
        assert_eq!(ack.accepted_state, RunAcceptedState::Existing);
        assert!(ack.queue_position.is_some());
    }

    #[test]
    fn replace_queued_respects_global_count_and_byte_limits() {
        // Count limit: base_count (after subtracting the releases) is full.
        let budget = GlobalQueueBudget::new(1, 1_000);
        budget.reserve(10).unwrap();
        let err = budget.replace_queued(0, 0, 10).unwrap_err();
        assert_eq!(err, RunQueueError::GlobalQueueFull { limit: 1 });

        // Byte limit: count headroom remains but the projection overflows.
        let budget = GlobalQueueBudget::new(10, 100);
        budget.reserve(60).unwrap();
        let err = budget.replace_queued(0, 0, 50).unwrap_err();
        assert_eq!(
            err,
            RunQueueError::GlobalQueueBytesExceeded {
                actual: 110,
                limit: 100
            }
        );

        // Releases are subtracted before the comparison.
        let budget = GlobalQueueBudget::new(2, 100);
        budget.reserve(60).unwrap();
        budget.reserve(30).unwrap();
        budget.replace_queued(1, 30, 40).unwrap();
    }

    #[test]
    fn accept_reports_sequence_exhausted() {
        let queue = queue();
        queue.state.lock().next_sequence = u64::MAX;
        let err = queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                Value::Null,
            )
            .unwrap_err();
        assert_eq!(err, RunQueueError::SequenceExhausted);
    }

    #[test]
    fn supersede_reports_sequence_exhausted() {
        let queue = queue();
        queue.state.lock().next_sequence = u64::MAX;
        let err = queue
            .supersede("request-1", Some("run-1"), Value::Null, true)
            .unwrap_err();
        assert_eq!(err, RunQueueError::SequenceExhausted);
    }

    #[test]
    fn retry_of_terminal_run_returns_plain_existing_ack() {
        // After the run goes terminal, the request identity is remembered but
        // the run is neither active nor queued — the fallback existing-ack.
        let queue = queue();
        queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"text": "a"}),
            )
            .unwrap();
        queue.start_next(7).unwrap();
        queue.finish_active("run-1").unwrap();

        let ack = queue
            .accept(
                "request-1",
                Some("run-1"),
                BusyPolicy::EnqueueIfBusy,
                serde_json::json!({"text": "a"}),
            )
            .unwrap();
        assert_eq!(ack.accepted_state, RunAcceptedState::Existing);
        assert_eq!(ack.run_sequence, Some(1));
        assert!(ack.queue_position.is_none());
    }
}
