//! Per-user transport for the helper protocol.
//!
//! Unix platforms use a private Unix-domain socket; Windows uses a current
//! user named pipe whose name carries the user's SID.

use crate::app::App;
use crate::backend::Backend;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::time::Instant;

/// Bound on queued helper requests waiting behind the in-flight request.
pub const MAX_PENDING_REQUESTS: usize = 64;

/// One request admitted by the helper request scheduler. Strictly read-only
/// observations with the same `coalesce_key` and compatible deadlines share
/// one queued entry instead of repeating the capture/tree work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedRequest {
    pub request_id: String,
    pub session_id: Option<String>,
    /// `Some` only for strict read-only requests with identical target,
    /// parameters and expected versions.
    pub coalesce_key: Option<String>,
    pub mutating: bool,
    pub deadline: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    Coalesced { into_request_id: String },
    Full { request_id: String },
    Expired { request_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    InFlight(QueuedRequest),
    Queued(QueuedRequest),
    NotFound,
}

/// Pure scheduling logic for the helper service loop.
///
/// - one request dispatches at a time, so mutating input is serialized;
/// - the pending queue is bounded;
/// - identical strict read-only observations coalesce;
/// - a deadline covers queue wait plus dispatch: an expired entry is drained
///   and never dispatched;
/// - cancellation removes queued work or marks the in-flight request id.
#[derive(Debug, Default)]
pub struct RequestScheduler {
    pending: VecDeque<QueuedRequest>,
    in_flight: Option<QueuedRequest>,
    cancelled: HashSet<String>,
}

impl RequestScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn in_flight(&self) -> Option<&QueuedRequest> {
        self.in_flight.as_ref()
    }

    pub fn is_cancelled(&self, request_id: &str) -> bool {
        self.cancelled.contains(request_id)
    }

    pub fn enqueue(&mut self, request: QueuedRequest, now: Instant) -> EnqueueOutcome {
        self.drain_expired(now);
        if request.deadline.is_some_and(|deadline| deadline <= now) {
            return EnqueueOutcome::Expired {
                request_id: request.request_id,
            };
        }
        if let Some(key) = request.coalesce_key.as_deref() {
            let compatible = |existing: &QueuedRequest| {
                let deadline_compatible = match (existing.deadline, request.deadline) {
                    (None, None) => true,
                    (Some(existing_deadline), Some(deadline)) => existing_deadline <= deadline,
                    _ => false,
                };
                existing.session_id == request.session_id
                    && existing.coalesce_key.as_deref() == Some(key)
                    && deadline_compatible
            };
            let existing = self
                .in_flight
                .as_ref()
                .filter(|entry| compatible(entry))
                .or_else(|| self.pending.iter().find(|entry| compatible(entry)));
            if let Some(existing) = existing {
                return EnqueueOutcome::Coalesced {
                    into_request_id: existing.request_id.clone(),
                };
            }
        }
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return EnqueueOutcome::Full {
                request_id: request.request_id,
            };
        }
        self.pending.push_back(request);
        EnqueueOutcome::Queued
    }

    /// Pop the next dispatchable request if nothing is in flight.
    pub fn next_to_dispatch(&mut self, now: Instant) -> Option<QueuedRequest> {
        if self.in_flight.is_some() {
            return None;
        }
        self.drain_expired(now);
        let request = self.pending.pop_front()?;
        self.in_flight = Some(request.clone());
        Some(request)
    }

    pub fn complete_in_flight(&mut self) -> Option<QueuedRequest> {
        let finished = self.in_flight.take();
        if let Some(request) = finished.as_ref() {
            self.cancelled.remove(&request.request_id);
        }
        finished
    }

    /// Remove every queued request whose deadline has passed. The caller
    /// answers each with a deadline/cancelled result; none of them dispatch.
    pub fn drain_expired(&mut self, now: Instant) -> Vec<QueuedRequest> {
        let mut expired = Vec::new();
        let mut kept = VecDeque::with_capacity(self.pending.len());
        while let Some(request) = self.pending.pop_front() {
            if request.deadline.is_some_and(|deadline| deadline <= now) {
                expired.push(request);
            } else {
                kept.push_back(request);
            }
        }
        self.pending = kept;
        expired
    }

    pub fn cancel(&mut self, request_id: &str, now: Instant) -> CancelOutcome {
        self.drain_expired(now);
        self.cancelled.insert(request_id.to_string());
        if let Some(position) = self
            .pending
            .iter()
            .position(|request| request.request_id == request_id)
        {
            if let Some(request) = self.pending.remove(position) {
                self.cancelled.remove(request_id);
                return CancelOutcome::Queued(request);
            }
        }
        if let Some(request) = self
            .in_flight
            .as_ref()
            .filter(|request| request.request_id == request_id)
        {
            return CancelOutcome::InFlight(request.clone());
        }
        CancelOutcome::NotFound
    }

    pub fn take_cancelled(&mut self) -> Vec<String> {
        let mut ids: Vec<String> = self.cancelled.drain().collect();
        ids.sort();
        ids
    }
}

