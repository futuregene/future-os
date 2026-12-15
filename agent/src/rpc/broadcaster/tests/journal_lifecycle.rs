use super::*;

#[test]
fn history_binding_does_not_allocate_a_native_event_worker() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let broadcasters: Vec<_> = (0..32)
        .map(|n| {
            let b = SseBroadcaster::new();
            b.configure_legacy_journal(format!("history-{n}"), &manager)
                .unwrap();
            assert!(b.journal.lock().writer.is_none());
            assert!(b.read_journal("absent").unwrap().is_empty());
            assert!(b.journal.lock().writer.is_none());
            b
        })
        .collect();
    assert_eq!(broadcasters.len(), 32);
}

#[test]
fn settled_workers_retire_and_later_runs_reopen_the_same_durable_journal() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("reused", &manager).unwrap();
    for epoch in 1..=8 {
        let run = format!("run-{epoch}");
        b.start_run(run.clone(), epoch);
        b.broadcast(SseEvent::new("text_chunk", serde_json::json!({"text":run})));
        assert!(b.journal.lock().writer.is_some());
        b.retire_journal_writer().unwrap();
        assert!(b.journal.lock().writer.is_none());
        let events = b.read_journal(&run).unwrap();
        assert_eq!(events.len(), 1);
        assert!(events[0].data.contains(&run));
        assert!(b.journal.lock().writer.is_none());
    }
}

/// A store that cannot accept the batch must fail the durable caller, mark
/// the journal unhealthy, and make the read path report it rather than
/// return a silently short history.
#[test]
fn a_failed_batch_commit_is_reported_and_blocks_the_read_path() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-broken", &manager)
        .unwrap();
    b.start_run("run-broken".to_string(), 1);
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({})));
    assert_eq!(b.journal_commit_count(), 1, "the healthy commit must land");
    assert_eq!(b.read_journal("run-broken").unwrap().len(), 1);

    // The table the event batch writes to is gone, so the next commit fails
    // exactly as it would on a corrupt store.
    manager.test_execute("DROP TABLE run_events");
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({})));

    let error = b
        .persistence_error()
        .expect("a failed commit must be recorded as a persistence error");
    assert!(
        error.contains("event batch commit failed") || error.contains("persistence"),
        "{error}"
    );
    assert!(
        b.read_journal("run-broken").is_err(),
        "the read path must surface the failure, not a truncated history"
    );
    // The snapshot resume path reads the same journal, so it must refuse too: a
    // client resuming from an unhealthy journal would otherwise be handed a
    // prefix the store never durably held.
    let snapshot = b.run_snapshot("run-broken").unwrap_err();
    assert!(
        snapshot
            .to_string()
            .contains("run snapshot persistence is unhealthy"),
        "{snapshot}"
    );
}

#[test]
fn closed_journal_rejects_late_broadcast_without_recreating_files() {
    let directory = tempfile::tempdir().unwrap();
    let b = SseBroadcaster::new();
    b.configure_legacy_journal(
        "session-delete",
        &crate::session::Manager::new(directory.path().to_path_buf()),
    )
    .unwrap();
    b.start_run("run-delete".to_string(), 1);
    let mut receiver = b.subscribe();

    b.close_journal();
    std::fs::remove_dir_all(directory.path()).unwrap();
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text":"too late"}),
    ));

    assert!(!directory.path().exists());
    assert!(receiver.try_recv().is_err());
}

#[test]
fn closing_journal_flushes_pending_deltas() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-close", &manager)
        .unwrap();
    b.start_run("run-close".to_string(), 1);
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text":"pending"}),
    ));

    b.close_journal();

    let events = manager
        .storage()
        .unwrap()
        .events("session-close", "run-close")
        .unwrap();
    assert_eq!(events.len(), 1);
}

#[test]
fn journal_failpoints_cover_append_flush_and_sync_boundaries() {
    for point in [
        JournalFailPoint::Append,
        JournalFailPoint::Flush,
        JournalFailPoint::Sync,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let b = SseBroadcaster::new();
        b.configure_legacy_journal(
            "session-1",
            &crate::session::Manager::new(directory.path().to_path_buf()),
        )
        .unwrap();
        b.start_run("run-1".to_string(), 1);
        let mut receiver = b.subscribe();
        b.fail_at(point);
        b.broadcast(SseEvent::new("agent_start", serde_json::json!({})));
        assert!(receiver.try_recv().is_err());
        assert!(b.persistence_error().is_some());
        assert_eq!(b.last_idx(), -1);
    }
}

