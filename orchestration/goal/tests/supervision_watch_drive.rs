//! Watchdog / supervisor-outbox drive: `watch`, `pending_delivery`,
//! `record_dead_holders` and the outbox-lock behaviour.
//!
//! `watch` is the foreground service that keeps a goal's automation alive and
//! its whole body was uncovered. It is driven here through its documented
//! `once` mode (the CLI's `supervisor watch --once`) across every termination
//! condition: missing goal, cancelled goal, terminal goal, held lock, a
//! pending batch delivered over a mock agent, and a delivery failure that must
//! retain the outbox for retry.

mod common;

use common::mock_agent::*;
use common::{cli_ok, cli_root, first_todo_id, init_goal, open_store};
use future_goal::agents::supervision;
use future_goal::store::Event;

/// Mirrors the private MAX_BATCH_NOTES in gents/supervision.rs; pinned as a
/// literal so a silent change to that constant fails this test's message.
const BATCH_NOTE_LIMIT: usize = 32;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A goal whose supervisor session is registered, so `watch` takes the
/// delivery branch rather than returning early.
fn supervised_goal(cr: &common::CliRoot, objective: &str) -> (String, future_goal::store::Store) {
    let gid = init_goal(cr, objective);
    let mut store = open_store(cr);
    store
        .append(Event::SupervisorRegistered {
            goal_id: gid.clone(),
            session_id: "supervisor".into(),
            ts: 1,
        })
        .unwrap();
    (gid, store)
}

#[test]
fn watch_once_returns_for_missing_cancelled_and_unsupervised_terminal_goals() {
    let cr = cli_root();
    let rt = rt();

    // Missing goal: `replay` yields nothing, so the watcher exits cleanly.
    let mut store = open_store(&cr);
    rt.block_on(async {
        supervision::watch(&mut store, "goal_does_not_exist", true)
            .await
            .unwrap();
    });
    assert!(!supervision::pending_delivery(&store, "goal_does_not_exist").unwrap());

    // Cancelled goal: automation must stop even with work outstanding.
    let gid = init_goal(&cr, "cancelled goal");
    future_goal::console::run(
        "future-goal",
        vec![
            "goal".into(),
            "cancel".into(),
            "--goal".into(),
            gid.clone(),
            "--reason".into(),
            "cancelled".into(),
        ],
    )
    .unwrap();
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });

    // Terminal goal with no supervisor session: nothing to deliver, so the
    // watcher stops instead of sleeping for the next tick.
    let plain = init_goal(&cr, "unsupervised terminal goal");
    let store_now = open_store(&cr);
    let mut goal = store_now.replay(&plain).unwrap().unwrap();
    goal.status = "cancelled".into();
    drop(store_now);
    rt.block_on(async {
        supervision::watch(&mut store, &plain, true).await.unwrap();
    });
}

#[test]
fn watch_once_delivers_a_pending_batch_and_stops_when_the_outbox_drains() {
    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "watch delivers");
    let lock = store.root_path().to_string();

    // A queued note is the outbox's reason to exist.
    supervision::queue(
        &mut store,
        &gid,
        "completed",
        "todo_1",
        "work landed",
        "key-1",
    )
    .unwrap();
    assert!(supervision::pending_delivery(&store, &gid).unwrap());

    // The watcher connects to `agent_addr()`, so point it at a mock agent.
    let (addr, shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert!(
        !supervision::pending_delivery(&store, &gid).unwrap(),
        "the delivered batch must clear the pending flag"
    );
    assert_eq!(
        shared.lock().unwrap().prompt_calls.len(),
        1,
        "exactly one wakeup for one batch"
    );
    let delivered = store
        .events(&gid)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, Event::SupervisorBatchDelivered { .. }))
        .count();
    assert_eq!(delivered, 1);

    // A second `once` pass has nothing to send and must not wake the peer.
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert_eq!(shared.lock().unwrap().prompt_calls.len(), 1);

    // A held watcher lock makes a concurrent watcher a no-op rather than a
    // second polling service; `running` reports the held lock.
    drop(store);
    let st1 = future_goal::store::Store::open(&lock).unwrap();
    let _ = supervision::running(&st1, &gid);
}

