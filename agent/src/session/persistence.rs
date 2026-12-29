use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Weak,
    },
    time::Duration,
};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;

use super::{Manager, Session, SessionEntry, ENTRY_TYPE_SESSION_INFO};

const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_QUEUE_CAPACITY: usize = 256;

enum PersistenceCommand {
    Append(Vec<SessionEntry>),
    AppendStream(super::content::stream_entry::StreamEntry),
    UpdateInfo {
        fields: serde_json::Map<String, serde_json::Value>,
        ack: mpsc::SyncSender<std::result::Result<(), String>>,
    },
    RewriteRun {
        session: Session,
        persistent: Option<crate::persistent::TerminalWrite>,
        ack: mpsc::SyncSender<std::result::Result<(), String>>,
    },
    /// Append the run's terminal entries (run_terminal marker + refreshed
    /// session_info) as an explicit durability boundary. Ordered after every
    /// mid-run append, so it observes any earlier append failure via last_error
    /// and refuses to commit an incomplete run.
    CommitRun {
        entries: Vec<SessionEntry>,
        persistent: Option<crate::persistent::TerminalWrite>,
        ack: mpsc::SyncSender<std::result::Result<(), String>>,
    },
    CommitCompaction {
        key: String,
        input: String,
        entry: Option<Box<SessionEntry>>,
        receipt: serde_json::Value,
        ack: mpsc::SyncSender<std::result::Result<(), String>>,
    },
    Recover {
        entries: Vec<SessionEntry>,
        ack: mpsc::SyncSender<std::result::Result<(), String>>,
    },
    Barrier(mpsc::SyncSender<std::result::Result<(), String>>),
    /// Test-only crash injection: the worker drops its receiver (marking the
    /// slotted sender disconnected), releases the barrier, and returns — a
    /// deterministic thread crash observable by senders.
    #[cfg(test)]
    Die(std::sync::Arc<std::sync::Barrier>),
    /// Test-only gate: the worker blocks inside `execute` until the test
    /// releases the barrier, making queue-fill and drop-during-execute races
    /// deterministic.
    #[cfg(test)]
    Hold(std::sync::Arc<std::sync::Barrier>),
}

struct WorkerSlot {
    generation: u64,
    sender: mpsc::SyncSender<PersistenceCommand>,
}

struct PersistenceInner {
    manager: Arc<Manager>,
    session_id: String,
    worker: Mutex<Option<WorkerSlot>>,
    next_generation: AtomicU64,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    closed: std::sync::atomic::AtomicBool,
    last_error: Mutex<Option<String>>,
    idle_timeout: Duration,
    // Failure-injection flags are compiled into every build (always false in
    // production: their setters are `cfg(test)`-only) so the injection checks
    // below stay single-line instead of splitting into `cfg(test)` /
    // `cfg(not(test))` pairs whose production half is uncoverable.
    fail_next_rewrite: std::sync::atomic::AtomicBool,
    fail_next_commit: std::sync::atomic::AtomicBool,
    fail_next_close: std::sync::atomic::AtomicBool,
    /// Fails the next session-info metadata write. The three above are consumed
    /// by whole-command boundaries (a snapshot rewrite, a run commit, a close);
    /// this one exists because a *field* update is the only write that happens
    /// between a committed checkpoint and the event that reports it.
    fail_next_info: std::sync::atomic::AtomicBool,
    /// Test-only: makes the next run-terminal commit report a cancelled join
    /// instead of awaiting it. A `spawn_blocking` task only joins with a
    /// cancellation when its runtime shuts down, which no test can arrange while
    /// it still has to assert on what the run does next.
    cancel_next_commit: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    panic_next_commit: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    dead_spawns: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    close_on_retry: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    drain_on_timeout: std::sync::atomic::AtomicBool,
    /// Test-only observability: number of idle-timeout cycles the worker has
    /// completed, so tests can await the timeout path deterministically
    /// instead of racing a wall-clock sleep against a starved worker thread.
    #[cfg(test)]
    timeout_cycles: std::sync::atomic::AtomicUsize,
}

/// Ordered, lazily-started persistence queue for one session.
///
/// The worker exits after an idle period and is recreated on demand, so merely
/// hydrating historical sessions does not permanently allocate one thread per
/// session. All run-time appends, metadata updates, barriers, and final
/// rewrites for a live session share this ordering point.
#[derive(Clone)]
pub struct SessionPersistence {
    inner: Arc<PersistenceInner>,
}

impl SessionPersistence {
    pub fn new(manager: Arc<Manager>, session_id: String) -> Self {
        Self::with_idle_timeout(manager, session_id, DEFAULT_IDLE_TIMEOUT)
    }