// ─── coverage batch: journal resume/recovery/projection arms ───────────

#[test]
fn configure_journal_resumes_session_idx_sequence() {
    let dir = tempfile::tempdir().unwrap();
    // Pre-existing session journal with events at session_idx 0 and 1.
    let first = SseBroadcaster::new();
    first
        .configure_legacy_journal(
            "s1".to_string(),
            &crate::session::Manager::new(dir.path().to_path_buf()),
        )
        .unwrap();
    first.broadcast(SseEvent::new("model_changed", serde_json::json!({"m": 1})));
    first.broadcast(SseEvent::new("model_changed", serde_json::json!({"m": 2})));

    let second = SseBroadcaster::new();
    second
        .configure_legacy_journal(
            "s1".to_string(),
            &crate::session::Manager::new(dir.path().to_path_buf()),
        )
        .unwrap();
    second.broadcast(SseEvent::new("model_changed", serde_json::json!({"m": 3})));
    let events = second.session_events_since(-1).unwrap();
    let idxs: Vec<i64> = events.iter().map(|e| e.session_idx).collect();
    assert_eq!(idxs, vec![0, 1, 2], "resumed after the on-disk sequence");
}

#[test]
fn configured_journal_cannot_be_rebound_to_another_session() {
    let dir = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(dir.path().to_path_buf());
    let broadcaster = SseBroadcaster::new();
    broadcaster
        .configure_legacy_journal("parent", &manager)
        .unwrap();

    let error = broadcaster
        .configure_legacy_journal("child", &manager)
        .expect_err("journal ownership must be immutable");
    assert!(error.to_string().contains("cannot rebind"));
    broadcaster.broadcast(SseEvent::new("model_changed", serde_json::json!({})));
    let event = broadcaster.session_events_since(-1).unwrap().pop().unwrap();
    assert_eq!(event.session_id, "parent");
}

#[test]
fn set_persistence_interrupt_flags_when_journal_failed() {
    let dir = tempfile::tempdir().unwrap();
    // A file where the journal directory belongs → configure fails.
    let blocker = dir.path().join("blocked");
    std::fs::write(&blocker, "x").unwrap();
    let broadcaster = SseBroadcaster::new();
    assert!(broadcaster
        .configure_journal(
            "s1".to_string(),
            &crate::session::Manager::new(blocker.join("sub"))
        )
        .is_err());
    assert!(broadcaster.persistence_error().is_some());
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    broadcaster.set_persistence_interrupt(flag.clone());
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn start_run_recovers_from_corrupt_journal() {
    let dir = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(dir.path().to_path_buf());
    let broadcaster = SseBroadcaster::new();
    broadcaster
        .configure_legacy_journal("s1".to_string(), &manager)
        .unwrap();
    manager.test_execute("DROP TABLE run_events");
    broadcaster.start_run("run-x".to_string(), 1);
    assert!(broadcaster.persistence_error().is_some());
}

#[test]
fn broadcast_without_configured_journal_is_in_memory_only() {
    let broadcaster = SseBroadcaster::new();
    broadcaster.start_run("run-mem".to_string(), 1);
    broadcaster.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "x"}),
    ));
    assert!(broadcaster.persistence_error().is_none());
    let (_, events, _, _) = broadcaster.events_since("run-mem", -1).unwrap();
    assert_eq!(events.len(), 1);
}

