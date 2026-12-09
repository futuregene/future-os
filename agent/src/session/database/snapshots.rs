//! Bounded, warm read-only leases for one consistent history page. WAL lets
//! writers commit while a page reads older immutable bodies, even after their
//! current references are retired. No writer connection or worker is borrowed.
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

const CONNECTIONS: usize = 4;
const WAIT: Duration = Duration::from_secs(5);
const LIFETIME: Duration = Duration::from_secs(10);

struct State {
    idle: Vec<Connection>,
    closed: bool,
    active: Vec<Weak<Lease>>,
}
struct Pool {
    state: parking_lot::Mutex<State>,
    available: parking_lot::Condvar,
    metrics: Arc<super::metrics::Metrics>,
    pinned: bool,
}
pub(super) struct Readers(Arc<Pool>);

impl Readers {
    pub(super) fn open(path: &Path, metrics: Arc<super::metrics::Metrics>) -> Result<Self> {
        let pinned = future_rpc::storage::StorageMode::from_env().map_err(anyhow::Error::msg)?
            != future_rpc::storage::StorageMode::Nfs;
        let idle = (0..if pinned { CONNECTIONS } else { 1 })
            .map(|_| super::readers::open_connection(path))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self(Arc::new(Pool {
            state: parking_lot::Mutex::new(State {
                idle,
                closed: false,
                active: Vec::new(),
            }),
            available: parking_lot::Condvar::new(),
            metrics,
            pinned,
        })))
    }

    #[track_caller]
    pub(super) fn acquire(&self) -> Result<ReadSnapshot> {
        self.acquire_with_lifetime(Some(LIFETIME))
    }

    #[cfg(test)]
    #[track_caller]
    pub(super) fn acquire_without_expiry_for_test(&self) -> Result<ReadSnapshot> {
        self.acquire_with_lifetime(None)
    }

    #[track_caller]
    fn acquire_with_lifetime(&self, lifetime: Option<Duration>) -> Result<ReadSnapshot> {
        let started = Instant::now();
        let request = super::request::Context::current();
        let deadline = started + WAIT;
        let mut state = self.0.state.lock();
        loop {
            if let Some(request) = &request {
                request.check()?;
            }
            ensure!(!state.closed, "history snapshot readers are closed");
            if let Some(connection) = state.idle.pop() {
                // The guard owns the connection before BEGIN, so a failed
                // BEGIN also returns/closes it without losing pool capacity.
                let snapshot = ReadSnapshot(Arc::new(Lease {
                    connection: parking_lot::Mutex::new(Some(connection)),
                    pool: self.0.clone(),
                    deadline: lifetime.map(|lifetime| Instant::now() + lifetime),
                }));
                state.active.retain(|lease| lease.strong_count() != 0);
                state.active.push(Arc::downgrade(&snapshot.0));
                drop(state);
                super::slow::Job::new("snapshot", "snapshot_admission").report(
                    Duration::ZERO,
                    started.elapsed(),
                    true,
                    request.as_ref(),
                );
                snapshot.read(|db| {
                    if self.0.pinned {
                        db.execute_batch("BEGIN DEFERRED")?;
                    }
                    Ok(())
                })?;
                return Ok(snapshot);
            }
            ensure!(
                Instant::now() < deadline,
                "history snapshot read admission timed out"
            );
            self.0.available.wait_until(
                &mut state,
                deadline.min(Instant::now() + Duration::from_millis(50)),
            );
        }
    }

    pub(super) fn shutdown(&self) {
        let active = {
            let mut state = self.0.state.lock();
            state.closed = true;
            state.idle.clear();
            let active = state
                .active
                .drain(..)
                .filter_map(|lease| lease.upgrade())
                .collect::<Vec<_>>();
            self.0.available.notify_all();
            active
        };
        // Close leased handles too, including a request currently assembling
        // JSON outside the connection lock. Restores on Windows must not wait
        // for that request to drop its last Arc before replacing the DB file.
        for lease in active {
            if let Some(connection) = lease.connection.lock().take() {
                let _ = connection.execute_batch("ROLLBACK");
            }
        }
    }
}
impl Drop for Readers {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
pub(crate) struct ReadSnapshot(Arc<Lease>);
struct Lease {
    connection: parking_lot::Mutex<Option<Connection>>,
    pool: Arc<Pool>,
    deadline: Option<Instant>,
}
impl ReadSnapshot {
    pub(crate) fn pins_transaction(&self) -> bool {
        self.0.pool.pinned
    }
    #[track_caller]
    pub(crate) fn read<T>(&self, read: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        ensure!(
            self.0
                .deadline
                .is_none_or(|deadline| Instant::now() < deadline),
            "history read snapshot expired"
        );
        ensure!(
            !self.0.pool.state.lock().closed,
            "history snapshot readers are closed"
        );
        let queued = Instant::now();
        let mut connection = self.0.connection.lock();
        self.0
            .pool
            .metrics
            .reader_queue
            .record(queued.elapsed(), true);
        let started = Instant::now();
        let request = super::request::Context::current();
        let budget = request.clone().unwrap_or_else(|| {
            super::request::Context::new("history_snapshot".into(), String::new(), None)
        });
        let budget = match self.0.deadline {
            Some(deadline) => budget.bounded(deadline),
            None => budget,
        };
        let result = budget.run(
            connection.as_mut().context("history snapshot is closed")?,
            read,
        );
        super::slow::Job::new("snapshot", "history_page").report(
            started.elapsed(),
            started.duration_since(queued),
            result.is_ok(),
            request.as_ref(),
        );
        self.0
            .pool
            .metrics
            .reader_job
            .record(started.elapsed(), result.is_ok());
        result
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.get_mut().take() {
            // Roll back before making it available to the next request. A
            // failed reset closes the handle rather than leaking its snapshot.
            let reset = connection.is_autocommit() || connection.execute_batch("ROLLBACK").is_ok();
            let mut state = self.pool.state.lock();
            if reset && !state.closed {
                state.idle.push(connection);
            }
            self.pool.available.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_is_consistent_query_only_and_does_not_hold_a_writer_or_normal_reader() {
        let root = tempfile::tempdir().unwrap();
        let database = super::super::Database::open(&root.path().join("agent.db")).unwrap();
        let snapshot = database.read_snapshot().unwrap();
        let before = snapshot
            .read(|db| {
                Ok(db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))?)
            })
            .unwrap();
        database
            .call(|db| {
                db.execute("INSERT INTO sessions(id,revision) VALUES ('new',0)", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            snapshot
                .read(|db| Ok(
                    db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))?
                ))
                .unwrap(),
            before
        );
        assert_eq!(
            database
                .read(|db| Ok(
                    db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))?
                ))
                .unwrap(),
            before + 1
        );
        assert!(snapshot
            .read(|db| {
                db.execute("DELETE FROM sessions", [])?;
                Ok(())
            })
            .is_err());
        drop(snapshot);
        // Reusing every slot observes current state, not the prior transaction.
        let leases = (0..CONNECTIONS)
            .map(|_| database.read_snapshot().unwrap())
            .collect::<Vec<_>>();
        for lease in &leases {
            assert_eq!(
                lease
                    .read(|db| Ok(
                        db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))?
                    ))
                    .unwrap(),
                before + 1
            );
        }
        database.shutdown().unwrap();
        for lease in leases {
            assert!(lease.read(|_| Ok(())).is_err());
            assert!(
                lease.0.connection.lock().is_none(),
                "shutdown closes active file handles before restore"
            );
        }
    }
}