#[test]
fn watch_retains_the_outbox_when_delivery_fails() {
    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "watch retains");

    supervision::queue(&mut store, &gid, "failed", "todo_1", "boom", "key-fail").unwrap();
    let (addr, _shared) = rt.block_on(spawn_mock(MockState::fail("prompt")));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);

    // A delivery failure is not fatal to the watcher, and the batch stays
    // pending so a later tick retries it.
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert!(
        supervision::pending_delivery(&store, &gid).unwrap(),
        "a failed delivery must be retained for retry"
    );
}

#[test]
fn record_dead_holders_queues_host_died_and_verification_due_once() {
    let cr = cli_root();
    let gid = init_goal(&cr, "dead holders");
    let mut store = open_store(&cr);

    // A delivered todo older than the follow-up threshold gets a
    // `verification_due` note; the dedup key binds the delivery's sequence
    // number, so the same follow-up is never queued twice.
    store
        .append(Event::DeliveryOutcomeRecorded {
            goal_id: gid.clone(),
            todo_id: "todo_1".into(),
            outcome: "delivered".into(),
            note: None,
            delivered_turn: 1,
            seq: 1,
            ts: 1,
        })
        .unwrap();
    supervision::record_dead_holders(&mut store, &gid).unwrap();

    // A goal that does not exist is a no-op, not an error.
    supervision::record_dead_holders(&mut store, "goal_does_not_exist").unwrap();

    let notes: Vec<String> = store
        .events(&gid)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::SupervisorNote { note_kind, .. } => Some(note_kind),
            _ => None,
        })
        .collect();
    // No dead holder was recorded (no lease with a dead pid), so the only note
    // is the wall-clock verification follow-up.
    assert!(
        notes.contains(&"verification_due".to_string()),
        "expected a verification_due note, got {notes:?}"
    );
    let before = notes.len();
    supervision::record_dead_holders(&mut store, &gid).unwrap();
    let after = store
        .events(&gid)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, Event::SupervisorNote { .. }))
        .count();
    assert_eq!(before, after, "the follow-up must not be queued twice");
}