/// A settled run's raw rows are retired behind a snapshot, so a delta still
/// queued for that run can no longer be appended. That refusal is permanent:
/// the event used to stay in the batch and fail every later batch with it, so
/// one late delta silently took the whole session's persistence down until the
/// agent restarted.
#[test]
fn an_event_the_journal_refuses_is_dropped_without_taking_the_session_down() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-refused", &manager)
        .unwrap();

    b.start_run("run-settled".to_string(), 1);
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({"n": 1})));
    assert_eq!(b.journal_commit_count(), 1, "the settled run must commit");

    // What run completion does afterwards, on its own thread: publish the
    // snapshot and retire the run's raw rows. Compaction only retires a run
    // the store has settled, so seed that row and compact it.
    manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status,completed_at_ms) \
         VALUES ('session-refused','run-settled','completed',1)",
    );
    manager
        .storage()
        .unwrap()
        .compact_run("session-refused", "run-settled")
        .unwrap();

    // The late delta this guards against. It is buffered (no reply), so a
    // failed batch keeps it and retries it forever.
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "late"}),
    ));
    // A session-scoped event is durable, so it flushes the batch holding the
    // refusal — the exact shape the incident's journal showed.
    b.broadcast(SseEvent::new(
        "permission_level_changed",
        serde_json::json!({"level": "workspace"}),
    ));

    assert_eq!(
        b.persistence_error(),
        None,
        "a permanently refused event must not mark the journal unhealthy"
    );
    assert_eq!(
        b.session_events_since(-1).unwrap().len(),
        1,
        "the event after the refusal must still land"
    );
    assert_eq!(
        b.read_journal("run-settled").unwrap().len(),
        1,
        "the refused late delta must be dropped, not appended"
    );
}

/// A manual compaction's terminal frame between runs.
///
/// A manual compaction only ever starts between turns, and the broadcaster
/// still holds the run that just settled — whose journal compaction has
/// already retired. `broadcast` stamps that run, the store refuses the append
/// ("cannot append to a compacted settled run") and the rejection drops the
/// frame before any subscriber sees it, so a client's "compacting" divider
/// never settled and the conversation kept showing a compaction in flight.
/// Session scope is what the rest of that lifecycle uses, and it is what
/// survives a retired run: durable, delivered, and naming no run.
#[test]
fn a_manual_compaction_terminal_survives_a_retired_run_only_at_session_scope() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-compaction", &manager)
        .unwrap();
    b.start_run("run-settled".to_string(), 1);
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({"n": 1})));
    b.flush_journal().unwrap();
    // What run completion does on its own thread: publish the snapshot and
    // retire the run's raw rows.
    manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status,completed_at_ms) \
         VALUES ('session-compaction','run-settled','completed',1)",
    );
    manager
        .storage()
        .unwrap()
        .compact_run("session-compaction", "run-settled")
        .unwrap();

    let mut subscriber = b.subscribe();
    // Run-stamped, as the oversized manual-compaction terminals used to be.
    b.broadcast(SseEvent::new(
        "compaction_unchanged",
        serde_json::json!({"operation_id": "op-run-stamped", "phase": "standalone"}),
    ));
    assert!(
        subscriber.try_recv().is_err(),
        "a frame the retired journal refuses is dropped before delivery"
    );
    assert!(
        b.session_events_since(-1).unwrap().is_empty(),
        "and it is not durable either"
    );
    assert_eq!(b.persistence_error(), None, "the refusal is not an outage");

    // Session-scoped, as the fix sends it.
    b.broadcast_session(SseEvent::new(
        "compaction_unchanged",
        serde_json::json!({"operation_id": "op-session", "phase": "standalone"}),
    ));
    let delivered = subscriber
        .try_recv()
        .expect("the terminal must reach the client");
    assert_eq!(delivered.event_type, "compaction_unchanged");
    assert!(delivered.run_id.is_empty());
    assert_eq!(delivered.idx, -1);
    let durable = b.session_events_since(-1).unwrap();
    assert_eq!(durable.len(), 1);
    assert_eq!(durable[0].event_type, "compaction_unchanged");
    assert_eq!(durable[0].run_id, "");
}

