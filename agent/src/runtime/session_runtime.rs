use std::{
    future::Future,
    sync::{atomic::AtomicBool, Arc},
};

use anyhow::{bail, Result};
use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::{RunControl, RunLease, RunSnapshot};

struct AuxiliaryGuard(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for AuxiliaryGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

struct RuntimeTask {
    lease: RunLease,
    // Retained by the runtime so a future explicit force-cancel policy can
    // terminate a cancellation-stuck task without recovering a JoinHandle
    // from ServerSession. Cooperative cancellation remains the normal path.
    _abort_handle: tokio::task::AbortHandle,
}

/// Something the scheduler has to look at, delivered from wherever it happened.
///
/// Two very different places hand work to the session's one scheduler turn: a
/// run's completion monitor (in the Agent's async runtime) and the plain thread
/// that just finished a manual compaction. The latter has no tokio context of its
/// own — it cannot spawn the run a queued prompt is waiting for — so it says "look
/// at the queue now" through the channel the completion monitor already uses.
pub(crate) enum SchedulerWake {
    RunFinished(RunLease),
    CompactionFinished,
    PersistentWake(u64),
    PersistentDeadline { generation: u64, run_id: String },
}

/// Authoritative per-session execution runtime.
///
/// The control state and task ownership live together behind short locks.
/// Model/tool/persistence futures run outside those locks; only the matching
/// run lease can finalize state or release its task slot.
pub struct SessionRuntime {
    control: RunControl,
    cancellation_timer: Mutex<Option<tokio::task::AbortHandle>>,
    auxiliary: Arc<std::sync::atomic::AtomicUsize>,
    task: Mutex<Option<RuntimeTask>>,
    completion_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<SchedulerWake>>>,
    // Test-only observability/failure injection: always compiled (setters are
    // cfg(test)-only) so the production check stays single-line.
    fail_next_begin_finalizing: std::sync::atomic::AtomicBool,
}

impl SessionRuntime {
    pub fn new(is_streaming: Arc<AtomicBool>) -> Self {
        Self {
            control: RunControl::new(is_streaming),
            cancellation_timer: Mutex::new(None),
            auxiliary: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            task: Mutex::new(None),
            completion_tx: Mutex::new(None),
            fail_next_begin_finalizing: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn set_completion_sender(
        &self,
        sender: tokio::sync::mpsc::UnboundedSender<SchedulerWake>,
    ) {
        *self.completion_tx.lock() = Some(sender);
    }

    /// Hand the scheduler a turn after a manual compaction's fence opened.
    ///
    /// The compaction runs on a plain thread with no tokio context, so it cannot
    /// start the queued prompt itself; this channel reaches the session's
    /// scheduler worker, which runs on the Agent's runtime. Best effort: a session
    /// being torn down drops the receiver, and there is nothing left to start.
    pub(crate) fn notify_persistent_wake(&self, generation: u64) {
        if let Some(sender) = self.completion_tx.lock().as_ref() {
            let _ = sender.send(SchedulerWake::PersistentWake(generation));
        }
    }

    pub(crate) fn notify_persistent_deadline(&self, generation: u64, run_id: String) {
        if let Some(sender) = self.completion_tx.lock().as_ref() {
            let _ = sender.send(SchedulerWake::PersistentDeadline { generation, run_id });
        }
    }

    pub(crate) fn notify_compaction_finished(&self) {
        if let Some(sender) = self.completion_tx.lock().as_ref() {
            let _ = sender.send(SchedulerWake::CompactionFinished);
        }
    }

    pub fn begin(
        &self,
        requested_run_id: Option<&str>,
        client_request_id: Option<&str>,
    ) -> Result<RunLease> {
        // Lock order is always task -> control. The completion monitor holds
        // the same task lock while releasing control state, so no new begin
        // can observe Idle before the old task slot is handed back.
        let task = self.task.lock();
        if let Some(active) = task.as_ref() {
            bail!(
                "runtime task {} at epoch {} has not exited",
                active.lease.run_id,
                active.lease.epoch
            );
        }
        self.control.begin(requested_run_id, client_request_id)
    }

    pub fn begin_scheduled(
        &self,
        requested_run_id: &str,
        client_request_id: &str,
        run_sequence: u64,
    ) -> Result<RunLease> {
        let task = self.task.lock();
        if let Some(active) = task.as_ref() {
            bail!(
                "runtime task {} at epoch {} has not exited",
                active.lease.run_id,
                active.lease.epoch
            );
        }
        self.control.begin_with_sequence(
            Some(requested_run_id),
            Some(client_request_id),
            Some(run_sequence),
        )
    }

    pub fn request_lease(&self, client_request_id: &str) -> Option<RunLease> {
        self.control.request_lease(client_request_id)
    }

    pub fn install_cancellation(
        &self,
        lease: &RunLease,
        interrupt_tx: mpsc::Sender<()>,
        interrupt_flag: Arc<AtomicBool>,
    ) -> bool {
        self.control
            .install_cancellation(lease, interrupt_tx, interrupt_flag)
    }

    /// Request cooperative cancellation and arm the bounded acknowledgement
    /// timer. The task remains owned and the session remains unavailable until
    /// that same lease finalizes.
    pub fn request_abort(self: &Arc<Self>, expected_run_id: Option<&str>) -> Result<()> {
        self.request_cancellation(expected_run_id, false)
    }

    pub(crate) fn interrupt_for_shutdown(self: &Arc<Self>) -> Result<()> {
        self.request_cancellation(None, true)
    }

    pub(crate) fn cancellation_kind(&self, lease: &RunLease) -> Option<super::CancellationCause> {
        self.control.cancellation_kind(lease)
    }

    fn request_cancellation(
        self: &Arc<Self>,
        expected_run_id: Option<&str>,
        system_interruption: bool,
    ) -> Result<()> {
        let snapshot = if system_interruption {
            self.control.interrupt_for_shutdown()?
        } else {
            self.control.abort_expected(expected_run_id)?
        };
        let Some(snapshot) = snapshot else {
            return Ok(());
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let runtime = self.clone();
            let lease = RunLease {
                run_id: snapshot.run_id,
                epoch: snapshot.epoch,
                run_sequence: snapshot.run_sequence,
            };
            let auxiliary = self.auxiliary_guard();
            let child_work = crate::service::work::process_auxiliary_work();
            let timer = handle.spawn(async move {
                let _auxiliary = auxiliary;
                let _child_work = child_work;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                if runtime.control.snapshot().is_some_and(|active| {
                    active.run_id == lease.run_id
                        && active.epoch == lease.epoch
                        && active.phase == super::RunPhase::Cancelling
                }) {
                    let _ = runtime
                        .control
                        .mark_stuck(&lease, "cancellation acknowledgement timed out");
                }
            });
            if let Some(previous) = self.cancellation_timer.lock().replace(timer.abort_handle()) {
                previous.abort();
            }
        }
        Ok(())
    }

    fn auxiliary_guard(&self) -> AuxiliaryGuard {
        self.auxiliary
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        AuxiliaryGuard(self.auxiliary.clone())
    }

    pub(crate) fn stop_cancellation_timer(&self) {
        if let Some(timer) = self.cancellation_timer.lock().take() {
            timer.abort();
        }
    }

    pub(crate) fn auxiliary_settled(&self) -> bool {
        self.auxiliary.load(std::sync::atomic::Ordering::Acquire) == 0
    }

    pub fn snapshot(&self) -> Option<RunSnapshot> {
        self.control.snapshot()
    }

    /// True when the active run is terminally stuck/degraded and will never
    /// release the session on its own (only a new `begin` self-heals a stuck
    /// lease; degraded is intentionally fail-closed).
    pub fn is_terminal_unrecoverable(&self) -> bool {
        self.control.is_terminal_unrecoverable()
    }

    pub fn has_owned_task(&self) -> bool {
        self.task.lock().is_some()
    }

    pub fn begin_finalizing(&self, lease: &RunLease) -> bool {
        if self
            .fail_next_begin_finalizing
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return false;
        }
        self.control.begin_finalizing(lease)
    }

    pub fn finish(&self, lease: &RunLease) -> bool {
        if self.task.lock().is_some() {
            return false;
        }
        self.control.finish(lease)
    }

    pub fn mark_stuck(&self, lease: &RunLease, reason: &str) -> bool {
        self.control.mark_stuck(lease, reason)
    }

    pub fn mark_persistence_degraded(&self, lease: &RunLease, reason: &str) -> bool {
        self.control.mark_persistence_degraded(lease, reason)
    }

    pub fn recover_persistence_degraded(&self, lease: &RunLease) -> bool {
        if self.task.lock().is_some() {
            return false;
        }
        let recovered = self.control.recover_persistence_degraded(lease);
        if recovered {
            if let Some(sender) = self.completion_tx.lock().as_ref() {
                let _ = sender.send(SchedulerWake::RunFinished(lease.clone()));
            }
        }
        recovered
    }

    /// Release an explicitly cancelled fault only after its writer has exited
    /// and the caller has committed a durable terminal record.
    pub fn finish_cancelled_fault(&self, lease: &RunLease) -> bool {
        let task = self.task.lock();
        if task.is_some()
            || !self.control.snapshot().is_some_and(|active| {
                active.run_id == lease.run_id
                    && active.epoch == lease.epoch
                    && matches!(
                        active.phase,
                        super::RunPhase::CancellationStuck | super::RunPhase::PersistenceDegraded
                    )
            })
        {
            return false;
        }
        let finished = self.control.finish(lease);
        drop(task);
        if finished {
            self.stop_cancellation_timer();
            if let Some(sender) = self.completion_tx.lock().as_ref() {
                let _ = sender.send(SchedulerWake::RunFinished(lease.clone()));
            }
        }
        finished
    }

    /// Spawn and register the only task allowed for this session. The monitor
    /// is runtime-owned, so a panic cannot silently orphan the lifecycle state.
    pub fn spawn(
        self: &Arc<Self>,
        lease: RunLease,
        future: impl Future<Output = ()> + Send + 'static,
    ) -> Result<()> {
        let mut slot = self.task.lock();
        if let Some(active) = slot.as_ref() {
            bail!(
                "runtime already owns task {} at epoch {}",
                active.lease.run_id,
                active.lease.epoch
            );
        }
        // Reserve ownership before the future can be polled. This prevents a
        // rejected registration from leaving an already-running orphan task.
        let task = tokio::spawn(future);
        let abort_handle = task.abort_handle();
        *slot = Some(RuntimeTask {
            lease: lease.clone(),
            _abort_handle: abort_handle,
        });
        drop(slot);

        let runtime = self.clone();
        let auxiliary = self.auxiliary_guard();
        let child_work = crate::service::work::process_auxiliary_work();
        tokio::spawn(async move {
            let _auxiliary = auxiliary;
            let _child_work = child_work;
            let outcome = task.await;
            let mut slot = runtime.task.lock();
            // The slot still holds THIS task's lease: spawn() refuses double
            // occupancy and only this monitor clears the slot.
            debug_assert!(slot.as_ref().is_some_and(|active| active.lease == lease));
            let mut completed = false;
            match outcome {
                Err(error) => {
                    let _ = runtime.mark_stuck(&lease, &error.to_string());
                }
                Ok(()) => match runtime.snapshot() {
                    Some(active)
                        if active.run_id == lease.run_id
                            && active.epoch == lease.epoch
                            && active.phase == super::RunPhase::Finalizing =>
                    {
                        completed = runtime.control.finish(&lease);
                    }
                    Some(active)
                        if active.run_id == lease.run_id
                            && active.epoch == lease.epoch
                            && matches!(
                                active.phase,
                                super::RunPhase::CancellationStuck
                                    | super::RunPhase::PersistenceDegraded
                            ) => {}
                    Some(active)
                        if active.run_id == lease.run_id && active.epoch == lease.epoch =>
                    {
                        let _ = runtime.mark_stuck(&lease, "run task exited without finalizing");
                    }
                    _ => {}
                },
            }
            *slot = None;
            drop(slot);
            if completed {
                if let Some(sender) = runtime.completion_tx.lock().as_ref() {
                    let _ = sender.send(SchedulerWake::RunFinished(lease));
                }
            }
        });
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn owns_task(&self, lease: &RunLease) -> bool {
        self.task
            .lock()
            .as_ref()
            .is_some_and(|active| active.lease == *lease)
    }

    /// Test-only: occupy the task slot without a control lease, forging the
    /// transient "control finalized but task monitor still holds the slot"
    /// window that `enqueue_prompt` defends against.
    #[cfg(test)]
    pub(crate) fn test_hold_task_slot(&self) {
        let task = tokio::spawn(async {});
        let handle = task.abort_handle();
        *self.task.lock() = Some(RuntimeTask {
            lease: RunLease {
                run_id: "ghost-slot".to_string(),
                epoch: 0,
                run_sequence: None,
            },
            _abort_handle: handle,
        });
    }

    /// Test-only: force the next `begin_finalizing` to report a stale-epoch
    /// mismatch (returns false), exercising the run task's early-return arm.
    #[cfg(test)]
    pub(crate) fn fail_next_begin_finalizing(&self) {
        self.fail_next_begin_finalizing
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn active_task_count(&self) -> usize {
        self.control.active_task_count()
    }

    pub(crate) fn stale_epoch_drop_count(&self) -> u64 {
        self.control.stale_epoch_drop_count()
    }

    pub(crate) fn persistence_degraded_count(&self) -> u64 {
        self.control.persistence_degraded_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn cancelling_a_fault_cannot_release_a_live_writer_or_a_different_epoch() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("fault"), None).unwrap();
        let release = Arc::new(Notify::new());
        let task_release = release.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_release.notified().await;
            })
            .unwrap();
        runtime.mark_stuck(&lease, "injected fault");
        assert!(!runtime.finish_cancelled_fault(&lease));
        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.has_owned_task() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut wrong = lease.clone();
        wrong.epoch += 1;
        assert!(!runtime.finish_cancelled_fault(&wrong));
        assert!(runtime.finish_cancelled_fault(&lease));
        assert!(runtime.snapshot().is_none());
        assert_eq!(runtime.active_task_count(), 0);
    }

    #[tokio::test]
    async fn runtime_owns_task_until_matching_run_finishes() {
        let streaming = Arc::new(AtomicBool::new(false));
        let runtime = Arc::new(SessionRuntime::new(streaming.clone()));
        let lease = runtime.begin(Some("run-owned"), None).unwrap();
        let started = Arc::new(Notify::new());
        let finalize = Arc::new(Notify::new());
        let finalizing = Arc::new(Notify::new());
        let exit = Arc::new(Notify::new());
        let task_runtime = runtime.clone();
        let task_lease = lease.clone();
        let task_started = started.clone();
        let task_finalize = finalize.clone();
        let task_finalizing = finalizing.clone();
        let task_exit = exit.clone();

        runtime
            .spawn(lease.clone(), async move {
                task_started.notify_one();
                task_finalize.notified().await;
                assert!(task_runtime.begin_finalizing(&task_lease));
                task_finalizing.notify_one();
                task_exit.notified().await;
            })
            .unwrap();
        started.notified().await;
        assert!(runtime.owns_task(&lease));
        assert_eq!(runtime.active_task_count(), 1);
        assert!(streaming.load(Ordering::Acquire));

        finalize.notify_one();
        finalizing.notified().await;
        assert!(runtime.begin(Some("run-too-early"), None).is_err());

        exit.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(runtime.snapshot().is_none());
        assert_eq!(runtime.active_task_count(), 0);
        assert!(!streaming.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn task_exit_without_finalization_becomes_explicit_fault() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-orphan"), None).unwrap();
        runtime.spawn(lease.clone(), async {}).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if runtime
                    .snapshot()
                    .is_some_and(|run| run.phase == super::super::RunPhase::CancellationStuck)
                    && !runtime.owns_task(&lease)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn persistence_degraded_survives_task_monitor_exit() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-degraded"), None).unwrap();
        let task_runtime = runtime.clone();
        let task_lease = lease.clone();
        runtime
            .spawn(lease.clone(), async move {
                assert!(task_runtime.begin_finalizing(&task_lease));
                assert!(
                    task_runtime.mark_persistence_degraded(&task_lease, "injected write failure")
                );
            })
            .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            runtime.snapshot().unwrap().phase,
            super::super::RunPhase::PersistenceDegraded
        );
        assert!(runtime.begin(Some("run-must-not-start"), None).is_err());
        assert!(runtime.recover_persistence_degraded(&lease));
        assert!(runtime.snapshot().is_none());
        assert!(runtime.begin(Some("run-after-recovery"), None).is_ok());
    }

    #[tokio::test]
    async fn begin_self_heals_after_task_exit_without_finalizing() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-orphan"), None).unwrap();
        // Task exits without finalizing → completion monitor marks
        // cancellation_stuck and clears the task slot (reproduces path B / the
        // post-stuck state of path A).
        runtime.spawn(lease.clone(), async {}).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if runtime
                    .snapshot()
                    .is_some_and(|r| r.phase == super::super::RunPhase::CancellationStuck)
                    && !runtime.owns_task(&lease)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        // Self-heal: a fresh begin releases the dead stuck lease (the slot is
        // empty, so no live writer can race) and starts the new run.
        let next = runtime.begin(Some("run-next"), None).unwrap();
        assert_eq!(next.run_id, "run-next");
        assert_eq!(runtime.active_task_count(), 1);
        assert_eq!(
            runtime.snapshot().unwrap().phase,
            super::super::RunPhase::Starting
        );

        // The new run completes normally and fully releases the session.
        let nr = runtime.clone();
        let nl = next.clone();
        runtime
            .spawn(next.clone(), async move {
                assert!(nr.begin_finalizing(&nl));
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&next) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(runtime.snapshot().is_none());
        assert_eq!(runtime.active_task_count(), 0);
    }

    #[tokio::test]
    async fn begin_does_not_self_heal_while_task_still_alive() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-wedged"), None).unwrap();
        let hold = Arc::new(Notify::new());
        let task_hold = hold.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        tokio::task::yield_now().await;

        // Simulate the 30s cancellation-timeout firing while the task is still
        // wedged: phase becomes CancellationStuck but the task slot is occupied.
        assert!(runtime.mark_stuck(&lease, "simulated cancellation timeout"));

        // begin must refuse via the task-slot guard (a live writer exists) and
        // must NOT self-heal — self-heal only applies once the task has exited.
        let err = runtime.begin(Some("run-intruder"), None).unwrap_err();
        assert!(
            err.to_string().contains("has not exited"),
            "expected task-slot guard, got: {err}"
        );

        hold.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn begin_bails_while_task_slot_occupied() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-a"), None).unwrap();
        let hold = Arc::new(Notify::new());
        let task_hold = hold.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        assert!(runtime.begin(Some("run-b"), None).is_err());
        assert!(runtime.begin_scheduled("run-c", "request-c", 2).is_err());
        hold.notify_one();
        // Let the task body actually run before the runtime shuts down.
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn spawn_refuses_double_occupancy() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-a"), None).unwrap();
        let hold = Arc::new(Notify::new());
        let task_hold = hold.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        let second = RunLease {
            run_id: "run-b".to_string(),
            epoch: lease.epoch + 1,
            run_sequence: None,
        };
        let err = runtime.spawn(second, async {}).unwrap_err();
        assert!(err.to_string().contains("already owns task"), "{err}");
        hold.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn request_lease_passthrough() {
        let runtime = SessionRuntime::new(Arc::new(AtomicBool::new(false)));
        assert!(runtime.request_lease("request-a").is_none());
        let lease = runtime.begin(Some("run-a"), Some("request-a")).unwrap();
        assert!(runtime.begin_finalizing(&lease));
        assert!(runtime.control.finish(&lease));
        assert_eq!(
            runtime.request_lease("request-a").map(|l| l.run_id),
            Some("run-a".to_string())
        );
        // No task slot, and the finished run is not degraded → no recovery.
        assert!(!runtime.recover_persistence_degraded(&lease));
    }

    #[tokio::test]
    async fn finish_and_recover_refuse_while_task_slot_occupied() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-a"), None).unwrap();
        let hold = Arc::new(Notify::new());
        let task_hold = hold.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        assert!(runtime.begin_finalizing(&lease));
        // finish: task slot still occupied → refused.
        assert!(!runtime.finish(&lease));
        // recover with the wrong phase → control returns false (no send).
        assert!(!runtime.recover_persistence_degraded(&lease));
        // recover after degradation: still refused while the task lives.
        assert!(runtime.mark_persistence_degraded(&lease, "disk full"));
        assert!(!runtime.recover_persistence_degraded(&lease));
        hold.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn cancellation_watchdog_marks_stuck_after_timeout() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        runtime.begin_scheduled("run-a", "request-a", 7).unwrap();
        runtime.request_abort(None).unwrap();
        assert_eq!(
            runtime.snapshot().unwrap().phase,
            super::super::RunPhase::Cancelling
        );
        // Let the watchdog task arm its 30s timer BEFORE advancing the clock.
        tokio::task::yield_now().await;
        // The run never finalizes: the acknowledgement timer fires and the
        // watchdog marks the run CancellationStuck.
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        for _ in 0..10 {
            if runtime.snapshot().map(|a| a.phase)
                == Some(super::super::RunPhase::CancellationStuck)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            runtime.snapshot().unwrap().phase,
            super::super::RunPhase::CancellationStuck
        );
    }

    /// Disarming the watchdog is what keeps a cancelled run's timer from
    /// outliving its run and marking a *later* run stuck: once the session is
    /// shut down or replaced, the timer slot is emptied and the armed task is
    /// aborted, so advancing past the acknowledgement window changes nothing.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stopping_the_cancellation_timer_disarms_the_armed_watchdog() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        runtime.begin_scheduled("run-a", "request-a", 7).unwrap();
        runtime.request_abort(None).unwrap();
        runtime.stop_cancellation_timer();
        // Idempotent: a second stop must not panic on the emptied slot.
        runtime.stop_cancellation_timer();
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            runtime.snapshot().unwrap().phase,
            super::super::RunPhase::Cancelling,
            "an aborted watchdog must not mark the run stuck"
        );
    }

    /// `is_terminal_unrecoverable` is the answer a client needs before it decides
    /// to retry: false while there is no run or a live one, true once the run has
    /// been marked stuck and will never release the session by itself.
    #[tokio::test]
    async fn terminal_unrecoverable_tracks_the_run_control_state() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        assert!(!runtime.is_terminal_unrecoverable(), "no run at all");
        let lease = runtime.begin_scheduled("run-a", "request-a", 7).unwrap();
        assert!(
            !runtime.is_terminal_unrecoverable(),
            "an accepted run is still recoverable"
        );
        assert!(
            runtime.control.mark_stuck(&lease, "test injected"),
            "an active lease can be marked stuck"
        );
        assert!(
            runtime.is_terminal_unrecoverable(),
            "a stuck run must never free the session on its own"
        );
    }

    #[tokio::test]
    async fn monitor_marks_stuck_when_task_panics() {
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-a"), None).unwrap();
        runtime
            .spawn(lease.clone(), async {
                panic!("task exploded");
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.snapshot().map(|a| a.phase)
                != Some(super::super::RunPhase::CancellationStuck)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn monitor_ignores_completion_after_external_finish() {
        // The run finished through the control plane directly (bypassing the
        // task-slot gate); when the task then exits Ok, the monitor's
        // snapshot is gone and it just reclaims the slot.
        let runtime = Arc::new(SessionRuntime::new(Arc::new(AtomicBool::new(false))));
        let lease = runtime.begin(Some("run-a"), None).unwrap();
        let hold = Arc::new(Notify::new());
        let task_hold = hold.clone();
        runtime
            .spawn(lease.clone(), async move {
                task_hold.notified().await;
            })
            .unwrap();
        assert!(runtime.begin_finalizing(&lease));
        assert!(runtime.control.finish(&lease));
        hold.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.owns_task(&lease) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(runtime.snapshot().is_none());
    }
}