/// Transport failure with whether a connection to the helper was established.
/// `connected == false` means the request definitely did not reach a helper
/// (connect refused / pipe not available); `connected == true` means it may
/// have been dispatched even though the response was lost or malformed.
#[derive(Debug, Clone)]
pub struct TransportError {
    pub message: String,
    pub connected: bool,
}

impl TransportError {
    pub fn not_connected(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connected: false,
        }
    }

    pub fn after_connect(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connected: true,
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TransportError {}

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    unix::run_server(app)
}

#[cfg(windows)]
pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    windows::run_server(app)
}

#[cfg(not(any(unix, windows)))]
pub fn run_server<B: Backend>(_app: &mut App<B>) -> Result<(), String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

#[cfg(unix)]
pub fn request_once(payload: &str) -> Result<String, String> {
    unix::request_once(payload)
}

#[cfg(windows)]
pub fn request_once(payload: &str) -> Result<String, String> {
    windows::request_once(payload)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once(_payload: &str) -> Result<String, String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

#[cfg(unix)]
pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

#[cfg(windows)]
pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once_timeout(_payload: &str, _wait_ms: u32) -> Result<String, String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

/// Like [`request_once_timeout`], but reports whether a connection to the
/// helper was established before the failure. Callers use this to decide
/// whether a mutating request may already have been dispatched.
#[cfg(unix)]
pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    unix::request_once_detailed(payload, wait_ms)
}

#[cfg(windows)]
pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    windows::request_once_detailed(payload, wait_ms)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once_detailed(_payload: &str, _wait_ms: u32) -> Result<String, TransportError> {
    Err(TransportError::not_connected(
        "Computer Use helper transport is not implemented on this platform",
    ))
}