/// A refused event is not a session-wide outage. The writer already drops the
/// one event the journal refuses, but `broadcast` recorded that refusal as a
/// journal health failure — and health is only cleared by a successful
/// `start_run` journal read, which the failure itself blocks. So a single
/// unappendable *durable* event (a manual compaction's lifecycle signal stamped
/// with the run that just settled, whose journal was already snapshotted) left
/// every later prompt failing at the flush barrier until the agent restarted:
/// the conversation was permanently unwritable while its status read healthy.
#[test]
fn a_refused_durable_event_does_not_wedge_the_session() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-refused-durable", &manager)
        .unwrap();

    b.start_run("run-settled".to_string(), 1);
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({"n": 1})));
    assert_eq!(b.journal_commit_count(), 1);
    manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status,completed_at_ms) \
         VALUES ('session-refused-durable','run-settled','completed',1)",
    );
    manager
        .storage()
        .unwrap()
        .compact_run("session-refused-durable", "run-settled")
        .unwrap();

    // A durable event stamped with the retired run: the store refuses it for
    // good, so it must be dropped — but only the event, not the session.
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({"n": 2})));
    assert_eq!(
        b.persistence_error(),
        None,
        "a refused event must not be reported as a session-wide journal failure"
    );

    // The session still accepts the next run's journal writes.
    b.start_run("run-next".to_string(), 2);
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "next"}),
    ));
    assert_eq!(
        b.read_journal("run-next").unwrap().len(),
        1,
        "the next run must journal normally"
    );
}

/// `recover_storage` drains the writer before it can clear the health flag, so
/// a refusal left in the batch used to make recovery fail too — leaving no way
/// back but a restart.
#[test]
fn the_recover_path_is_not_blocked_by_a_refused_event() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-recover", &manager)
        .unwrap();

    b.start_run("run-settled".to_string(), 1);
    b.broadcast(SseEvent::new("agent_end", serde_json::json!({"n": 1})));
    manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status,completed_at_ms) \
         VALUES ('session-recover','run-settled','completed',1)",
    );
    manager
        .storage()
        .unwrap()
        .compact_run("session-recover", "run-settled")
        .unwrap();
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "late"}),
    ));

    b.recover_storage()
        .expect("a refusal in the batch must not block recovery");
    assert!(b.persistence_error().is_none());
}

/// `flush_journal` is what run completion waits on before it asks for
/// compaction: it must put the buffered batch in the store, so the snapshot
/// published next cannot race a delta still in memory.
#[test]
fn flush_journal_puts_the_buffered_batch_in_the_store() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-flush", &manager)
        .unwrap();
    b.start_run("run-flush".to_string(), 1);

    // A delta is buffered, not durable: nothing is committed yet.
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "buffered"}),
    ));
    assert_eq!(b.journal_commit_count(), 0, "deltas stay in the batch");

    b.flush_journal().unwrap();
    assert_eq!(b.journal_commit_count(), 1, "flushing commits the batch");
    assert_eq!(b.read_journal("run-flush").unwrap().len(), 1);
}

/// A broadcaster that never bound a journal is a supported state — the doc on
/// `configure_journal` says tests and short-lived utility broadcasters may stay
/// memory-only on purpose. Both journal lifecycle calls a host makes anyway
/// (the per-run completion flush and the drain's shutdown) must therefore be
/// no-ops that succeed, rather than reporting a failure the caller cannot fix.
#[test]
fn journal_lifecycle_calls_are_no_ops_without_a_configured_journal() {
    let broadcaster = SseBroadcaster::new();
    assert!(
        broadcaster.flush_journal().is_ok(),
        "flushing a memory-only broadcaster must succeed"
    );
    assert!(
        broadcaster.shutdown_journal().is_ok(),
        "shutting down a memory-only broadcaster must succeed"
    );
    // Shutdown is terminal and still idempotent: a second call, and a flush
    // afterwards, must not resurrect a journal or report an error.
    assert!(broadcaster.shutdown_journal().is_ok());
    assert!(broadcaster.flush_journal().is_ok());
    assert_eq!(broadcaster.journal_commit_count(), 0);
}

#[test]
fn attach_beyond_ring_without_journal_returns_projection() {
    let broadcaster = SseBroadcaster::new();
    broadcaster.start_run("run-ring".to_string(), 1);
    for i in 0..2100 {
        broadcaster.broadcast(SseEvent::new("text_chunk", serde_json::json!({"i": i})));
    }
    let attachment = broadcaster.attach("run-ring", 0).unwrap();
    let projection = attachment
        .projection
        .expect("projection over the truncated ring");
    assert_eq!(projection.run_id, "run-ring");
    assert!(!projection.events.is_empty());
}

// ─── pending-age admission (the 2026-10-31 killed runs) ────────────────