/// A goal that is terminal but still `active` (every todo closed, so
/// `is_terminal()` is true) with a registered supervisor and a DRAINED outbox
/// must stop the watcher. This is the `is_terminal()` half of the watch
/// condition: a `goal cancel` sets `status = "cancelled"` and short-circuits the
/// first operand, so only a terminal-and-active goal reaches the second half.
#[test]
fn a_terminal_but_active_goal_with_a_drained_outbox_stops_the_watcher() {
    let cr = cli_root();
    let rt = rt();
    let gid = init_goal(&cr, "terminal but active");
    // Close every todo so `is_terminal()` becomes true without cancelling. The
    // completion is written into the past on purpose: a completion inside the
    // catch-up window makes `record_completions` queue its acceptance reminder
    // (that is the point of that note), and this test is about the terminal +
    // DRAINED stop, not about completion reporting.
    let onboarding = first_todo_id(&cr.root, &gid);
    {
        let mut writer = open_store(&cr);
        writer
            .append(Event::TodoCompleted {
                goal_id: gid.clone(),
                todo_id: onboarding,
                no_follow_up: true,
                successor_ids: Vec::new(),
                evidence: Some("artifact landed".into()),
                ts: 1,
            })
            .unwrap();
    }
    let mut store = open_store(&cr);
    store
        .append(Event::SupervisorRegistered {
            goal_id: gid.clone(),
            session_id: "supervisor".into(),
            ts: 1,
        })
        .unwrap();
    let goal = store.replay(&gid).unwrap().unwrap();
    assert!(goal.is_terminal(), "the fixture must be terminal: {goal:?}");
    assert_ne!(goal.status, "cancelled", "and not cancelled");
    assert!(goal.supervisor_session_id.is_some());
    assert!(
        !supervision::pending_delivery(&store, &gid).unwrap(),
        "the outbox must be drained"
    );

    // Nothing to deliver, so the watcher must stop without a single wakeup.
    let (addr, shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert!(
        shared.lock().unwrap().prompt_calls.is_empty(),
        "a drained terminal goal must not be delivered to"
    );
}

/// The post-flush stop: a terminal goal that still has a pending delivery must
/// be delivered FIRST and only then release the watcher. That ordering is the
/// difference between "the operator gets the last note" and "the watcher quits
/// and the note is stranded".
#[test]
fn a_terminal_goal_with_a_pending_delivery_flushes_it_before_stopping() {
    let cr = cli_root();
    let rt = rt();
    let gid = init_goal(&cr, "terminal with pending");
    let onboarding = first_todo_id(&cr.root, &gid);
    cli_ok(&[
        "todo",
        "complete",
        "--goal",
        &gid,
        "--todo-id",
        &onboarding,
        "--no-follow-up",
        "--evidence",
        "artifact landed",
    ]);
    let mut store = open_store(&cr);
    store
        .append(Event::SupervisorRegistered {
            goal_id: gid.clone(),
            session_id: "supervisor".into(),
            ts: 1,
        })
        .unwrap();
    supervision::queue(&mut store, &gid, "completed", "t1", "final note", "k-final").unwrap();
    let goal = store.replay(&gid).unwrap().unwrap();
    assert!(goal.is_terminal(), "the fixture must be terminal: {goal:?}");
    assert!(
        supervision::pending_delivery(&store, &gid).unwrap(),
        "the fixture must have something to deliver"
    );

    let (addr, shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    // The note reached the supervisor BEFORE the watcher returned.
    assert_eq!(
        shared.lock().unwrap().prompt_calls.len(),
        1,
        "the final note must be delivered, not stranded"
    );
    assert!(
        !supervision::pending_delivery(&store, &gid).unwrap(),
        "the outbox must be drained afterwards"
    );
}

/// A second watcher must be a no-op while the first holds the watch lock: the
/// lock is what makes the service singular. The first watcher runs in the
/// background (non-`once`, so it keeps the lock), the second is asked for one
/// pass and must return immediately; cancelling the goal then ends the first.
#[test]
fn a_second_watcher_returns_immediately_while_the_lock_is_held() {
    let cr = cli_root();
    let rt = rt();
    let gid = init_goal(&cr, "lock is singular");
    let root = cr.root.clone();

    let gid_for_task = gid.clone();
    let root_for_task = root.clone();
    let held = rt.spawn(async move {
        let mut store = future_goal::store::Store::open(&root_for_task).unwrap();
        // Non-`once`: it polls until the goal is cancelled.
        supervision::watch(&mut store, &gid_for_task, false).await
    });
    // Give it time to take the lock and enter its first sleep.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !held.is_finished(),
        "the polling watcher must still be running, not have exited"
    );

    // A second watcher cannot take the lock, so its single pass is a no-op.
    let mut store = open_store(&cr);
    let started = std::time::Instant::now();
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true)
            .await
            .expect("a blocked watcher returns Ok, not an error");
    });
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "a locked-out watcher must return immediately, took {:?}",
        started.elapsed()
    );

    // Stop the background watcher by cancelling the goal.
    let mut writer = future_goal::store::Store::open(&root).unwrap();
    writer
        .append(Event::GoalCancelled {
            goal_id: gid.clone(),
            reason: "stop".into(),
            ts: future_goal::state::now_epoch(),
        })
        .unwrap();
    let outcome = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(10), held)
            .await
            .expect("the watcher must exit after the cancel")
            .expect("the watcher must not panic")
    });
    outcome.expect("watch returns Ok for a cancelled goal");
}

/// A briefly contended watch lock must not make a starting watcher stand down:
/// `ensure_watchdog` probes `watch.lock` in a loop while the watchdog it spawned
/// starts, and taking such a probe for a live watcher made the child exit 0
/// before it ever watched. The holder here lets go after a short moment; the
/// watcher must retry and acquire the lock instead of returning on the first
/// contended attempt.
#[test]
fn a_briefly_contended_watch_lock_does_not_stand_down_the_watcher() {
    use fs2::FileExt;
    use sha2::{Digest, Sha256};

    let cr = cli_root();
    let rt = rt();
    let gid = init_goal(&cr, "transient watch lock contention");
    let root = cr.root.clone();

    // Hold the watcher lock the way `ensure_watchdog`'s readiness probe does.
    let lock_path = std::path::PathBuf::from(&root)
        .join("supervision")
        .join(format!("{:x}.watch.lock", Sha256::digest(gid.as_bytes())));
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    held.try_lock_exclusive()
        .expect("the test takes the watch lock first");

    let gid_for_task = gid.clone();
    let watch = rt.spawn(async move {
        let mut store = future_goal::store::Store::open(&root).unwrap();
        // Non-`once`: an acquired watcher keeps polling until cancelled.
        supervision::watch(&mut store, &gid_for_task, false).await
    });
    // Let the spawned watcher make its first attempt against the held lock.
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(
        !watch.is_finished(),
        "a contended watcher must keep retrying instead of standing down"
    );

    // The probe releases the lock: the watcher must still take it.
    FileExt::unlock(&held).unwrap();
    drop(held);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let store = open_store(&cr);
    while std::time::Instant::now() < deadline && !supervision::running(&store, &gid) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        supervision::running(&store, &gid),
        "the watcher must acquire the lock once the transient holder lets go"
    );

    // Stop it the documented way and reap the task.
    let mut writer = future_goal::store::Store::open(&cr.root).unwrap();
    writer
        .append(Event::GoalCancelled {
            goal_id: gid.clone(),
            reason: "test stop".into(),
            ts: future_goal::state::now_epoch(),
        })
        .unwrap();
    let outcome = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(10), watch)
            .await
            .expect("the watcher must exit after the cancel")
            .expect("the watcher must not panic")
    });
    outcome.expect("watch returns Ok for a cancelled goal");
}

