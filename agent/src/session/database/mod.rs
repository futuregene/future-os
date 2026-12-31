//! One ordered SQLite writer and independent, bounded read connections.
//! Successful writes return only after commit; readers never enter its queue.

use anyhow::{anyhow, Context, Result};
use rusqlite::Connection;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

pub(crate) const CURRENT_SCHEMA_VERSION: i64 = 8;

/// The storage lane could not run a job at all: its worker is closed or gone,
/// or its queue is full. Nothing about the job's input makes it fail — a retry
/// after the lane recovers does — so this must never be read as a permanent
/// refusal of the caller's data. It is typed because a plain `anyhow!` from the
/// lane is indistinguishable from a job's own verdict about its input, and the
/// canonical writer classifies exactly that way (see
/// `sqlite_store::refusal_unless_storage`).
#[derive(Debug)]
pub(crate) struct StorageUnavailable(pub(crate) String);

impl std::fmt::Display for StorageUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageUnavailable {}

/// The lane is unavailable rather than the job's input being wrong. Messages are
/// preserved verbatim: they are what operators and tests read.
pub(crate) fn storage_unavailable(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow::Error::new(StorageUnavailable(message.to_string()))
}

/// Shared admission boundary for every entry opening agent.db. Structure and
/// bootstrap identity are validated separately before any schema mutation.
pub(crate) fn supports_schema_version(version: i64) -> bool {
    matches!(version, 0 | 2..=CURRENT_SCHEMA_VERSION)
}
// Fail compilation if the storage owner and the client handshake drift.
const _: () =
    assert!(CURRENT_SCHEMA_VERSION == future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION as i64);

type DatabaseJob = Box<dyn FnOnce(&mut Connection) + Send>;

/// Idle wait of the ordered writer. A job wakes `recv_timeout` immediately, so
/// this bounds only how late idle housekeeping (space reclamation) can start —
/// not how long a write can sit queued.
const WRITER_IDLE_POLL: Duration = Duration::from_millis(500);

/// Counts completed writer jobs for the WAL checkpointer.
///
/// The checkpointer compares the generation it last checkpointed against this
/// counter, so a quiet database owes no pragma and no `stat`. `wake` only
/// shortens the delay between a write and its checkpoint once the checkpointer
/// has backed off; the counter is the fact. Without a checkpointer (NFS mode)
/// the wake half is absent and `record` stays a counter increment.
#[derive(Clone)]
struct WriteActivity {
    generation: Arc<AtomicU64>,
    wake: Option<wal::WriteWake>,
}

impl WriteActivity {
    fn record(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        if let Some(wake) = &self.wake {
            wake.wrote();
        }
    }
}

#[derive(Clone)]
pub(crate) struct Database {
    inner: Arc<DatabaseWorker>,
}

struct DatabaseWorker {
    reclaim_requested: Arc<AtomicBool>,
    readers: readers::Readers,
    /// The fence lane, opened on first use. Most processes never ask for one
    /// (a CLI run, a test that only writes), and an idle connection is a file
    /// descriptor every future `Database::open` in a test binary would pay for.
    fence: parking_lot::Mutex<Option<Arc<readers::Readers>>>,
    fence_path: std::path::PathBuf,
    snapshots: snapshots::Readers,
    wal: Option<wal::Checkpointer>,
    nfs: bool,
    metrics: Arc<metrics::Metrics>,
    sender: parking_lot::Mutex<Option<mpsc::SyncSender<DatabaseJob>>>,
    thread: parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for DatabaseWorker {
    fn drop(&mut self) {
        self.sender.get_mut().take();
        if let Some(thread) = self.thread.get_mut().take() {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
        if let Some(wal) = &self.wal {
            let _ = wal.shutdown();
        }
    }
}

/// Lift this process's soft descriptor limit to the hard limit for the lib test
/// suite — once, before the first database is opened.
///
/// The suite opens a database per test and keeps it alive while other tests run,
/// and each one owns a writer, two readers, a checkpoint worker and a snapshot
/// reader. Measured on macOS: `cargo test -p future-agent --lib session::`
/// peaks in the thousands of descriptors. A login shell's soft limit is 256
/// there, so anything past the first few hundred tests fails with `EMFILE` /
/// `unable to open database file` — dozens of unrelated red tests that say
/// nothing about the code under test. CI runners already allow a million, so
/// the raise is a no-op there.
///
/// The hard limit is the ceiling the kernel already grants every process; this
/// only stops the shell's lower soft limit from deciding whether the suite runs.
#[cfg(all(test, unix))]
fn raise_descriptor_limit_for_tests() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `getrlimit` writes only into the struct passed to it and
        // `setrlimit` lowers nothing — it raises our own soft limit towards the
        // hard limit the process is already allowed to use. Failure is ignored:
        // the suite then runs under whatever limit it had, as before.
        unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                return;
            }
            if limit.rlim_cur < limit.rlim_max {
                limit.rlim_cur = limit.rlim_max;
                let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
            }
        }
    });
}