/// The writer parked on its own test gate, released on drop.
///
/// A panic between parking and releasing would otherwise leave the writer
/// thread inside the barrier, and the broadcaster's drop-time shutdown
/// handshake would block forever — a failing assertion would hang the suite
/// instead of reporting.
struct HeldWriter {
    gate: std::sync::Arc<std::sync::Barrier>,
    released: bool,
}

impl HeldWriter {
    fn new(broadcaster: &SseBroadcaster) -> Self {
        let gate = {
            let journal = broadcaster.journal.lock();
            let writer = journal
                .writer
                .as_ref()
                .expect("the first append starts the journal writer");
            writer
                .admission
                .set_age_limit_for_test(std::time::Duration::from_millis(1));
            writer.hold_worker_for_test()
        };
        Self {
            gate,
            released: false,
        }
    }

    fn arrive(&self) {
        self.gate.wait();
    }

    fn release(&mut self) {
        self.released = true;
        self.gate.wait();
    }
}

impl Drop for HeldWriter {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.gate.wait();
        }
    }
}

/// Reproduction of the 2026-10-31 incident (`run_ebdcad4959…`, 20:04:58Z):
/// an append whose oldest pending reservation is past the age bound is refused
/// as `Unavailable`, the caller marks the journal failed, the run's interrupt
/// flag flips — and the backlog that caused it is gone a moment later, so the
/// session was left dead from a condition that no longer existed.
///
/// The repair is the writer itself: it keeps the events it was holding, commits
/// them once the backlog clears, and that commit is what proves the journal
/// writable again (2026-11-05, `flush_event_batch`). The *run* stays interrupted
/// — its production was stopped on purpose, and re-arming it mid-run is not this
/// path's business — but the *session* accepts events again instead of staying
/// poisoned until a restart.
///
/// The writer is parked on its own test gate and the age bound is shrunk to
/// 1 ms, so "the oldest reservation is older than the bound" is a fact at the
/// second append rather than a wall-clock race. Everything else is real: the
/// segmented store, the writer thread, the broadcaster's stamping and its
/// failure bookkeeping.
#[test]
fn an_append_past_the_pending_age_limit_fails_the_journal_until_a_commit_lands() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let broadcaster = SseBroadcaster::new();
    broadcaster
        .configure_journal("age-limit", &manager)
        .unwrap();
    assert!(
        broadcaster.uses_segmented_storage(),
        "the pending-age bound only guards the segmented writer"
    );

    // Start the lazy writer without adding an event to the run under test.
    broadcaster.broadcast_session(SseEvent::new(
        "model_changed",
        serde_json::json!({"model":"mock"}),
    ));
    broadcaster.flush_journal().unwrap();

    // `start_run` clears the health and the interrupt flag, so both are
    // installed after it — the same order the run path uses.
    broadcaster.start_run("run-age".to_string(), 1);
    let interrupt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    broadcaster.set_persistence_interrupt(interrupt.clone());

    let mut gate = HeldWriter::new(&broadcaster);
    gate.arrive(); // the worker is parked inside its command loop

    let mut events = broadcaster.subscribe();
    broadcaster.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"block_id": "b0", "text": "a"}),
    ));
    assert_eq!(
        events
            .try_recv()
            .expect("the admitted chunk is published")
            .event_type,
        "text_chunk"
    );

    // A parked writer is what a slow WAL commit looks like from admission: the
    // reservation taken above cannot be released, so it keeps ageing.
    std::thread::sleep(std::time::Duration::from_millis(25));

    broadcaster.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"block_id": "b0", "text": "b"}),
    ));
    let error = broadcaster
        .persistence_error()
        .expect("the refused append must fail the journal");
    assert!(
        error.contains("backlog exceeded its byte or age limit"),
        "{error}"
    );
    assert!(
        error.contains("oldest pending") && error.contains("of 1ms"),
        "the refusal must name the bound that fired and how far past it it is: {error}"
    );
    assert!(
        interrupt.load(std::sync::atomic::Ordering::SeqCst),
        "the refusal must interrupt the run's production"
    );
    assert!(
        events.try_recv().is_err(),
        "a refused event is never published live"
    );

    // Release the writer and wait for the backlog it was holding. The bound is
    // satisfied again — nothing is actually stuck any more.
    gate.release();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let pending = {
            let journal = broadcaster.journal.lock();
            let writer = journal.writer.as_ref().expect("journal writer");
            writer.admission.snapshot()["pendingEvents"]
                .as_u64()
                .expect("pendingEvents is a number")
        };
        if pending == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the parked batch must drain once the gate opens ({pending} still pending)"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // The backlog drained, and the commit that drained it is what clears the
    // health flag: the journal has just written successfully, so the condition
    // that refused the append is provably gone.
    assert!(
        broadcaster.persistence_error().is_none(),
        "a drained backlog must revive the journal, not outlive it"
    );
    assert!(
        interrupt.load(std::sync::atomic::Ordering::SeqCst),
        "the run that was interrupted stays interrupted"
    );
    broadcaster.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"block_id": "b0", "text": "c"}),
    ));
    assert!(
        events.try_recv().is_ok(),
        "the session accepts events again instead of staying poisoned"
    );
}