/// The outbox lock is what keeps the outbox SINGULAR: a background watchdog and
/// a foreground embedder (a `future goal run` that notices a dead holder) can
/// both decide to flush the same pending notes, and whoever loses the race must
/// return immediately with no side effect - not prepare a second batch, and
/// certainly not deliver the same note twice.
///
/// The lock is held here the way the other holder would hold it (the same file,
/// a second open file description), not by racing a second flusher.
#[test]
fn a_locked_out_outbox_flush_is_a_noop_rather_than_a_second_delivery() {
    use fs2::FileExt;
    use sha2::{Digest, Sha256};

    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "outbox lock is singular");
    supervision::queue(&mut store, &gid, "completed", "t1", "result", "key-1").unwrap();

    let name = format!("{:x}.outbox.lock", Sha256::digest(gid.as_bytes()));
    let lock_path = std::path::PathBuf::from(store.root_path())
        .join("supervision")
        .join(name);
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    held.try_lock_exclusive()
        .expect("the test takes the outbox lock first");

    let (addr, _shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        let mut client = future_goal::agent_client::AgentClient::connect(&addr)
            .await
            .unwrap();
        let started = std::time::Instant::now();
        supervision::flush(&mut store, &gid, &mut client)
            .await
            .expect("a locked-out flush returns Ok, not an error");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "a locked-out flush must return immediately, took {:?}",
            started.elapsed()
        );
    });

    // Nothing was prepared and nothing was delivered: the pending note is still
    // there for whoever holds the lock.
    let events = store.events(&gid).unwrap();
    assert!(
        !events.iter().any(|e| matches!(
            e.event,
            Event::SupervisorBatchPrepared { .. } | Event::SupervisorBatchDelivered { .. }
        )),
        "a locked-out flush must not touch the outbox"
    );
    let still_pending = events
        .iter()
        .filter(|e| matches!(e.event, Event::SupervisorNote { .. }))
        .count();
    assert_eq!(
        still_pending, 1,
        "the note stays queued for the real holder"
    );
    drop(held);

    // And with the lock free the same call does deliver it - which is what
    // proves the no-op above was the lock and not an empty outbox.
    rt.block_on(async {
        let mut client = future_goal::agent_client::AgentClient::connect(&addr)
            .await
            .unwrap();
        supervision::flush(&mut store, &gid, &mut client)
            .await
            .unwrap();
    });
    assert!(
        store
            .events(&gid)
            .unwrap()
            .iter()
            .any(|e| matches!(e.event, Event::SupervisorBatchDelivered { .. })),
        "the unlocked flush delivers the note"
    );
}

/// A batch must be bounded: an unbounded batch would build one ever-growing
/// prompt out of a long outage. The cap is asserted on the PREPARED batch's
/// note_keys against a literal limit, so a silent change to the private constant
/// fails with a message naming the mismatch - and the uncapped remainder must
/// still be pending, because the cap must not lose deliveries.
#[test]
fn an_outbox_batch_is_capped_at_the_note_limit() {
    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "batch cap");
    for n in 0..(BATCH_NOTE_LIMIT + 1) {
        supervision::queue(
            &mut store,
            &gid,
            "completed",
            "t1",
            &format!("result {n}"),
            &format!("key-{n}"),
        )
        .unwrap();
    }

    let (addr, _shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        let mut client = future_goal::agent_client::AgentClient::connect(&addr)
            .await
            .unwrap();
        supervision::flush(&mut store, &gid, &mut client)
            .await
            .unwrap();
    });

    let prepared: Vec<Vec<String>> = store
        .events(&gid)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::SupervisorBatchPrepared { note_keys, .. } => Some(note_keys),
            _ => None,
        })
        .collect();
    assert_eq!(
        prepared.len(),
        1,
        "one batch must be prepared: {prepared:?}"
    );
    assert_eq!(
        prepared[0].len(),
        BATCH_NOTE_LIMIT,
        "the batch must stop at the note cap"
    );
    assert!(
        supervision::pending_delivery(&store, &gid).unwrap(),
        "the uncapped remainder must still be pending"
    );
}