impl Database {
    pub(crate) fn path(&self) -> &Path {
        &self.inner.fence_path
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::open_cancellable(path, crate::service::StartupCancellation::default())
    }

    pub(crate) fn open_cancellable(
        path: &Path,
        cancellation: crate::service::StartupCancellation,
    ) -> Result<Self> {
        #[cfg(all(test, unix))]
        raise_descriptor_limit_for_tests();
        let nfs = future_rpc::storage::StorageMode::from_env().map_err(anyhow::Error::msg)?
            == future_rpc::storage::StorageMode::Nfs;
        let read_path = path.to_path_buf();
        let path = path.to_path_buf();
        let (sender, receiver) = mpsc::sync_channel::<DatabaseJob>(256);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let reclaim_requested = Arc::new(AtomicBool::new(!nfs));
        let worker_reclaim = reclaim_requested.clone();
        let (wake, woken) = wal::wake_channel();
        let writes = WriteActivity {
            generation: Arc::new(AtomicU64::new(0)),
            wake: (!nfs).then_some(wake.clone()),
        };
        let worker_writes = writes.clone();
        let metrics = Arc::new(metrics::Metrics::default());
        let worker_metrics = metrics.clone();
        let thread = std::thread::Builder::new()
            .name("agent-sqlite".into())
            .spawn(move || {
                let _metrics=metrics::install(worker_metrics);
                let mut connection = match connection::open_connection_cancellable(&path, &cancellation) {
                    Ok(connection) => connection,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if ready_tx.send(Ok(())).is_err() {
                    return;
                }
                let mut reclaim_error_reported = false;
                let mut next_reclaim = std::time::Instant::now();
                loop {
                    match receiver.recv_timeout(WRITER_IDLE_POLL) {
                        Ok(job) => {
                            job(&mut connection);
                            // The job may have appended WAL frames. Counting it
                            // after it ran keeps the checkpoint decision ordered
                            // behind the write.
                            worker_writes.record();
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if !nfs && worker_reclaim.load(Ordering::Acquire)
                                && std::time::Instant::now() >= next_reclaim
                            {
                                // Timed like a job: this slice runs on the same
                                // thread as every write, so it is one of the
                                // things a stalled caller can be waiting for.
                                let started = std::time::Instant::now();
                                let job = slow::Job::new("writer", "reclaim");
                                let slice = reclaim_space_when_idle(&mut connection);
                                job.report(started.elapsed(), Duration::ZERO, slice.is_ok(), None);
                                // A slice can write pages too. Slices are bounded:
                                // they stop once nothing is left to reclaim, and
                                // only idle timeouts start one.
                                worker_writes.record();
                                match slice {
                                    Ok(done) => {
                                        reclaim_error_reported = false;
                                        worker_reclaim.store(!done, Ordering::Release);
                                    }
                                    Err(error) => {
                                        if !reclaim_error_reported {
                                            tracing::warn!(%error, "background space reclamation failed; retrying on idle");
                                            reclaim_error_reported = true;
                                        }
                                    }
                                }
                                // A slice can issue many FULL-sync per-page commits.
                                // Give foreground jobs a quiet window before the
                                // next slice instead of retrying on every idle tick.
                                next_reclaim =
                                    std::time::Instant::now() + Duration::from_millis(250);
                            }
                        }
                    }
                }
            })
            .context("start SQLite worker")?;
        ready_rx
            .recv()
            .context("SQLite worker initialization stopped")??;
        let readers = match readers::Readers::open(&read_path) {
            Ok(readers) => readers,
            Err(error) => {
                drop(sender);
                let _ = thread.join();
                return Err(error);
            }
        };
        let snapshots = match snapshots::Readers::open(&read_path, metrics.clone()) {
            Ok(snapshots) => snapshots,
            Err(error) => {
                drop(readers);
                drop(sender);
                let _ = thread.join();
                return Err(error);
            }
        };
        let wal = if nfs {
            None
        } else {
            Some(
                match wal::Checkpointer::open(
                    &read_path,
                    metrics.clone(),
                    writes.generation.clone(),
                    wake,
                    woken,
                ) {
                    Ok(wal) => wal,
                    Err(error) => {
                        drop(snapshots);
                        drop(readers);
                        drop(sender);
                        let _ = thread.join();
                        return Err(error);
                    }
                },
            )
        };
        Ok(Self {
            inner: Arc::new(DatabaseWorker {
                readers,
                fence: parking_lot::Mutex::new(None),
                fence_path: read_path,
                snapshots,
                wal,
                nfs,
                metrics,
                sender: parking_lot::Mutex::new(Some(sender)),
                thread: parking_lot::Mutex::new(Some(thread)),
                reclaim_requested,
            }),
        })
    }

    #[track_caller]
    pub(crate) fn call<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_as("write", operation)
    }