/// The terminal is the cheap moment to keep a run's projection: it is already
/// folded in memory, so a later open reads it instead of folding the journal
/// (4.1 s for 136k events). What is kept must be exactly what folding the same
/// journal produces, or a cached open would answer differently from a cold one.
#[test]
fn a_settled_run_keeps_the_same_projection_the_journal_folds_to() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let broadcaster = SseBroadcaster::new();
    broadcaster
        .configure_legacy_journal("session-settled", &manager)
        .unwrap();
    broadcaster.start_run("run-settled".to_string(), 1);
    broadcaster.broadcast(SseEvent::new("agent_start", serde_json::json!({})));
    for index in 0..40 {
        broadcaster.broadcast(SseEvent::new(
            "text_chunk",
            serde_json::json!({"text": format!("t{index}")}),
        ));
    }
    broadcaster.broadcast(SseEvent::new(
        "tool_end",
        serde_json::json!({"tool_name": "shell", "text": "ok", "exit_code": 0}),
    ));
    broadcaster.broadcast(SseEvent::new(
        "agent_end",
        serde_json::json!({"state": "completed"}),
    ));

    let store = manager.storage().unwrap();
    let mut cached = None;
    for _ in 0..300 {
        cached = store
            .cached_run_snapshot("session-settled", "run-settled", 1)
            .unwrap();
        if cached.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let cached = cached.expect("the terminal must keep the run's projection");

    // A cached open answers with the wire projection: type, data and idx. The
    // envelope the reply never sends is not part of the comparison, and the
    // journal side is trimmed exactly as the cache is, so this still says the
    // kept events are the fold's own.
    let mut folded =
        crate::rpc::run_snapshot::fold_events(broadcaster.read_journal("run-settled").unwrap());
    crate::rpc::broadcaster::trim_projection(&mut folded);
    assert_eq!(
        serde_json::to_string(&cached.events).unwrap(),
        serde_json::to_string(&folded).unwrap(),
        "a cached open must answer with the journal's own fold"
    );
    assert!(
        cached
            .events
            .iter()
            .filter(|event| event.event_type == "tool_end")
            .all(|event| !event.data.contains("text")),
        "a tool result's captured text is not part of the projection"
    );
}

/// How long `eventually` tolerates no progress before it calls the writer
/// wedged.
///
/// This is a stall-versus-wedge bound, not a latency assertion: the storage lane
/// has no latency contract, and a commit is durable only after its WAL fsync, so
/// a contended host disk sets that latency. Measured on the Windows agent lane
/// (run 48790756625, 2026-12-11): the sibling
/// `flush_journal_puts_the_buffered_batch_in_the_store` — an event-driven wait
/// with no polling at all — needed 53 s there, while the previous lane run of
/// the same code committed this test's own write in 0.8 s. The budget has to
/// clear a stall the lane has already shown, so it is stated in wall time.
const WRITER_STALL_BUDGET: std::time::Duration = std::time::Duration::from_secs(120);

/// Wait for a condition the writer reports from its own thread, giving up only
/// once the writer has made no progress for `WRITER_STALL_BUDGET` of real time.
///
/// A counted loop of sleeps is not a budget: a starved runner stretches each
/// sleep, so the old 600 × 10 ms either promised 6 s it never delivered or
/// tolerated a stall it never meant to (the same failure measured ~50 s in the
/// run above). Wall time is the quantity that says "the writer is wedged".
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + WRITER_STALL_BUDGET;
    while !check() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A storage failure is usually contention on a shared SQLite database — another