/// Human-readable endpoint name for diagnostics and `--print-endpoint`.
pub fn endpoint_display() -> String {
    #[cfg(unix)]
    {
        unix::socket_path().display().to_string()
    }
    #[cfg(windows)]
    {
        windows::pipe_name()
    }
    #[cfg(not(any(unix, windows)))]
    {
        "unsupported".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn request(id: &str, coalesce_key: Option<&str>, deadline: Option<Instant>) -> QueuedRequest {
        QueuedRequest {
            request_id: id.into(),
            session_id: Some("s1".into()),
            coalesce_key: coalesce_key.map(str::to_string),
            mutating: coalesce_key.is_none(),
            deadline,
        }
    }

    #[test]
    fn scheduler_serializes_dispatch_and_bounds_the_queue() {
        let now = Instant::now();
        let mut scheduler = RequestScheduler::new();
        assert_eq!(
            scheduler.enqueue(request("mut-1", None, None), now),
            EnqueueOutcome::Queued
        );
        assert_eq!(
            scheduler.enqueue(request("mut-2", None, None), now),
            EnqueueOutcome::Queued
        );
        let first = scheduler.next_to_dispatch(now).expect("first dispatch");
        assert_eq!(first.request_id, "mut-1");
        // A second request cannot dispatch until the first completes.
        assert!(scheduler.next_to_dispatch(now).is_none());
        assert_eq!(scheduler.complete_in_flight().unwrap().request_id, "mut-1");
        assert_eq!(scheduler.next_to_dispatch(now).unwrap().request_id, "mut-2");
        scheduler.complete_in_flight();

        let mut full = RequestScheduler::new();
        for index in 0..MAX_PENDING_REQUESTS {
            assert_eq!(
                full.enqueue(request(&format!("r-{index}"), None, None), now),
                EnqueueOutcome::Queued
            );
        }
        assert_eq!(
            full.enqueue(request("overflow", None, None), now),
            EnqueueOutcome::Full {
                request_id: "overflow".into()
            }
        );
        assert_eq!(full.pending_len(), MAX_PENDING_REQUESTS);
    }

    #[test]
    fn scheduler_coalesces_identical_read_only_observations_with_compatible_deadlines() {
        let now = Instant::now();
        let mut scheduler = RequestScheduler::new();
        let later = now + Duration::from_secs(5);
        assert_eq!(
            scheduler.enqueue(request("read-1", Some("tree|w:7"), Some(later)), now),
            EnqueueOutcome::Queued
        );
        // Same key, equal-or-later deadline shares the queued observation.
        let even_later = now + Duration::from_secs(10);
        assert_eq!(
            scheduler.enqueue(request("read-2", Some("tree|w:7"), Some(even_later)), now),
            EnqueueOutcome::Coalesced {
                into_request_id: "read-1".into()
            }
        );
        // An earlier deadline cannot safely share the slower request.
        let earlier = now + Duration::from_secs(1);
        assert_eq!(
            scheduler.enqueue(request("read-3", Some("tree|w:7"), Some(earlier)), now),
            EnqueueOutcome::Queued
        );
        // Different target/params never coalesce.
        assert_eq!(
            scheduler.enqueue(request("read-4", Some("tree|w:8"), Some(even_later)), now),
            EnqueueOutcome::Queued
        );
        // Different session never coalesces.
        let mut other_session = request("read-5", Some("tree|w:7"), Some(even_later));
        other_session.session_id = Some("s2".into());
        assert_eq!(
            scheduler.enqueue(other_session, now),
            EnqueueOutcome::Queued
        );
        assert_eq!(scheduler.pending_len(), 4);
    }

    #[test]
    fn scheduler_deadline_covers_queue_wait_and_prevents_late_dispatch() {
        let now = Instant::now();
        let mut scheduler = RequestScheduler::new();
        let short = now + Duration::from_millis(50);
        let long = now + Duration::from_secs(5);
        assert_eq!(
            scheduler.enqueue(request("short", None, Some(short)), now),
            EnqueueOutcome::Queued
        );
        assert_eq!(
            scheduler.enqueue(request("long", None, Some(long)), now),
            EnqueueOutcome::Queued
        );
        assert_eq!(
            scheduler.enqueue(request("past", None, Some(now)), now),
            EnqueueOutcome::Expired {
                request_id: "past".into()
            }
        );
        let expired = scheduler.drain_expired(now + Duration::from_millis(100));
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].request_id, "short");
        // The expired request is gone, so only the live one dispatches.
        assert_eq!(
            scheduler
                .next_to_dispatch(now + Duration::from_millis(100))
                .unwrap()
                .request_id,
            "long"
        );
    }

    #[test]
    fn scheduler_cancel_removes_queued_and_marks_in_flight() {
        let now = Instant::now();
        let mut scheduler = RequestScheduler::new();
        scheduler.enqueue(request("a", None, None), now);
        scheduler.enqueue(request("b", None, None), now);
        assert_eq!(
            scheduler.cancel("b", now),
            CancelOutcome::Queued(request("b", None, None))
        );
        assert_eq!(scheduler.pending_len(), 1);
        let dispatched = scheduler.next_to_dispatch(now).unwrap();
        assert_eq!(dispatched.request_id, "a");
        assert_eq!(
            scheduler.cancel("a", now),
            CancelOutcome::InFlight(request("a", None, None))
        );
        assert!(scheduler.is_cancelled("a"));
        assert_eq!(scheduler.cancel("missing", now), CancelOutcome::NotFound);
        scheduler.complete_in_flight();
        assert!(!scheduler.is_cancelled("a"));
    }
}