    /// A writer job that names itself, so a job holding the thread long enough
    /// to stall its callers can be pointed at. Every production caller that can
    /// plausibly own seconds of work names itself; the rest keep `call`'s
    /// `job=write` with a source location, which is itself the answer when such a row appears.
    #[track_caller]
    pub(crate) fn call_as<T: Send + 'static>(
        &self,
        job: &'static str,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_inner(job, false, operation)
    }

    /// Only disposable projection work may follow a read request's cancellation.
    #[track_caller]
    pub(crate) fn call_derived<T: Send + 'static>(
        &self,
        job: &'static str,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_inner(job, true, operation)
    }

    #[track_caller]
    fn call_inner<T: Send + 'static>(
        &self,
        job: &'static str,
        cancellable: bool,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let job_info = slow::Job::new("writer", job);
        let request = request::Context::current().map(|context| {
            if cancellable {
                context
            } else {
                context.durable()
            }
        });
        if cancellable {
            if let Some(request) = &request {
                request.check()?;
            }
        }
        let waiting_request = request.clone();
        let running = Arc::new(AtomicBool::new(false));
        let work_running = running.clone();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let queued = std::time::Instant::now();
        let metrics = self.inner.metrics.clone();
        self.inner
            .sender
            .lock()
            .as_ref()
            .ok_or_else(|| storage_unavailable("SQLite worker is closed"))?
            .try_send(Box::new(move |connection| {
                work_running.store(true, Ordering::Release);
                let waited = queued.elapsed();
                metrics.writer_queue.record(waited, true);
                let started = std::time::Instant::now();
                let result = match request.as_ref().filter(|_| cancellable) {
                    Some(request) => request.run(connection, operation),
                    None => operation(connection),
                };
                let elapsed = started.elapsed();
                metrics.writer_job.record(elapsed, result.is_ok());
                job_info.report(elapsed, waited, result.is_ok(), request.as_ref());
                let _ = reply_tx.send(result);
            }))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => {
                    storage_unavailable("SQLite operation queue is full")
                }
                mpsc::TrySendError::Disconnected(_) => {
                    storage_unavailable("SQLite worker is unavailable")
                }
            })?;
        job_info.wait(&reply_rx, running, waiting_request.as_ref())
    }

    /// Ordinary bulk reads. Tiny authorization reads use the fence lane.
    #[track_caller]
    pub(crate) fn read<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.read_as("read", operation)
    }

    #[track_caller]
    pub(crate) fn read_as<T: Send + 'static>(
        &self,
        name: &'static str,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.inner
            .readers
            .call("reader", name, self.inner.metrics.clone(), operation)
    }

    pub(crate) fn is_nfs(&self) -> bool {
        self.inner.nfs
    }

    pub(crate) fn metrics(&self) -> serde_json::Value {
        self.inner.metrics.snapshot()
    }

    pub(crate) fn read_snapshot(&self) -> Result<ReadSnapshot> {
        self.inner.snapshots.acquire()
    }

    #[cfg(test)]
    pub(crate) fn read_snapshot_without_expiry_for_test(&self) -> Result<ReadSnapshot> {
        self.inner.snapshots.acquire_without_expiry_for_test()
    }

    /// Close admission and join the ordered worker after its accepted jobs.
    /// The service supervisor owns the deadline, so a stuck job cannot cause
    /// the host to incorrectly report Stopped or release instance ownership.
    pub(crate) fn shutdown(&self) -> Result<()> {
        self.inner.snapshots.shutdown();
        if let Some(fence) = self.inner.fence.lock().take() {
            fence.shutdown()?;
        }
        self.inner.readers.shutdown()?;
        self.inner.sender.lock().take();
        if let Some(thread) = self.inner.thread.lock().take() {
            thread
                .join()
                .map_err(|_| anyhow!("SQLite worker panicked during shutdown"))?;
        }
        if let Some(wal) = &self.inner.wal {
            wal.shutdown()?;
        }
        Ok(())
    }

    /// A fence read: small, current, and never behind the ordered writer.
    ///
    /// Session presence and the source identity decide whether a caller may
    /// proceed, and they were read on the writer's lane — the only connection
    /// that existed when they were written. Every credential rotation and every
    /// run terminal then put them behind whatever job held that lane: measured
    /// 2026-10-29, four remote commands released together after 18–21 s because
    /// one writer job was running, and two of them had already hit their 30 s
    /// deadline.
    ///
    /// The trade is ordering, not freshness: a reader sees every *committed*
    /// write, but not one still queued. Callers that mutate and then read in the
    /// same sequence keep `call`; a fence gets a second look instead (see
    /// `agent_bridge::presence`).
    #[track_caller]
    pub(crate) fn fence<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // Opened once, on demand: a process that never asks for a fence read
        // (every CLI run, most tests) must not carry the connection.
        let lane = {
            let mut slot = self.inner.fence.lock();
            match slot.as_ref() {
                Some(lane) => lane.clone(),
                None => {
                    let lane = Arc::new(readers::Readers::open_fence(&self.inner.fence_path)?);
                    *slot = Some(lane.clone());
                    lane
                }
            }
        };
        lane.call("fence", "fence", self.inner.metrics.clone(), operation)
    }

    /// Non-blocking hint. Idle worker slices give queued foreground writes
    /// priority; startup may resume freed-page reclamation, never compaction
    /// or deletion of journal records.
    pub(crate) fn request_space_reclamation(&self) {
        if !self.inner.nfs {
            self.inner.reclaim_requested.store(true, Ordering::Release);
        }
    }
}

#[cfg(all(test, not(target_os = "windows")))]
mod nfs_tests;

mod connection;
mod metrics;
mod readers;
mod reclamation;
pub(crate) mod request;
mod schema;
mod slow;
mod snapshots;
pub(crate) use snapshots::ReadSnapshot;
mod transactions;
mod wal;
#[cfg(test)]
use connection::open_connection;
pub(crate) use reclamation::reclaim_space_when_idle;
pub(crate) use transactions::{
    begin_write_transaction, maintenance_transaction, try_maintenance_transaction,
};

#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod fk_index_tests;
#[cfg(test)]
mod historical_upgrade_tests;
#[cfg(test)]
mod reader_tests;
#[cfg(test)]
mod reclamation_arm_tests;
#[cfg(test)]
mod tests;