/// session's long transaction, a checkpoint of a large WAL — and that contention
/// ends by itself. The writer therefore keeps the events it already accepted and
/// retries them, and the commit that finally lands is what clears the journal
/// health flag. Before this, a session whose journal failed *once* stayed
/// unwritable: health was only cleared on a run's journal rebind, and the flag is
/// exactly what refuses the next run admission (measured 2026-11-05: one
/// session unrunnable for 20 minutes while every other session streamed).
#[test]
fn a_failed_batch_is_retried_and_its_success_clears_the_failure() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let b = SseBroadcaster::new();
    b.configure_legacy_journal("session-retry", &manager)
        .unwrap();
    b.start_run("run-retry".to_string(), 1);

    b.inject_commit_failures(1);
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "retry me"}),
    ));
    eventually("the injected failure to be reported", || {
        b.persistence_error().is_some()
    });

    // Nothing else is written: the writer retries the batch it kept, and the
    // successful commit both lands the event and clears the flag.
    eventually("the retry to commit the batch it kept", || {
        b.journal_commit_count() == 1
    });
    assert!(
        b.persistence_error().is_none(),
        "the commit that landed is what proves the journal writable again"
    );
    assert_eq!(
        b.read_journal("run-retry").unwrap().len(),
        1,
        "the retained batch is the retry's payload"
    );
}

/// The flag lives in the broadcaster, not in the store: a restarted agent gets a
/// fresh one. Asserting it here keeps a future "persist the health marker" change
/// from silently re-introducing the wedge across restarts.
#[test]
fn journal_health_is_not_carried_into_a_new_broadcaster() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let first = SseBroadcaster::new();
    first
        .configure_legacy_journal("session-restart", &manager)
        .unwrap();
    first.fail_persistence("event journal append failed: database is locked");
    assert!(first.persistence_error().is_some());

    let restarted = SseBroadcaster::new();
    restarted
        .configure_legacy_journal("session-restart", &manager)
        .unwrap();
    assert!(
        restarted.persistence_error().is_none(),
        "a fresh broadcaster over the same journal starts healthy"
    );
    restarted.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "ok"}),
    ));
    eventually("the restarted journal to accept a write", || {
        restarted.journal_commit_count() == 1
    });
}

/// Reasoning text is blanked in a projection meant for a client, while the two
/// payloads that carry an outcome keep their shape: a tool row keeps its
/// structured fields and loses only the captured text, and a legacy tool result
/// — the one with no outcome field — keeps its text because the client derives
/// pass/fail by parsing it.
#[test]
fn a_projection_blanks_reasoning_and_keeps_what_a_client_still_reads() {
    let mut events = vec![
        SseEvent::new(
            "thinking_delta",
            serde_json::json!({"text": "considering the options"}),
        ),
        SseEvent::new("thinking_delta", serde_json::json!({"text": ""})),
        SseEvent::new(
            "tool_end",
            serde_json::json!({"tool_name": "shell", "text": "captured", "exit_code": 0}),
        ),
        SseEvent::new(
            "tool_end",
            serde_json::json!({"tool_name": "shell", "text": "[exit: 0] transcript"}),
        ),
        // A payload the writer could not have produced as an object: the
        // projection leaves it alone instead of dropping the row.
        SseEvent::new("tool_end", serde_json::json!(["not", "an", "object"])),
        SseEvent::new("thinking_delta", serde_json::json!("bare text")),
    ];
    crate::rpc::broadcaster::trim_projection(&mut events);

    let thinking: Vec<_> = events[0..2]
        .iter()
        .map(|event| event.data.clone())
        .collect();
    assert!(
        !thinking[0].contains("considering the options"),
        "a reasoning block must not reach a client in the projection: {thinking:?}"
    );
    assert_eq!(
        thinking[1],
        serde_json::json!({"text": ""}).to_string(),
        "an empty reasoning delta is left exactly as it was"
    );
    assert!(
        !events[2].data.contains("captured"),
        "a tool row with an outcome keeps only the fields the reader renders: {}",
        events[2].data
    );
    assert!(events[2].data.contains("exit_code"));
    assert!(
        events[3].data.contains("[exit: 0] transcript"),
        "a legacy tool result keeps its text — the client reads the outcome out of it: {}",
        events[3].data
    );
    assert_eq!(
        events[4].data,
        serde_json::json!(["not", "an", "object"]).to_string(),
        "a row whose payload is not an object is kept as it stands"
    );
    assert_eq!(
        events[5].data,
        serde_json::json!("bare text").to_string(),
        "the same for a reasoning delta, which must not vanish from the record"
    );
}