    fn with_idle_timeout(
        manager: Arc<Manager>,
        session_id: String,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(PersistenceInner {
                manager,
                session_id,
                worker: Mutex::new(None),
                next_generation: AtomicU64::new(0),
                threads: Mutex::new(Vec::new()),
                closed: std::sync::atomic::AtomicBool::new(false),
                last_error: Mutex::new(None),
                idle_timeout,
                fail_next_rewrite: std::sync::atomic::AtomicBool::new(false),
                fail_next_commit: std::sync::atomic::AtomicBool::new(false),
                fail_next_close: std::sync::atomic::AtomicBool::new(false),
                fail_next_info: std::sync::atomic::AtomicBool::new(false),
                cancel_next_commit: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                panic_next_commit: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                dead_spawns: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                close_on_retry: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                drain_on_timeout: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                timeout_cycles: std::sync::atomic::AtomicUsize::new(0),
            }),
        }
    }

    /// Queue an append without blocking the model/tool future on filesystem
    /// locking or flush. The bounded queue reports overload explicitly instead
    /// of allowing an unhealthy disk to grow process memory without limit. A
    /// later rewrite/barrier observes accepted appends in FIFO order.
    pub fn append(&self, entries: Vec<SessionEntry>) -> Result<()> {
        self.try_send(PersistenceCommand::Append(entries))
    }

    pub(crate) fn append_stream(
        &self,
        entry: super::content::stream_entry::StreamEntry,
    ) -> Result<()> {
        self.try_send(PersistenceCommand::AppendStream(entry))
    }

    /// Persist a session-info field in queue order.
    pub fn update_info(&self, key: &str, value: serde_json::Value) -> Result<()> {
        self.update_info_fields([(key.to_owned(), value)].into_iter().collect())
    }

    /// Persist related metadata fields atomically, in queue order.
    pub(crate) fn update_info_fields(
        &self,
        fields: serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::UpdateInfo {
            fields,
            ack: ack_tx,
        })?;
        receive_ack(ack_rx)
    }

    /// Rewrite the completed in-memory run snapshot after every earlier append
    /// or metadata update. The worker merges the latest on-disk session-info
    /// fields so a config change made during the run cannot be overwritten by
    /// the run-start snapshot.
    pub fn rewrite_run_snapshot(&self, session: Session) -> Result<()> {
        self.rewrite_run_snapshot_with_persistent(session, None)
    }

    pub(crate) fn rewrite_run_snapshot_with_persistent(
        &self,
        session: Session,
        persistent: Option<crate::persistent::TerminalWrite>,
    ) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::RewriteRun {
            session,
            persistent,
            ack: ack_tx,
        })?;
        receive_ack(ack_rx)
    }

    pub fn barrier(&self) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::Barrier(ack_tx))?;
        receive_ack(ack_rx)
    }

    /// Append the run's terminal entries as this run's explicit durability
    /// boundary. Because the queue is FIFO, this runs after every mid-run
    /// append; a successful return means the whole run (user/assistant/tool +
    /// terminal marker + refreshed session_info) is durably on disk. Returns an
    /// error if any earlier append failed. Legacy callers may heal a snapshot;
    /// canonical callers preserve the committed prefix and report the failure.
    pub fn commit_run(&self, entries: Vec<SessionEntry>) -> Result<()> {
        self.commit_run_with_persistent(entries, None)
    }

    pub(crate) fn commit_run_with_persistent(
        &self,
        entries: Vec<SessionEntry>,
        persistent: Option<crate::persistent::TerminalWrite>,
    ) -> Result<()> {
        #[cfg(test)]
        if self.inner.panic_next_commit.swap(false, Ordering::AcqRel) {
            panic!("injected persistence commit panic");
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::CommitRun {
            entries,
            persistent,
            ack: ack_tx,
        })?;
        receive_ack(ack_rx)
    }

    /// Commit a context checkpoint in FIFO order after all message appends.
    /// Reuses the same fsync boundary as a run commit, but carries no terminal
    /// marker; a prior append failure therefore prevents a checkpoint from
    /// claiming coverage over journal data that is not durable.
    pub fn commit_checkpoint(&self, entry: SessionEntry) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::CommitRun {
            entries: vec![entry],
            persistent: None,
            ack: ack_tx,
        })?;
        receive_ack(ack_rx)
    }

    /// Atomically persist a checkpoint (if any) and its idempotency receipt.
    pub(crate) fn commit_compaction(
        &self,
        key: String,
        input: String,
        entry: Option<SessionEntry>,
        receipt: serde_json::Value,
    ) -> Result<()> {
        let (ack, receiver) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::CommitCompaction {
            key,
            input,
            entry: entry.map(Box::new),
            receipt,
            ack,
        })?;
        receive_ack(receiver)
    }

    /// Clear any recorded append error. Called at run start so the run-end
    /// commit decision (append-only commit vs healing rewrite) reflects only the
    /// current run's append health, not a stale error from an earlier run.
    pub fn reset_error(&self) {
        *self.inner.last_error.lock() = None;
    }

    pub fn last_error(&self) -> Option<String> {
        self.inner.last_error.lock().clone()
    }

    /// Operator-triggered recovery boundary. Unlike CommitRun, this is allowed
    /// to supersede a prior writer error and records a conservative terminal
    /// outcome before the scheduler is released.
    pub fn recover_with_entries(&self, entries: Vec<SessionEntry>) -> Result<()> {
        let (ack, receiver) = mpsc::sync_channel(1);
        self.send_boundary(PersistenceCommand::Recover { entries, ack })?;
        receive_ack(receiver)
    }

    /// Stop accepting persistence work and wait until every command accepted
    /// before this boundary has released its file handle. Deletion uses this
    /// before removing the transcript so a late writer cannot recreate it and
    /// Windows never has to unlink an open file. Prior write errors do not
    /// block close: deletion remains an allowed recovery operation while the
    /// session is persistence-degraded.
    pub fn close(&self) -> Result<()> {
        if self.inner.fail_next_close.swap(false, Ordering::AcqRel) {
            return Err(anyhow!(
                "session persistence worker stopped before close boundary"
            ));
        }
        let worker = {
            let worker = self.inner.worker.lock();
            if self.inner.closed.swap(true, Ordering::AcqRel) {
                return Ok(());
            }
            worker
                .as_ref()
                .map(|slot| (slot.generation, slot.sender.clone()))
        };
        let Some((generation, sender)) = worker else {
            return self.join_workers();
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if sender.send(PersistenceCommand::Barrier(ack_tx)).is_err() {
            clear_worker_generation(&mut self.inner.worker.lock(), generation);
            drop(sender);
            return self.join_workers();
        }
        let _prior_result = ack_rx
            .recv()
            .map_err(|_| anyhow!("session persistence worker stopped before close boundary"))?;
        clear_worker_generation(&mut self.inner.worker.lock(), generation);
        drop(sender);
        self.join_workers()
    }

    fn join_workers(&self) -> Result<()> {
        let threads = std::mem::take(&mut *self.inner.threads.lock());
        for thread in threads {
            thread
                .join()
                .map_err(|_| anyhow!("session persistence worker panicked"))?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn fail_next_rewrite(&self) {
        self.inner.fail_next_rewrite.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_commit(&self) {
        self.inner.fail_next_commit.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_info(&self) {
        self.inner.fail_next_info.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_close(&self) {
        self.inner.fail_next_close.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn panic_next_commit(&self) {
        self.inner.panic_next_commit.store(true, Ordering::Release);
    }

    /// Test-only: report the next run-terminal commit as cancelled by its
    /// runtime, without writing it.
    #[cfg(test)]
    pub(crate) fn cancel_next_commit(&self) {
        self.inner.cancel_next_commit.store(true, Ordering::Release);
    }

    /// Consumes [`Self::cancel_next_commit`]; always false in production.
    pub(crate) fn take_cancelled_commit(&self) -> bool {
        self.inner.cancel_next_commit.swap(false, Ordering::AcqRel)
    }

    /// Test-only crash injection: ensure a worker exists, then order it to
    /// drop its receiver (disconnecting the slotted sender) and exit. The
    /// barrier releases only after the channel is disconnected, so callers
    /// observe a deterministic crashed-worker state.
    #[cfg(test)]
    pub(crate) fn kill_worker_for_test(&self) {
        let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
        self.try_send(PersistenceCommand::Die(gate.clone()))
            .expect("die command is accepted while open");
        gate.wait(); // worker is inside execute
        gate.wait(); // worker has dropped its receiver: channel is dead
    }

    /// Test-only: the next `n` worker spawns produce a sender whose receiver
    /// is already dropped, so sends fail with `Disconnected` immediately.
    #[cfg(test)]
    pub(crate) fn fail_spawns_for_test(&self, n: usize) {
        self.inner.dead_spawns.store(n, Ordering::Release);
    }

    /// Test-only: simulate `close()` racing a `try_send` retry — the closed
    /// flag flips after the first send attempt fails.
    #[cfg(test)]
    pub(crate) fn close_on_retry_for_test(&self) {
        self.inner.close_on_retry.store(true, Ordering::Release);
    }

    /// Test-only gate command: blocks the worker inside `execute` until the
    /// caller releases it (the barrier is waited on twice — "arrived" and
    /// "release"), making queue-fill and drop-during-execute deterministic.
    #[cfg(test)]
    pub(crate) fn hold_worker_for_test(&self) -> std::sync::Arc<std::sync::Barrier> {
        let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
        self.try_send(PersistenceCommand::Hold(gate.clone()))
            .expect("hold command is accepted while open");
        gate
    }

    /// Test-only: the timing-out worker finds a queued append between the
    /// timeout and the worker lock, exercising the retirement drain handoff.
    #[cfg(test)]
    pub(crate) fn drain_on_timeout_for_test(&self) {
        self.inner.drain_on_timeout.store(true, Ordering::Release);
    }

    /// Test-only: idle-timeout cycles completed by the worker so far.
    #[cfg(test)]
    pub(crate) fn timeout_cycles_for_test(&self) -> usize {
        self.inner.timeout_cycles.load(Ordering::Acquire)
    }

    /// Test-only: replace the worker slot with a foreign generation so a
    /// timing-out worker observes the "slot stolen" guard's negative path.
    #[cfg(test)]
    pub(crate) fn steal_worker_slot_for_test(&self) {
        let (sender, receiver) = mpsc::sync_channel::<PersistenceCommand>(1);
        // Leak the receiver so the dummy channel stays connected for the
        // remainder of the test process.
        std::mem::forget(receiver);
        let old = self.inner.worker.lock().replace(WorkerSlot {
            generation: u64::MAX,
            sender,
        });
        // Keep the evicted worker's sender alive: a dropped sender would end
        // its recv_timeout as Disconnected, exiting the worker BEFORE the
        // foreign-generation guard is evaluated. The only caller steals right
        // after a barrier, so a worker always exists (expect, not if-let: a
        // lone if-let closing brace collects a phantom zero-count region).
        let old = old.expect("steal_worker_slot_for_test requires a live worker");
        std::mem::forget(old.sender);
    }

    fn try_send(&self, mut command: PersistenceCommand) -> Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(anyhow!("session persistence is closed"));
        }
        for _attempt in 0..2 {
            #[cfg(test)]
            if _attempt > 0 && self.inner.close_on_retry.swap(false, Ordering::AcqRel) {
                // Test-only race simulation: close() lands between retries.
                self.inner.closed.store(true, Ordering::Release);
            }
            let mut worker = self.inner.worker.lock();
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(anyhow!("session persistence is closed"));
            }
            let (generation, sender) = self.ensure_worker_locked(&mut worker)?;
            match sender.try_send(command) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(_)) => {
                    let error = format!(
                        "session persistence queue is overloaded (capacity {COMMAND_QUEUE_CAPACITY})"
                    );
                    tracing::error!(session_id = %self.inner.session_id, "{error}");
                    *self.inner.last_error.lock() = Some(error.clone());
                    return Err(anyhow!(error));
                }
                Err(mpsc::TrySendError::Disconnected(returned)) => {
                    command = returned;
                    clear_worker_generation(&mut worker, generation);
                }
            }
        }
        let error = "session persistence worker is unavailable".to_string();
        *self.inner.last_error.lock() = Some(error.clone());
        Err(anyhow!(error))
    }

    /// Durability boundaries may wait behind already accepted appends. These
    /// calls run from blocking RPC/finalization contexts, never a Tokio worker.
    fn send_boundary(&self, mut command: PersistenceCommand) -> Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(anyhow!("session persistence is closed"));
        }
        for _attempt in 0..2 {
            #[cfg(test)]
            if _attempt > 0 && self.inner.close_on_retry.swap(false, Ordering::AcqRel) {
                // Test-only race simulation: close() lands between retries.
                self.inner.closed.store(true, Ordering::Release);
            }
            let mut worker = self.inner.worker.lock();
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(anyhow!("session persistence is closed"));
            }
            let (generation, sender) = self.ensure_worker_locked(&mut worker)?;
            match sender.send(command) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    command = error.0;
                    clear_worker_generation(&mut worker, generation);
                }
            }
        }
        Err(anyhow!("session persistence worker is unavailable"))
    }

    fn ensure_worker_locked(
        &self,
        worker: &mut Option<WorkerSlot>,
    ) -> Result<(u64, mpsc::SyncSender<PersistenceCommand>)> {
        if let Some(slot) = worker.as_ref() {
            return Ok((slot.generation, slot.sender.clone()));
        }
        #[cfg(test)]
        if self.inner.dead_spawns.load(Ordering::Acquire) > 0 {
            // Test-only spawn failure: hand back a sender whose receiver is
            // already gone, so the send path observes `Disconnected`.
            self.inner.dead_spawns.fetch_sub(1, Ordering::AcqRel);
            let generation = self
                .inner
                .next_generation
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            let (sender, receiver) = mpsc::sync_channel::<PersistenceCommand>(1);
            drop(receiver);
            *worker = Some(WorkerSlot {
                generation,
                sender: sender.clone(),
            });
            return Ok((generation, sender));
        }
        let generation = self
            .inner
            .next_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let (sender, receiver) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
        let weak = Arc::downgrade(&self.inner);
        let thread_sender = sender.clone();
        let name = format!("session-writer-{}", self.inner.session_id);
        let thread = std::thread::Builder::new()
            .name(name)
            .spawn(move || run_worker(weak, generation, receiver))
            .map_err(|error| anyhow!("failed to spawn session persistence worker: {error}"))?;
        let mut threads = self.inner.threads.lock();
        threads.retain(|thread| !thread.is_finished());
        threads.push(thread);
        *worker = Some(WorkerSlot {
            generation,
            sender: thread_sender,
        });
        Ok((generation, sender))
    }
}