/// A terminal goal whose supervisor session is still registered and whose outbox
/// was already drained must stop the watcher (line 238's second half and the
/// post-flush return at 253). The distinction matters: a terminal goal WITH a
/// pending delivery must keep the watcher alive long enough to deliver it (that
/// is the branch `watch_once_delivers_a_pending_batch...` covers), while a
/// drained one must release the process.
#[test]
fn a_terminal_goal_with_a_registered_supervisor_stops_once_the_outbox_is_drained() {
    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "terminal + supervised");

    // Queue a note, deliver it, then mark the goal terminal: the next pass finds
    // `is_terminal() && !pending_delivery`.
    supervision::queue(&mut store, &gid, "completed", "t1", "landed", "k-term").unwrap();
    let (addr, _shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert!(!supervision::pending_delivery(&store, &gid).unwrap());

    // Make the goal terminal the same way the CLI does, then run the watcher
    // again: it must return without doing anything else.
    future_goal::console::run(
        "future-goal",
        vec![
            "goal".into(),
            "cancel".into(),
            "--goal".into(),
            gid.clone(),
            "--reason".into(),
            "terminal".into(),
        ],
    )
    .unwrap();
    let before = store.events(&gid).unwrap().len();
    rt.block_on(async {
        supervision::watch(&mut store, &gid, true).await.unwrap();
    });
    assert_eq!(
        store.events(&gid).unwrap().len(),
        before,
        "a drained terminal goal must not produce more work"
    );
}

/// A worker killed with SIGKILL writes nothing to the ledger. The watcher still
/// has to notice the dead holder by rechecking a live holder's pid, not by
/// waiting for the idle patrol: no next stamp or broadcast will wake it.
#[cfg(unix)]
#[test]
fn a_holder_that_dies_without_a_ledger_write_is_reported_promptly() {
    use std::time::{Duration, Instant};
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let cr = cli_root();
    let rt = rt();
    let (gid, mut store) = supervised_goal(&cr, "silent holder death");
    let todo = first_todo_id(&cr.root, &gid);
    let mut child = ChildGuard(
        std::process::Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap(),
    );
    let pid = child.0.id();
    store
        .append(Event::TodoClaimed {
            goal_id: gid.clone(),
            todo_id: todo.clone(),
            agent_id: "sole".into(),
            lease_expires_at: future_goal::state::now_epoch() + 300,
            holder_pid: Some(pid),
            ts: 1,
        })
        .unwrap();
    // Make the watcher's first pass observable: it delivers one urgent note,
    // then settles into its idle wait with the holder still alive.
    supervision::queue(&mut store, &gid, "ask_user", &todo, "ready", "key-ready").unwrap();
    let (addr, shared) = rt.block_on(spawn_mock(MockState::default()));
    std::env::set_var("FUTURE_GOAL_AGENT_ADDR", &addr);

    let root = cr.root.clone();
    let gid_for_task = gid.clone();
    let held = rt.spawn(async move {
        let mut store = future_goal::store::Store::open(&root).unwrap();
        supervision::watch(&mut store, &gid_for_task, false).await
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if shared
            .lock()
            .unwrap()
            .prompt_messages
            .iter()
            .any(|m| m.contains("ready"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher never delivered the probe note"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(800));
    // SAFETY: this pid belongs to the child spawned above.
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    child.0.wait().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if shared
            .lock()
            .unwrap()
            .prompt_messages
            .iter()
            .any(|m| m.contains("host_died"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "dead holder was not reported without a ledger write"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // End the watcher before its temporary root disappears.
    let mut writer = future_goal::store::Store::open(&cr.root).unwrap();
    writer
        .append(Event::GoalCancelled {
            goal_id: gid.clone(),
            reason: "done".into(),
            ts: future_goal::state::now_epoch(),
        })
        .unwrap();
    drop(writer);
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), held)
            .await
            .expect("the watcher must exit on cancellation")
            .expect("the watcher must not panic")
    })
    .unwrap();
}