/// Blanking a canonical reasoning delta drops the byte range that described its
/// body: keeping the range beside an empty text makes the client reject the
/// snapshot (`content length mismatch`) and the whole projected run is lost.
#[test]
fn a_projection_blanking_canonical_reasoning_drops_its_byte_range() {
    let mut events = vec![SseEvent::new(
        "thinking_delta",
        serde_json::json!({
            "text": "reasoning body",
            "type": "thinking_delta",
            "entry_id": "entry-1",
            "block_id": "reasoning",
            "content_key": "entry-1:thinking:reasoning",
            "content_offset": 4,
            "content_bytes": 14,
            "content_first_idx": 7,
            "content_format": 2,
        }),
    )];
    crate::rpc::broadcaster::trim_projection(&mut events);

    let value: serde_json::Value = serde_json::from_str(&events[0].data).unwrap();
    assert_eq!(value["text"], "");
    for key in [
        "content_key",
        "content_offset",
        "content_bytes",
        "content_first_idx",
    ] {
        assert!(
            value.get(key).is_none(),
            "{key} must not outlive the blanked body: {value}"
        );
    }
    assert_eq!(value["entry_id"], "entry-1");
    assert_eq!(value["block_id"], "reasoning");
    assert_eq!(value["content_format"], 2);
}

/// A fold kept beside the journal is what makes the *next* open of a finished
/// run cheap. The write is deliberately off the request, so the contract is
/// observable only after it lands: the stored fold must be the one this reply
/// served — same cursor, same trimmed events.
#[tokio::test]
async fn the_first_snapshot_of_a_stored_run_keeps_its_fold_for_the_next_open() {
    let directory = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(directory.path().to_path_buf());
    let broadcaster = SseBroadcaster::new();
    broadcaster
        .configure_legacy_journal("session-kept", &manager)
        .unwrap();
    broadcaster.start_run("run-early".to_string(), 1);
    broadcaster.broadcast(SseEvent::new("agent_start", serde_json::json!({})));
    broadcaster.broadcast(SseEvent::new(
        "thinking_delta",
        serde_json::json!({"text": "private reasoning"}),
    ));
    broadcaster.broadcast(SseEvent::new(
        "tool_end",
        serde_json::json!({"tool_name": "shell", "text": "captured", "exit_code": 0}),
    ));

    // A later run takes the live slot, so "run-early" is read the historical way.
    broadcaster.start_run("run-later".to_string(), 2);
    broadcaster.retire_journal_writer().unwrap();
    let store = manager.storage().unwrap();
    assert!(
        store
            .cached_run_snapshot("session-kept", "run-early", 1)
            .unwrap()
            .is_none(),
        "the fixture must start without a kept fold, or the read answers from it"
    );

    let served = broadcaster.run_snapshot("run-early").unwrap();
    assert!(
        served
            .events
            .iter()
            .any(|event| event.event_type == "tool_end"),
        "the snapshot must carry the run's own fold: {:?}",
        served.events
    );

    let mut kept = None;
    for _ in 0..300 {
        kept = store
            .cached_run_snapshot("session-kept", "run-early", served.epoch)
            .unwrap();
        if kept.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let kept = kept.expect("serving a stored run must keep its fold for the next open");
    assert_eq!(kept.cursor, served.cursor);
    assert_eq!(kept.run_sequence, served.run_sequence);
    assert_eq!(
        serde_json::to_string(&kept.events).unwrap(),
        serde_json::to_string(&served.events).unwrap(),
        "the kept fold is the one this reply served, not a fatter copy"
    );
    assert!(
        !serde_json::to_string(&kept.events)
            .unwrap()
            .contains("private reasoning"),
        "the kept fold is trimmed before it is stored"
    );
}