fn clear_worker_generation(worker: &mut Option<WorkerSlot>, generation: u64) {
    if worker
        .as_ref()
        .is_some_and(|slot| slot.generation == generation)
    {
        *worker = None;
    }
}

fn receive_ack(receiver: mpsc::Receiver<std::result::Result<(), String>>) -> Result<()> {
    receiver
        .recv()
        .map_err(|_| anyhow!("session persistence worker stopped before acknowledgement"))?
        .map_err(anyhow::Error::msg)
}

fn run_worker(
    inner: Weak<PersistenceInner>,
    generation: u64,
    receiver: mpsc::Receiver<PersistenceCommand>,
) {
    loop {
        let Some(state) = inner.upgrade() else {
            return;
        };
        let command =
            match receiver.recv_timeout(state.idle_timeout) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    #[cfg(test)]
                    if state.drain_on_timeout.swap(false, Ordering::AcqRel) {
                        // Test-only handoff simulation: a command lands after the
                        // timeout fired but before the worker lock is acquired.
                        let sender = state.worker.lock().as_ref().map(|slot| slot.sender.clone());
                        if let Some(sender) = sender {
                            let _ = sender.send(PersistenceCommand::Append(vec![
                                SessionEntry::new_user("user", serde_json::json!("drained")),
                            ]));
                        }
                    }
                    let mut worker = state.worker.lock();
                    #[cfg(test)]
                    state.timeout_cycles.fetch_add(1, Ordering::AcqRel);
                    // A sender may have cloned this generation's sender and
                    // queued a command after recv_timeout fired but before we
                    // acquired the worker lock. Drain that handoff while the
                    // lock excludes new senders; otherwise clearing the slot
                    // and dropping the receiver would lose an acknowledged
                    // append at the retirement boundary. The slot we just
                    // matched still holds this generation's sender, so the
                    // channel cannot be disconnected — only Empty is possible.
                    // (bool-match, not an if-block: an if whose then-branch
                    // ends in a diverging match leaves a phantom zero-count
                    // region on its closing brace.)
                    match worker
                        .as_ref()
                        .is_some_and(|slot| slot.generation == generation)
                    {
                        true => match receiver.try_recv() {
                            Ok(command) => {
                                drop(worker);
                                execute(&state, command);
                                continue;
                            }
                            Err(_) => *worker = None,
                        },
                        false => return,
                    }
                    return;
                }
            };
        #[cfg(test)]
        let die_gate = match &command {
            PersistenceCommand::Die(gate) => Some(gate.clone()),
            _ => None,
        };
        execute(&state, command);
        #[cfg(test)]
        if let Some(gate) = die_gate {
            // Crash injection: disconnect the channel before releasing the
            // test so senders deterministically observe a dead worker.
            drop(receiver);
            gate.wait();
            return;
        }
    }
}

