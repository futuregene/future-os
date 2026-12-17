//! WAL/commit observations, authored for the final validation phase only.
use super::*;
use crate::session::database::{begin_write_transaction, Database};

#[test]
fn a_long_reader_can_delay_checkpointing_without_joining_the_ordered_commit_queue() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("agent.db");
    let db = Database::open(&path).unwrap();
    db.call(|connection| {
        let tx = begin_write_transaction(connection)?;
        tx.execute_batch(
            "CREATE TABLE synthetic_checkpoint_input(id INTEGER PRIMARY KEY, body BLOB)",
        )?;
        tx.commit()?;
        Ok(())
    })
    .unwrap();
    let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(
        reader
            .query_row(
                "SELECT count(*) FROM synthetic_checkpoint_input",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    db.call(|connection| {
        let tx = begin_write_transaction(connection)?;
        for _ in 0..128 {
            tx.execute(
                "INSERT INTO synthetic_checkpoint_input(body) VALUES(zeroblob(8183))",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
    .unwrap();
    let (busy, frames, copied) = db.checkpoint_for_test().unwrap();
    assert_eq!(
        busy, 0,
        "PASSIVE returns promptly even when a reader pins newer frames"
    );
    assert!(
        frames > copied,
        "the reader must actually hold back checkpoint progress"
    );
    assert_eq!(
        db.inner
            .wal
            .as_ref()
            .unwrap()
            .truncate_after_import()
            .unwrap()
            .0,
        1,
        "startup truncation must report a pinned reader instead of hiding busy"
    );
    db.call(|connection| {
        assert_eq!(
            connection.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))?,
            2
        );
        assert_eq!(
            connection
                .pragma_query_value(None, "wal_autocheckpoint", |row| row.get::<_, i64>(0))?,
            0
        );
        let tx = begin_write_transaction(connection)?;
        tx.execute(
            "INSERT INTO synthetic_checkpoint_input(body) VALUES('still writable')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        db.read(|connection| Ok(connection.query_row(
            "SELECT count(*) FROM synthetic_checkpoint_input",
            [],
            |row| row.get::<_, i64>(0)
        )?))
        .unwrap(),
        129
    );
    reader.execute_batch("ROLLBACK").unwrap();
    let (_, frames, copied) = db.checkpoint_for_test().unwrap();
    assert_eq!(frames, copied);
    assert_eq!(
        db.inner
            .wal
            .as_ref()
            .unwrap()
            .truncate_after_import()
            .unwrap(),
        (0, 0, 0)
    );
    assert_eq!(
        std::fs::metadata(path.with_file_name("agent.db-wal"))
            .unwrap()
            .len(),
        0
    );
    let observed = db.metrics();
    assert!(observed["foregroundCommit"]["count"].as_u64().unwrap() >= 3);
    assert!(observed["checkpoint"]["count"].as_u64().unwrap() >= 2);
    assert_eq!(observed["foregroundCommit"]["failures"], 0);
    assert!(observed["databaseBytes"].as_u64().unwrap() > 0);
    assert!(observed["maxWalBytes"].as_u64().unwrap() > 0);
    assert!(observed["writerJob"]["count"].as_u64().unwrap() >= 3);
    assert!(observed["readerJob"]["count"].as_u64().unwrap() >= 1);
    db.shutdown().unwrap();
    assert!(db.checkpoint_for_test().is_err());
}

/// The counterexample to the fixed timer: ten quiet seconds used to be ~40
/// PASSIVE checkpoints plus 40 `stat` pairs (and their timing samples). With
/// the write generation available, a quiet database owes none. Reverting the
/// idle check (or dropping the backoff) makes the count jump back to ~40.
#[test]
fn ten_idle_seconds_do_not_run_the_old_fixed_checkpoint_cadence() {
    let root = tempfile::tempdir().unwrap();
    let db = Database::open(&root.path().join("agent.db")).unwrap();
    // Keep background page reclamation out of the window: it is a separate,
    // bounded source of writes whose slice can land after the baseline under
    // load and owe a checkpoint of its own.
    db.inner.reclaim_requested.store(false, Ordering::Release);
    // Let the jobs from opening the store settle so the baseline is after the
    // last owed checkpoint.
    std::thread::sleep(Duration::from_millis(500));
    let baseline = db.metrics();
    let checkpoints = baseline["checkpoint"]["count"].as_u64().unwrap();
    let skipped = baseline["checkpointSkipped"].as_u64().unwrap();

    std::thread::sleep(Duration::from_secs(10));

    let observed = db.metrics();
    let checkpoints = observed["checkpoint"]["count"].as_u64().unwrap() - checkpoints;
    let skipped = observed["checkpointSkipped"].as_u64().unwrap() - skipped;
    assert!(
        checkpoints <= 1,
        "an idle database ran {checkpoints} PASSIVE checkpoints in 10 s; \
         the fixed 250 ms timer ran 40"
    );
    assert!(
        skipped >= 1,
        "the idle timeout must have been reached and skipped at least once"
    );
    db.shutdown().unwrap();
}

/// The behaviour the idle policy must not lose: a write is checkpointed soon
/// after it commits, even when the worker is in its longest idle wait. Only the
/// writer's wake can answer in time here — the worker's own timeout is ~4 s
/// away when the write lands.
#[test]
fn a_write_after_a_deep_idle_wait_is_checkpointed_within_a_second() {
    let root = tempfile::tempdir().unwrap();
    let db = Database::open(&root.path().join("agent.db")).unwrap();
    // A reclamation slice would owe its own checkpoint and could make this pass
    // for the wrong reason.
    db.inner.reclaim_requested.store(false, Ordering::Release);
    // Past the first 2 s wait the worker sleeps 4 s; waking slightly after
    // that second wait starts puts the write inside it.
    std::thread::sleep(Duration::from_millis(6_200));
    let before = db.metrics()["checkpoint"]["count"].as_u64().unwrap();
    db.call(|connection| {
        let tx = begin_write_transaction(connection)?;
        tx.execute_batch("CREATE TABLE idle_probe(id INTEGER PRIMARY KEY, body BLOB)")?;
        tx.execute("INSERT INTO idle_probe(body) VALUES(zeroblob(8183))", [])?;
        tx.commit()?;
        Ok(())
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while db.metrics()["checkpoint"]["count"].as_u64().unwrap() == before {
        assert!(
            Instant::now() < deadline,
            "a write must be checkpointed within 1 s even after the idle backoff"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    db.shutdown().unwrap();
}