fn execute(state: &PersistenceInner, command: PersistenceCommand) {
    let _storage_context = super::database::request::Context::new(
        "session_persistence".into(),
        state.session_id.clone(),
        None,
    )
    .enter();
    match command {
        PersistenceCommand::Recover { entries, ack } => {
            let result = state
                .manager
                .append_entries_synced(&state.session_id, &entries)
                .map_err(|error| error.to_string());
            record_result(state, &result, true);
            let _ = ack.send(result);
        }
        PersistenceCommand::AppendStream(entry) => {
            let result = state
                .manager
                .storage()
                .and_then(|store| store.append_stream_entry(&state.session_id, entry))
                .map_err(|error| error.to_string());
            record_result(state, &result, false);
        }
        PersistenceCommand::Append(entries) => {
            let result = state
                .manager
                .append_entries(&state.session_id, &entries)
                .map_err(|error| error.to_string());
            record_result(state, &result, false);
        }
        PersistenceCommand::UpdateInfo { fields, ack } => {
            // Single-line injection check, as at the boundaries above: `cfg!(test)`
            // short-circuits before the swap in production.
            let injected_failure = cfg!(test) && state.fail_next_info.swap(false, Ordering::AcqRel);
            let result = if injected_failure {
                Err("injected session info failure".to_string())
            } else {
                state
                    .manager
                    .update_session_info_fields(&state.session_id, fields)
                    .map_err(|error| error.to_string())
            };
            // A successful metadata update does not supersede a failed history
            // append, so keep any earlier error observable by barrier/finalize.
            record_result(state, &result, false);
            let _ = ack.send(result);
        }
        PersistenceCommand::RewriteRun {
            mut session,
            persistent,
            ack,
        } => {
            merge_latest_session_info(state, &mut session);
            // Single-line injection check: cfg!(test) short-circuits before
            // the swap in production, where the flag is always false (its
            // setter is cfg(test)-only) — no cfg(not(test)) half to cover.
            let injected_failure =
                cfg!(test) && state.fail_next_rewrite.swap(false, Ordering::AcqRel);
            let result = if injected_failure {
                Err("injected session rewrite failure".to_string())
            } else {
                save_with_retry_persistent(&state.manager, &session, persistent)
                    .map_err(|error| error.to_string())
            };
            // A successful full snapshot contains the complete in-memory run,
            // so it is the one command that resolves earlier append failures.
            record_result(state, &result, true);
            let _ = ack.send(result);
        }
        PersistenceCommand::CommitCompaction {
            key,
            input,
            entry,
            receipt,
            ack,
        } => {
            let prior = state.last_error.lock().clone();
            let result = if let Some(error) = prior {
                Err(format!(
                    "refusing checkpoint after persistence failure: {error}"
                ))
            } else if cfg!(test) && state.fail_next_commit.swap(false, Ordering::AcqRel) {
                Err("injected run commit failure".into())
            } else {
                state
                    .manager
                    .finish_compaction(
                        &state.session_id,
                        &key,
                        &input,
                        entry.map(|entry| *entry),
                        receipt,
                    )
                    .map_err(|e| e.to_string())
            };
            record_result(state, &result, false);
            let _ = ack.send(result);
        }
        PersistenceCommand::CommitRun {
            mut entries,
            persistent,
            ack,
        } => {
            // A prior append failure means the on-disk run is incomplete and a
            // terminal marker cannot heal it. Refuse to commit so the caller
            // falls back to a full rewrite (which does heal). Otherwise append
            // the terminal entries with an fsync durability boundary.
            //
            // Bind the prior error to a local FIRST: matching directly on
            // `state.last_error.lock().clone()` would hold the mutex guard
            // across the whole match, deadlocking against record_result's
            // re-lock below (parking_lot is not re-entrant).
            let prior_error = state.last_error.lock().clone();
            let result = match prior_error {
                Some(error) => Err(format!(
                    "refusing to commit run: an earlier append failed ({error})"
                )),
                None => {
                    let appended = (|| -> Result<()> {
                        let canonical =
                            state.manager.storage()?.storage_format(&state.session_id)?
                                == super::content::FORMAT_VERSION;
                        // Legacy commits merge frozen settings as before.
                        // Canonical commits patch only counters/automatic name
                        // against the current thin metadata in the terminal Tx;
                        // they never load this run's history to merge settings.
                        if !canonical {
                            if let Some(latest_info) = latest_session_info_content(state) {
                                if let Some(target_info) = entries
                                    .iter_mut()
                                    .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
                                    .and_then(|entry| entry.content.as_mut())
                                    .and_then(serde_json::Value::as_object_mut)
                                {
                                    merge_session_info_keys(target_info, &latest_info);
                                }
                            }
                        }
                        if cfg!(test) && state.fail_next_commit.swap(false, Ordering::AcqRel) {
                            return Err(anyhow!("injected run commit failure"));
                        }
                        state.manager.commit_run_entries_synced_with_persistent(
                            &state.session_id,
                            &entries,
                            persistent,
                        )
                    })()
                    .map_err(|error| error.to_string());
                    record_result(state, &appended, false);
                    appended
                }
            };
            let _ = ack.send(result);
        }
        #[cfg(test)]
        PersistenceCommand::Die(gate) => {
            // First rendezvous only; run_worker performs the actual teardown
            // (receiver drop + second rendezvous) after execute returns.
            gate.wait();
        }
        #[cfg(test)]
        PersistenceCommand::Hold(gate) => {
            gate.wait(); // arrived inside execute
            gate.wait(); // released by the test
        }
        PersistenceCommand::Barrier(ack) => {
            let result = match state.last_error.lock().clone() {
                Some(error) => Err(error),
                None => Ok(()),
            };
            let _ = ack.send(result);
        }
    }
}

fn record_result(
    state: &PersistenceInner,
    result: &std::result::Result<(), String>,
    success_supersedes_prior: bool,
) {
    let mut last_error = state.last_error.lock();
    match result {
        Ok(()) if success_supersedes_prior => *last_error = None,
        Ok(()) => {}
        Err(error) => {
            tracing::error!(
                session_id = %state.session_id,
                "Session persistence command failed: {error}"
            );
            *last_error = Some(error.clone());
        }
    }
}

/// Session-info keys that a mid-run `update_info` (rename / model / thinking /
/// cwd / auto-compaction) may change out-of-band. The append-only run commit
/// builds its `session_info` from values frozen at run *start*, so these keys
/// must be re-merged from the authoritative (last) on-disk snapshot or a mid-run
/// change is silently reverted on disk by the commit's stale snapshot.
const SESSION_INFO_MERGE_KEYS: &[&str] = &[
    "model",
    "thinking_level",
    "session_name",
    "cwd",
    "auto_compaction",
    "computer_use_enabled",
    "multi_agent_enabled",
    "append_system_prompt",
    "system_prompt",
];

/// The authoritative (last) `session_info` content currently on disk, if any.
/// Single-writer FIFO ordering guarantees any mid-run `update_info` append that
/// preceded this command is already persisted, so this sees the freshest values.
fn latest_session_info_content(
    state: &PersistenceInner,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let latest = state.manager.load(&state.session_id).ok()?;
    latest
        .entries
        .iter()
        .rev()
        .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
        .and_then(|entry| entry.content.as_ref())
        .and_then(serde_json::Value::as_object)
        .cloned()
}

/// Copy the merge keys from `latest` over `target`, leaving every other field
/// (e.g. token counters, which the run commit refreshes) untouched.
fn merge_session_info_keys(
    target: &mut serde_json::Map<String, serde_json::Value>,
    latest: &serde_json::Map<String, serde_json::Value>,
) {
    for key in SESSION_INFO_MERGE_KEYS {
        if let Some(value) = latest.get(*key) {
            target.insert((*key).to_string(), value.clone());
        }
    }
}

fn merge_latest_session_info(state: &PersistenceInner, target: &mut Session) {
    let Some(latest_info) = latest_session_info_content(state) else {
        return;
    };
    let Some(target_info) = target
        .entries
        .iter_mut()
        .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
        .and_then(|entry| entry.content.as_mut())
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    merge_session_info_keys(target_info, &latest_info);
    target.model = target_info
        .get("model")
        .and_then(|value| value.as_str())
        .unwrap_or(&target.model)
        .to_string();
    target.name = target_info
        .get("session_name")
        .and_then(|value| value.as_str())
        .unwrap_or(&target.name)
        .to_string();
    target.cwd = target_info
        .get("cwd")
        .and_then(|value| value.as_str())
        .unwrap_or(&target.cwd)
        .to_string();
}

/// Base for the save retry backoff (shifted by attempt). Constants carry
/// no executable regions, so the cfg split is coverage-neutral.
#[cfg(not(test))]
const RETRY_BASE_MS: u64 = 200;
#[cfg(test)]
const RETRY_BASE_MS: u64 = 1;

#[cfg(test)]
fn save_with_retry(manager: &Manager, session: &Session) -> Result<()> {
    save_with_retry_persistent(manager, session, None)
}

fn save_with_retry_persistent(
    manager: &Manager,
    session: &Session,
    persistent: Option<crate::persistent::TerminalWrite>,
) -> Result<()> {
    let mut last_error = match manager.save_with_persistent(session, persistent.clone()) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    tracing::error!("Failed to save session (will retry): {last_error:#}");
    for attempt in 1..=5 {
        let wait_ms = RETRY_BASE_MS << attempt;
        std::thread::sleep(Duration::from_millis(wait_ms));
        match manager.save_with_persistent(session, persistent.clone()) {
            Ok(()) => {
                tracing::info!("Session save succeeded on retry {attempt}");
                return Ok(());
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::repair::entry_text_starts_with;

    fn fixture() -> (std::path::PathBuf, Arc<Manager>, Session) {
        let dir = std::env::temp_dir().join(format!(
            "future-session-writer-{}",
            crate::utils::generate_id()
        ));
        let manager = Arc::new(Manager::new(dir.clone()));
        let info = SessionEntry::session_info(
            serde_json::json!({
                "cwd": "/old",
                "model": "old-model",
                "thinking_level": "low",
                "session_name": "old name",
                "auto_compaction": true,
            }),
            "old-model".to_string(),
            "low".to_string(),
        );
        let session = Session::snapshot(
            "session-1".to_string(),
            "/old".to_string(),
            "old-model".to_string(),
            "old name".to_string(),
            String::new(),
            vec![
                info,
                SessionEntry::new_user("user", serde_json::json!("hello")),
            ],
        );
        manager.save(&session).unwrap();
        (dir, manager, session)
    }

    #[test]
    fn a_run_snapshot_for_a_session_nothing_is_stored_for_skips_the_merge() {
        // `rewrite_run_snapshot` first reads the *latest on-disk* session info so a
        // configuration change made during the run is not overwritten by the
        // run-start snapshot. When the store holds nothing for the id — a session
        // whose first snapshot is also its first write — there is nothing to merge
        // and the snapshot is written as it stands. That early return is the arm
        // under test, and the fixture makes the "nothing stored" precondition
        // explicit rather than incidental.
        let dir = std::env::temp_dir().join(format!(
            "future-session-writer-empty-{}",
            crate::utils::generate_id()
        ));
        let manager = Arc::new(Manager::new(dir.clone()));
        assert!(
            manager.load("never-stored").is_err(),
            "the arm needs a store with no entries for this id"
        );
        let persistence = SessionPersistence::new(manager.clone(), "never-stored".into());

        let snapshot = Session::snapshot(
            "never-stored".to_string(),
            "/new".to_string(),
            "new-model".to_string(),
            "fresh name".to_string(),
            String::new(),
            vec![SessionEntry::session_info(
                serde_json::json!({
                    "cwd": "/new",
                    "model": "new-model",
                    "thinking_level": "high",
                    "session_name": "fresh name",
                    "auto_compaction": false,
                }),
                "new-model".to_string(),
                "high".to_string(),
            )],
        );
        persistence.rewrite_run_snapshot(snapshot).unwrap();

        // Written as-is: with nothing on disk, no field of the snapshot could have
        // been replaced by a stored value.
        let stored = manager.load("never-stored").unwrap();
        let info = stored
            .entries
            .iter()
            .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.as_ref())
            .expect("the snapshot's session info");
        assert_eq!(info["model"], serde_json::json!("new-model"));
        assert_eq!(info["session_name"], serde_json::json!("fresh name"));
        assert_eq!(info["auto_compaction"], serde_json::json!(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn usage_fields_are_saved_in_one_ordered_metadata_snapshot() {
        let (_dir, manager, _) = fixture();
        let persistence = SessionPersistence::new(manager.clone(), "session-1".into());
        let assistant = SessionEntry::new_assistant(serde_json::json!("last answer"), vec![]);
        persistence.append(vec![assistant.clone()]).unwrap();
        persistence
            .update_info_fields(serde_json::Map::from_iter([
                ("tokens_in".into(), serde_json::json!(100)),
                ("tokens_out".into(), serde_json::json!(20)),
                ("total_cost".into(), serde_json::json!(0.125)),
            ]))
            .unwrap();
        let loaded = manager.load("session-1").unwrap();
        let snapshots: Vec<_> = loaded
            .entries
            .iter()
            .filter(|e| e.entry_type == ENTRY_TYPE_SESSION_INFO)
            .collect();
        assert_eq!(
            snapshots.len(),
            1,
            "SQLite keeps one current metadata record"
        );
        let info = loaded.get_session_info().unwrap();
        assert_eq!(info["tokens_in"], 100);
        assert_eq!(info["tokens_out"], 20);
        assert_eq!(info["total_cost"], 0.125);
        assert_eq!(info["model"], "old-model");
        assert_eq!(info["session_name"], "old name");
        assert_eq!(loaded.entries.last().unwrap().id, assistant.id);
    }

    #[test]
    fn update_and_run_rewrite_are_fifo_and_preserve_latest_metadata() {
        let (_dir, manager, stale_snapshot) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("partial"),
                vec![],
            )])
            .unwrap();
        persistence
            .update_info("model", serde_json::json!("new-model"))
            .unwrap();

        // Simulate finalization using a run-start snapshot. The writer must not
        // let it roll the newer model selection back.
        persistence.rewrite_run_snapshot(stale_snapshot).unwrap();
        persistence.barrier().unwrap();

        let loaded = manager.load("session-1").unwrap();
        assert_eq!(loaded.model, "new-model");
        let info = loaded
            .entries
            .iter()
            .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.as_ref())
            .unwrap();
        assert_eq!(info["model"], "new-model");
    }

    #[test]
    fn idle_worker_retires_and_restarts_without_losing_order() {
        let (_dir, manager, _) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_millis(20),
        );
        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("first"),
                vec![],
            )])
            .unwrap();
        persistence.barrier().unwrap();
        // CI may delay scheduling the worker beyond its idle timeout. Observe
        // retirement itself before appending again so this tests a restart,
        // rather than assuming a fixed sleep guarantees the worker has exited.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while persistence.inner.worker.lock().is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            persistence.inner.worker.lock().is_none(),
            "worker never retired"
        );

        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("second"),
                vec![],
            )])
            .unwrap();
        persistence.barrier().unwrap();
        let loaded = manager.load("session-1").unwrap();
        let assistant_count = loaded
            .entries
            .iter()
            .filter(|entry| entry.entry_type == super::super::ENTRY_TYPE_ASSISTANT)
            .count();
        assert_eq!(assistant_count, 2);
    }

    #[test]
    fn close_drains_prior_writes_and_rejects_late_recreation() {
        let (_dir, manager, _) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("before close"),
                vec![],
            )])
            .unwrap();

        persistence.close().unwrap();
        let loaded = manager.load("session-1").unwrap();
        assert!(loaded
            .entries
            .iter()
            .any(|entry| entry_text_starts_with(entry, "before close")));

        manager.delete("session-1").unwrap();
        assert!(persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("after close"),
                vec![],
            )])
            .is_err());
        assert!(!manager.contains("session-1").unwrap());
    }

    #[test]
    fn metadata_success_does_not_hide_an_earlier_append_failure() {
        let (dir, manager, session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        manager.test_execute(
            "CREATE TEMP TRIGGER reject_append BEFORE INSERT ON entries
             BEGIN SELECT RAISE(ABORT,'injected append failure'); END;",
        );

        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("not persisted"),
                vec![],
            )])
            .unwrap();
        assert!(persistence.barrier().is_err());

        manager.test_execute("DROP TRIGGER reject_append");
        manager.save(&session).unwrap();
        persistence
            .update_info("session_name", serde_json::json!("renamed"))
            .unwrap();
        assert!(
            persistence.barrier().is_err(),
            "a metadata write cannot supersede a lost history append"
        );

        persistence.rewrite_run_snapshot(session).unwrap();
        persistence.barrier().unwrap();

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn idle_retirement_never_acknowledges_a_lost_command() {
        let (dir, manager, _) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_millis(1),
        );

        for index in 0..100 {
            std::thread::sleep(Duration::from_millis(1));
            persistence
                .append(vec![SessionEntry::new_assistant(
                    serde_json::json!(format!("entry-{index}")),
                    vec![],
                )])
                .unwrap();
            persistence.barrier().unwrap();
        }

        let loaded = manager.load("session-1").unwrap();
        let assistant_count = loaded
            .entries
            .iter()
            .filter(|entry| entry.entry_type == super::super::ENTRY_TYPE_ASSISTANT)
            .count();
        assert_eq!(assistant_count, 100);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_run_appends_terminal_marker_durably() {
        let (_dir, manager, _) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        let terminal = SessionEntry::run_terminal(
            "run-commit",
            super::super::RUN_STATE_COMPLETED,
            9,
            100,
            None,
        );
        persistence.commit_run(vec![terminal]).unwrap();

        let loaded = manager.load("session-1").unwrap();
        let terminal_entry = loaded
            .entries
            .iter()
            .find(|e| e.entry_type == super::super::ENTRY_TYPE_RUN_TERMINAL)
            .expect("terminal marker must be persisted");
        assert_eq!(
            terminal_entry.content.as_ref().unwrap()["run_id"],
            "run-commit"
        );
    }

    #[test]
    fn commit_run_refuses_after_an_earlier_append_failure() {
        let (dir, manager, session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        // Reject the next append at the SQLite boundary; the queued append
        // records the error, which barrier surfaces. Do not tombstone the session.
        manager.test_execute(
            "CREATE TEMP TRIGGER reject_append BEFORE INSERT ON entries
             BEGIN SELECT RAISE(ABORT,'injected append failure'); END;",
        );
        persistence
            .append(vec![SessionEntry::new_assistant(
                serde_json::json!("lost"),
                vec![],
            )])
            .unwrap();
        assert!(persistence.barrier().is_err());

        // Restore writable storage: even though a write would now succeed, commit_run
        // must still refuse because an earlier append in this run was lost (the
        // on-disk run is incomplete; the caller heals via a full rewrite).
        manager.test_execute("DROP TRIGGER reject_append");
        manager.save(&session).unwrap();
        let terminal = SessionEntry::run_terminal(
            "run-commit",
            super::super::RUN_STATE_COMPLETED,
            9,
            100,
            None,
        );
        assert!(
            persistence.commit_run(vec![terminal]).is_err(),
            "commit must refuse when an earlier append failed"
        );
        // No terminal marker was written by the refused commit.
        let loaded = manager.load("session-1").unwrap();
        assert!(!loaded
            .entries
            .iter()
            .any(|e| e.entry_type == super::super::ENTRY_TYPE_RUN_TERMINAL));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_run_preserves_mid_run_metadata_over_stale_snapshot() {
        let (dir, manager, _) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(1),
        );
        // Mid-run the user changes model + name; update_info persists the new
        // values ahead of the run commit (single-writer FIFO ordering).
        persistence
            .update_info("model", serde_json::json!("mid-run-model"))
            .unwrap();
        persistence
            .update_info("session_name", serde_json::json!("Renamed Mid-Run"))
            .unwrap();

        // The run commit carries a session_info frozen at run START (stale model
        // + name) alongside fresh token fields, plus the terminal marker.
        let stale_info = SessionEntry::session_info(
            serde_json::json!({
                "cwd": "/old",
                "model": "old-model",
                "thinking_level": "low",
                "session_name": "old name",
                "auto_compaction": true,
                "tokens_in": 999,
                "tokens_out": 888,
            }),
            "old-model".to_string(),
            "low".to_string(),
        );
        let terminal =
            SessionEntry::run_terminal("run-merge", super::super::RUN_STATE_COMPLETED, 7, 50, None);
        persistence.commit_run(vec![stale_info, terminal]).unwrap();

        let loaded = manager.load("session-1").unwrap();
        // The authoritative (last) session_info must carry the mid-run values,
        // not the stale run-start snapshot — while keeping the commit's own
        // token fields (the merge only touches the metadata keys).
        let last_info = loaded
            .entries
            .iter()
            .rev()
            .find(|e| e.entry_type == ENTRY_TYPE_SESSION_INFO)
            .and_then(|e| e.content.as_ref())
            .expect("a session_info entry");
        assert_eq!(last_info["model"], "mid-run-model");
        assert_eq!(last_info["session_name"], "Renamed Mid-Run");
        assert_eq!(
            last_info["tokens_out"], 888,
            "token fields from the commit must survive the merge"
        );
        // The terminal marker remains the final durable record.
        assert_eq!(
            loaded.entries.last().unwrap().entry_type,
            super::super::ENTRY_TYPE_RUN_TERMINAL
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    // ─── coverage batch: closed/boundary arms ──────────────────────────────

    #[test]
    fn operations_fail_after_close() {
        let (_dir, _manager, _session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            _manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(60),
        );
        persistence.close().unwrap();
        // Double close is a no-op.
        persistence.close().unwrap();
        let terminal =
            SessionEntry::run_terminal("run-x", super::super::RUN_STATE_COMPLETED, 0, 0, None);
        assert!(persistence.commit_run(vec![terminal]).is_err());
        assert!(persistence
            .recover_with_entries(vec![SessionEntry::new_user("user", serde_json::json!("x"))])
            .is_err());
        assert!(persistence
            .append(vec![SessionEntry::new_user("user", serde_json::json!("x"))])
            .is_err());
        assert!(persistence.barrier().is_err());
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn rewrite_failure_is_injectable() {
        let (_dir, manager, _session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(60),
        );
        persistence.fail_next_rewrite();
        let snapshot = Session::snapshot(
            "session-1".to_string(),
            "/old".to_string(),
            "old-model".to_string(),
            "old name".to_string(),
            String::new(),
            vec![SessionEntry::new_user("user", serde_json::json!("hi"))],
        );
        let error = persistence.rewrite_run_snapshot(snapshot).unwrap_err();
        assert!(error.to_string().contains("injected"));
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn commit_failure_is_injectable() {
        let (_dir, manager, _session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_secs(60),
        );
        persistence.fail_next_commit();
        let terminal =
            SessionEntry::run_terminal("run-x", super::super::RUN_STATE_COMPLETED, 0, 0, None);
        assert!(persistence.commit_run(vec![terminal]).is_err());
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(_dir);
    }

    fn test_persistence(manager: Arc<Manager>) -> SessionPersistence {
        SessionPersistence::with_idle_timeout(
            manager,
            "session-1".to_string(),
            Duration::from_secs(60),
        )
    }

    #[test]
    fn boundary_after_close_is_rejected() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager);
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )])
            .unwrap();
        persistence.close().unwrap();
        let error = persistence.barrier().unwrap_err();
        assert!(error.to_string().contains("closed"));
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn killed_worker_send_retries_and_recovers() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager);
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("warmup"),
            )])
            .unwrap();
        persistence.barrier().unwrap();
        persistence.kill_worker_for_test();
        // try_send: first attempt hits Disconnected, retry spawns a worker.
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("after crash"),
            )])
            .unwrap();
        persistence.kill_worker_for_test();
        // send_boundary: same Disconnected → clear → respawn path.
        persistence.barrier().unwrap();
        let loaded = persistence.inner.manager.load("session-1").unwrap();
        assert!(loaded
            .entries
            .iter()
            .any(|entry| entry_text_starts_with(entry, "after crash")));
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn close_with_dead_worker_clears_slot_and_succeeds() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager);
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("warmup"),
            )])
            .unwrap();
        persistence.kill_worker_for_test();
        // The barrier send to the dead worker fails; close still succeeds.
        persistence.close().unwrap();
        assert!(persistence.inner.worker.lock().is_none());
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn dead_spawns_exhaust_send_retries() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager);
        persistence.fail_spawns_for_test(2);
        let error = persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )])
            .unwrap_err();
        assert!(error.to_string().contains("worker is unavailable"));
        persistence.fail_spawns_for_test(2);
        let error = persistence.barrier().unwrap_err();
        assert!(error.to_string().contains("worker is unavailable"));
        // The writer recovers once spawns are healthy again.
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("later"),
            )])
            .unwrap();
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn close_racing_send_retry_rejects_with_closed() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager.clone());
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("warmup"),
            )])
            .unwrap();
        persistence.kill_worker_for_test();
        persistence.close_on_retry_for_test();
        let error = persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )])
            .unwrap_err();
        assert!(error.to_string().contains("closed"));
        // Same race through the boundary path (fresh writer: the first race
        // simulation closed the previous one).
        let persistence = test_persistence(manager.clone());
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("warmup"),
            )])
            .unwrap();
        persistence.kill_worker_for_test();
        persistence.close_on_retry_for_test();
        let error = persistence.barrier().unwrap_err();
        assert!(error.to_string().contains("closed"));
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn recovery_is_ordered_after_already_accepted_appends() {
        let (dir, manager, _) = fixture();
        let persistence = test_persistence(manager.clone());
        let gate = persistence.hold_worker_for_test();
        gate.wait();
        let first = SessionEntry::new_user("user", serde_json::json!("accepted before recovery"));
        let last = SessionEntry::run_terminal("run-recovered", "error", 0, 0, Some("recovered"));
        let first_id = first.id.clone();
        let last_id = last.id.clone();
        persistence.append(vec![first]).unwrap();
        let recover = persistence.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            tx.send(recover.recover_with_entries(vec![last])).unwrap();
        });
        let premature = rx.recv_timeout(Duration::from_millis(100));
        gate.wait(); // always release before assertions, including a regression failure
        if premature.is_err() {
            // The assertion is the order of the two entries, not this wait: the
            // recovery job must merely finish. Five seconds was a budget for a
            // two-entry commit, and it is not one on a loaded machine — every
            // writer commits with `synchronous = FULL`, so a suite running 32
            // databases at once can spend longer than that in fsync alone
            // (measured 2026-10-29: red at 32 threads, green at 8, `Timeout` at
            // this line). Bound it, but bound it above a scheduling accident.
            rx.recv_timeout(Duration::from_secs(60)).unwrap().unwrap();
        }
        worker.join().unwrap();
        persistence.barrier().unwrap();
        let entries = manager.load("session-1").unwrap().entries;
        let a = entries.iter().position(|e| e.id == first_id).unwrap();
        let b = entries.iter().position(|e| e.id == last_id).unwrap();
        assert!(a < b, "recovery terminal must follow every accepted append");
        persistence.close().unwrap();
        // Release the SQLite store before deleting: on Windows an open
        // database file keeps its directory undeletable.
        drop(persistence);
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queue_overload_is_reported_and_recovers() {
        let (_dir, manager, _session) = fixture();
        let persistence = test_persistence(manager);
        let gate = persistence.hold_worker_for_test();
        gate.wait(); // worker is blocked inside execute
        for _ in 0..COMMAND_QUEUE_CAPACITY {
            persistence
                .append(vec![SessionEntry::new_user(
                    "user",
                    serde_json::json!("filler"),
                )])
                .unwrap();
        }
        let error = persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("overflow"),
            )])
            .unwrap_err();
        assert!(error.to_string().contains("overloaded"));
        assert!(persistence
            .last_error()
            .is_some_and(|e| e.contains("overloaded")));
        gate.wait(); // release the worker to drain the queue
        persistence.reset_error();
        persistence.barrier().unwrap();
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn writer_drop_during_execute_stops_worker() {
        let (_dir, manager, session) = fixture();
        let persistence = test_persistence(manager.clone());
        let gate = persistence.hold_worker_for_test();
        gate.wait(); // worker is blocked inside execute
        drop(persistence); // last strong ref while the worker is mid-command
        gate.wait(); // release: the loop-top upgrade now fails and the worker exits
        std::thread::sleep(Duration::from_millis(100));
        // Dropping the writer mid-command must neither hang the process nor
        // leave the session unusable through the manager's own path.
        manager.save(&session).unwrap();
        let reloaded = manager.load(&session.id).unwrap();
        assert_eq!(reloaded.entries.len(), session.entries.len());
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn stolen_worker_slot_is_not_retired_by_foreign_worker() {
        let (_dir, manager, _session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager,
            "session-1".to_string(),
            // Generous idle timeout: the steal must land before the worker's
            // timeout fires, even under instrumented (slow) test runs.
            Duration::from_millis(500),
        );
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )])
            .unwrap();
        persistence.barrier().unwrap();
        persistence.steal_worker_slot_for_test();
        // The timing-out worker sees a foreign generation in the slot and
        // leaves it alone (negative guard path), then exits. Await the actual
        // timeout cycle: under instrumented full-suite load the worker thread
        // can be starved past any fixed wall-clock margin.
        for _ in 0..1000 {
            if persistence.timeout_cycles_for_test() >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            persistence.timeout_cycles_for_test() >= 1,
            "worker never cycled"
        );
        let slot = persistence.inner.worker.lock();
        assert_eq!(slot.as_ref().map(|s| s.generation), Some(u64::MAX));
        drop(slot);
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn save_retry_succeeds_after_transient_failures() {
        let (_dir, manager, session) = fixture();
        manager
            .fail_saves_remaining
            .store(2, std::sync::atomic::Ordering::Release);
        save_with_retry(&manager, &session).unwrap();
        assert_eq!(
            manager
                .fail_saves_remaining
                .load(std::sync::atomic::Ordering::Acquire),
            0,
            "both injected failures were consumed by the retries"
        );
        assert_eq!(
            manager.load(&session.id).unwrap().entries.len(),
            session.entries.len(),
            "the retry persisted the whole session"
        );
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn save_retry_exhausts_attempts() {
        let (_dir, manager, session) = fixture();
        manager
            .fail_saves_remaining
            .store(10, std::sync::atomic::Ordering::Release);
        let error = save_with_retry(&manager, &session).unwrap_err();
        assert!(error.to_string().contains("injected session save failure"));
        let _ = std::fs::remove_dir_all(_dir);
    }

    #[test]
    fn timeout_drain_handoff_executes_queued_command() {
        let (dir, manager, _session) = fixture();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-1".to_string(),
            Duration::from_millis(20),
        );
        // Arm before starting the worker: it may retire before the test thread
        // resumes after barrier(), especially under full-suite load.
        persistence.drain_on_timeout_for_test();
        persistence
            .append(vec![SessionEntry::new_user(
                "user",
                serde_json::json!("hi"),
            )])
            .unwrap();
        // Arm the handoff BEFORE the worker can observe an idle timeout. The
        // worker re-enters recv_timeout(20 ms) as soon as the barrier ack is
        // sent; arming after `barrier()` races that timeout, and a starved test
        // thread loses the race: the worker retires with an empty handoff and
        // the drained append never happens.
        persistence.drain_on_timeout_for_test();
        persistence.barrier().unwrap();
        // The next idle timeout finds the injected append in the drain window,
        // executes it, and only then retires. Wait for that state, not a fixed
        // wall-clock margin that can expire while CI has starved the worker.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while persistence.inner.worker.lock().is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            persistence.inner.worker.lock().is_none(),
            "worker never retired"
        );
        let loaded = manager.load("session-1").unwrap();
        assert!(loaded
            .entries
            .iter()
            .any(|entry| entry_text_starts_with(entry, "drained")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_without_prior_session_info_skips_merge() {
        let dir = std::env::temp_dir().join(format!(
            "future-session-writer-{}",
            crate::utils::generate_id()
        ));
        let manager = Arc::new(Manager::new(dir.clone()));
        // Session file exists but carries no session_info entry, so
        // latest_session_info_content returns None and the merge is skipped.
        let session = Session::snapshot(
            "brand-new".to_string(),
            "/old".to_string(),
            "old-model".to_string(),
            "name".to_string(),
            String::new(),
            vec![SessionEntry::new_user("user", serde_json::json!("hi"))],
        );
        manager.save(&session).unwrap();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "brand-new".to_string(),
            Duration::from_secs(60),
        );
        let terminal =
            SessionEntry::run_terminal("run-x", super::super::RUN_STATE_COMPLETED, 0, 0, None);
        persistence.commit_run(vec![terminal]).unwrap();
        persistence.close().unwrap();
        let loaded = manager.load("brand-new").unwrap();
        assert!(
            loaded
                .entries
                .iter()
                .any(|entry| entry.entry_type == "run_terminal"),
            "the run marker committed even though no metadata merge was needed"
        );
        assert!(
            !loaded
                .entries
                .iter()
                .any(|entry| entry.entry_type == "session_info"),
            "no session_info row is invented for a session that never had one"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A context checkpoint is committed through its own FIFO boundary; the entry
/// must reach the journal and be visible to a reloaded session.
#[cfg(test)]
mod commit_checkpoint_paths {
    use super::*;

    #[test]
    fn commit_checkpoint_appends_its_entry_to_the_journal() {
        let dir =
            std::env::temp_dir().join(format!("future-checkpoint-{}", crate::utils::generate_id()));
        let manager = std::sync::Arc::new(Manager::new(dir.clone()));
        let mut session = Session::new("/synthetic", "mock");
        session.entries.push(SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        ));
        manager.save(&session).unwrap();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            session.id.clone(),
            Duration::from_secs(60),
        );
        let mut checkpoint = SessionEntry::new_user("user", serde_json::json!("summary body"));
        checkpoint.id = "checkpoint-1".to_string();
        checkpoint.entry_type = crate::session::ENTRY_TYPE_COMPACTION.to_string();
        persistence.commit_checkpoint(checkpoint).unwrap();
        persistence.close().unwrap();

        let loaded = manager.load(&session.id).unwrap();
        let committed = loaded
            .entries
            .iter()
            .find(|entry| entry.id == "checkpoint-1")
            .expect("the checkpoint entry is committed");
        assert_eq!(committed.entry_type, "compaction");
        assert_eq!(
            committed.content.as_ref().unwrap(),
            &serde_json::json!("summary body")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_compaction_commit_is_surfaced_and_poisons_later_checkpoints() {
        let dir = std::env::temp_dir().join(format!(
            "future-compaction-commit-{}",
            crate::utils::generate_id()
        ));
        let manager = std::sync::Arc::new(Manager::new(dir.clone()));
        let mut session = Session::new("/synthetic", "mock");
        session.entries.push(SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        ));
        manager.save(&session).unwrap();
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            session.id.clone(),
            Duration::from_secs(60),
        );
        persistence.fail_next_commit();
        let mut checkpoint = SessionEntry::new_user("user", serde_json::json!("summary body"));
        checkpoint.id = "checkpoint-2".to_string();
        checkpoint.entry_type = crate::session::ENTRY_TYPE_COMPACTION.to_string();
        let error = persistence
            .commit_compaction(
                "key".to_string(),
                "input".to_string(),
                Some(checkpoint),
                serde_json::json!({"checkpoint": {"entry_id": "checkpoint-2"}}),
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("injected"), "{error}");
        // The failed boundary is remembered: a later checkpoint must not claim
        // coverage over journal data that never became durable.
        let error = persistence
            .commit_compaction(
                "key-2".to_string(),
                "input".to_string(),
                None,
                serde_json::json!({}),
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("refusing checkpoint after persistence failure"),
            "{error}"
        );
        persistence.close().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A **legacy** store's run commit carries the `session_info` frozen at run
    /// start, so a setting the user changed while the run was in flight has to be
    /// re-merged from the authoritative on-disk row or the commit silently reverts
    /// it. A canonical store gets the same user-visible guarantee by another route:
    /// its commit projects the entry through the run-metadata whitelist and patches
    /// the thin metadata, so it never reads history here. The control runs the same
    /// scenario on a canonical store — the guarantee has to hold on both formats,
    /// and only the legacy arm needs this merge to hold it.
    #[test]
    fn commit_run_merges_a_frozen_info_entry_only_on_a_legacy_store() {
        let latest_info = || {
            SessionEntry::session_info(
                serde_json::json!({
                    "cwd": "/old",
                    "model": "mid-run-model",
                    "thinking_level": "high",
                    "session_name": "Renamed Mid-Run",
                    "auto_compaction": true,
                }),
                "mid-run-model".to_string(),
                "high".to_string(),
            )
        };
        let stale_info = || {
            SessionEntry::session_info(
                serde_json::json!({
                    "cwd": "/old",
                    "model": "old-model",
                    "thinking_level": "low",
                    "session_name": "old name",
                    "auto_compaction": false,
                    "tokens_in": 999,
                    "tokens_out": 888,
                }),
                "old-model".to_string(),
                "low".to_string(),
            )
        };
        let session = |id: &str| {
            Session::snapshot(
                id.to_string(),
                "/old".to_string(),
                "mid-run-model".to_string(),
                "Renamed Mid-Run".to_string(),
                String::new(),
                vec![
                    latest_info(),
                    SessionEntry::new_user("user", serde_json::json!("hello")),
                ],
            )
        };

        // The arm under test: a store written before the canonical format existed.
        let dir = std::env::temp_dir().join(format!(
            "future-session-writer-legacy-{}",
            crate::utils::generate_id()
        ));
        let manager = Arc::new(Manager::new(dir.clone()));
        manager
            .seed_legacy_fixture(&session("session-legacy"))
            .unwrap();
        let store = manager.storage().unwrap().clone();
        store.bind_legacy_events("session-legacy").unwrap();
        assert_ne!(
            store.storage_format("session-legacy").unwrap(),
            crate::session::content::FORMAT_VERSION,
            "this arm only runs for a pre-canonical store"
        );
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-legacy".to_string(),
            Duration::from_secs(1),
        );
        persistence
            .commit_run(vec![
                stale_info(),
                SessionEntry::run_terminal(
                    "run-legacy",
                    super::super::RUN_STATE_COMPLETED,
                    7,
                    50,
                    None,
                ),
            ])
            .unwrap();
        let loaded = manager.load("session-legacy").unwrap();
        let written = loaded
            .entries
            .iter()
            .rev()
            .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.as_ref())
            .expect("a session_info entry");
        assert_eq!(written["model"], "mid-run-model");
        assert_eq!(written["thinking_level"], "high");
        assert_eq!(written["session_name"], "Renamed Mid-Run");
        assert_eq!(written["auto_compaction"], true);
        assert_eq!(
            written["tokens_out"], 888,
            "the commit's own counters must survive the merge"
        );

        // Control: the same scenario on a canonical store. Its commit never reads
        // the latest row, so the frozen values stand — the two arms differ, which is
        // why the merge above is a legacy-only obligation.
        let dir = std::env::temp_dir().join(format!(
            "future-session-writer-canonical-{}",
            crate::utils::generate_id()
        ));
        let manager = Arc::new(Manager::new(dir.clone()));
        manager.save(&session("session-canonical")).unwrap();
        let store = manager.storage().unwrap().clone();
        assert_eq!(
            store.storage_format("session-canonical").unwrap(),
            crate::session::content::FORMAT_VERSION,
            "the control needs a canonical store"
        );
        let persistence = SessionPersistence::with_idle_timeout(
            manager.clone(),
            "session-canonical".to_string(),
            Duration::from_secs(1),
        );
        persistence
            .commit_run(vec![
                stale_info(),
                SessionEntry::run_terminal(
                    "run-canonical",
                    super::super::RUN_STATE_COMPLETED,
                    7,
                    50,
                    None,
                ),
            ])
            .unwrap();
        let loaded = manager.load("session-canonical").unwrap();
        let written = loaded
            .entries
            .iter()
            .rev()
            .find(|entry| entry.entry_type == ENTRY_TYPE_SESSION_INFO)
            .and_then(|entry| entry.content.as_ref())
            .expect("a session_info entry");
        assert_eq!(written["model"], "mid-run-model");
        assert_eq!(written["thinking_level"], "high");
        assert_eq!(written["session_name"], "Renamed Mid-Run");
        assert_eq!(written["tokens_out"], 888);
    }
}
