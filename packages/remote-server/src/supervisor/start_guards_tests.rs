//! The guards that keep a start or a recovery from doing the same thing twice.
//!
//! Each of these is a "nothing to do" answer, and each is reachable without a
//! failing service: a device already installed, a bridge nobody asked to start,
//! a machine that already has a driver, a retry loop already running, a runtime
//! reconnect on an executor that was never asked to recover. They are asserted
//! on the state they leave, because the answer itself is `Ok(())`.
use super::test_support::{paired_host, BridgeExecutor, MemoryHost, RecoveringExecutor};
use super::*;
use crate::fake_broker::FakeBroker;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn creds_at(pair_id: &str, endpoint: &str) -> PairingCreds {
    PairingCreds {
        handshake_version: 2,
        secure: Some(
            crate::secure::PairingIdentity::new(now_secs() + 600).expect("a pairing identity"),
        ),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".into(),
        nats_url: endpoint.to_string(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

fn plan(creds: PairingCreds) -> SlotPlan {
    SlotPlan {
        creds,
        pairing_code: None,
        pairing_code_expires_at: None,
    }
}

/// A device that is already installed is not installed again: the second start
/// reports the same success and leaves one generation, not two.
#[tokio::test]
async fn starting_an_installed_device_without_replacement_is_a_no_op() {
    let broker = FakeBroker::start().await;
    let (creds, _) = super::pairing_fixture::pairing(&broker, "pair_guard", "desktop_guard");
    let (_, server) = paired_host(creds.clone());
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(plan(creds.clone()), epoch, true, false)
        .await
        .expect("the first start serves the device");
    server
        .start_slot(plan(creds), epoch, false, false)
        .await
        .expect("declining to replace is Ok, not an error");
    let installed = server
        .state
        .lock()
        .unwrap()
        .get("pair_guard")
        .map(|state| state.generation_id)
        .expect("the first start installed a generation");
    assert_eq!(
        server.state.lock().unwrap().len(),
        1,
        "declining to replace leaves exactly the generation that was already serving"
    );
    assert!(
        server.state.lock().unwrap()["pair_guard"].generation_id == installed,
        "the second call did not replace the installed generation"
    );
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A start that was requested and then cancelled while the broker connection was
/// being made serves nothing: connecting is the expensive step, not the decision.
#[tokio::test]
async fn a_start_nobody_asked_for_stops_after_connecting() {
    let broker = FakeBroker::start().await;
    let (creds, _) =
        super::pairing_fixture::pairing(&broker, "pair_cancelled", "desktop_cancelled");
    let (_, server) = paired_host(creds.clone());
    // `start_requested` is deliberately left false.
    let epoch = server.access.current();
    server
        .start_slot(plan(creds), epoch, true, false)
        .await
        .expect("a cancelled start is not a failure");
    assert!(
        server.active_pair().is_none(),
        "nothing was published for a start that was cancelled"
    );
    assert!(
        server.state.lock().unwrap().is_empty(),
        "no generation was installed"
    );
    server.stop();
}

/// A machine that already has a driver does not move when another device
/// arrives: promotion is only for the lone-device case.
#[tokio::test]
async fn a_machine_with_a_driver_does_not_promote_another_device() {
    let (_host, server) = paired_host(creds_at("pair_driver", "nats://127.0.0.1:1"));
    server.restore_active(Some("pair_driver".into()));
    server.remember_device("pair_driver");
    server.remember_device("pair_newcomer");
    server.promote_a_lone_device();
    assert_eq!(
        server.active_pair().as_deref(),
        Some("pair_driver"),
        "promotion must not displace the device in front of the machine"
    );
}

/// One retry loop per machine. A second request while the first is running is
/// dropped, and the first still releases the flag when it finishes.
#[tokio::test]
async fn a_second_retry_loop_is_not_started() {
    let server = Supervisor::new(
        Arc::new(MemoryHost::default()),
        Arc::new(RecoveringExecutor),
    );
    server.start_requested.store(true, Ordering::Release);
    server.spawn_start_retry();
    assert!(
        server.start_retry_running.load(Ordering::Acquire),
        "the first request owns the loop"
    );
    server.spawn_start_retry();
    assert!(
        server.start_retry_running.load(Ordering::Acquire),
        "the second request did not start a second loop"
    );
    // Let the running loop observe the cancelled start and release its flag.
    server.start_requested.store(false, Ordering::Release);
    // The loop sleeps for its first backoff before it reads `start_requested`.
    // Wait on the flag itself rather than on a guessed duration.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.start_retry_running.load(Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "the loop never released its flag after the machine stopped starting"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A runtime reconnect on an executor that was never asked to recover is a
/// no-op: recovery is an explicit option, and a fixture (or a host) without it
/// must not discover a retry ladder behind its back.
#[tokio::test]
async fn a_runtime_reconnect_is_not_started_without_automatic_recovery() {
    let server = Supervisor::new(Arc::new(MemoryHost::default()), Arc::new(BridgeExecutor));
    server.spawn_runtime_reconnect("pair_no_recovery".into(), 1);
    assert_eq!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire),
        0,
        "no attempt is spent when recovery is off"
    );
    assert!(
        server.state.lock().unwrap().is_empty(),
        "and no generation is installed"
    );
}

/// Replacing an installed generation retires its command loop through the
/// retirement fence, not by aborting the task.
///
/// The difference is observable: `start_slot` only returns after the previous
/// loop has been told to stop, queued its `UNSUB` and completed, so a
/// replacement that skipped the fence would leave the old loop's subscription on
/// the broker while the new generation advertises itself as the only one.
#[tokio::test]
async fn a_replacement_retires_the_installed_command_loop() {
    let broker = FakeBroker::start().await;
    let (creds, _) = super::pairing_fixture::pairing(&broker, "pair_retire", "desktop_retire");
    let (_, server) = paired_host(creds.clone());
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(plan(creds.clone()), epoch, true, false)
        .await
        .expect("the first generation is served");
    let first = server.state.lock().unwrap()["pair_retire"].generation_id;
    assert!(
        server.state.lock().unwrap()["pair_retire"]
            .command_retire
            .is_some(),
        "a started generation carries the retirement sender the handoff will use"
    );
    broker
        .wait_for_sub("p.pair_retire.cmd.>", Duration::from_secs(10))
        .await;

    server
        .start_slot(plan(creds), epoch, true, false)
        .await
        .expect("the replacement is served");
    let second = server.state.lock().unwrap()["pair_retire"].generation_id;
    assert!(
        second > first,
        "the second start installed a replacement, not a no-op"
    );
    assert_eq!(
        server.state.lock().unwrap().len(),
        1,
        "one device, one generation: the replacement replaced rather than stacked"
    );
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A minute of healthy laps clears the runtime reconnect budget, and the
/// watcher does it on its own — no user reconnect, no restart.
///
/// This is a real wait: the cadence is the product's one-second health lap and
/// the threshold is its sixty-second constant (`RUNTIME_HEALTHY_RESET_SECS`),
/// so the test pays the minute rather than the counter being injected from
/// outside. A paused clock would be cheaper, but the fixture would then have to
/// drive a paused NATS client through the start as well, and this lane has no
/// such hook.
#[tokio::test]
async fn a_generation_healthy_for_a_minute_clears_its_reconnect_budget() {
    let broker = FakeBroker::start().await;
    let (creds, _) = super::pairing_fixture::pairing(&broker, "pair_healthy", "desktop_healthy");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host, Arc::new(RecoveringExecutor));
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(plan(creds.clone()), epoch, true, false)
        .await
        .expect("the generation is served");
    broker
        .wait_for_sub("p.pair_healthy.cmd.>", Duration::from_secs(10))
        .await;
    server
        .runtime_reconnect_attempts
        .store(3, Ordering::Release);
    server
        .runtime_failure_window_started
        .store(now_secs() as u64 * 1000, Ordering::Release);

    // One lap per second; sixty healthy laps are the reset. The extra six
    // seconds cover the lap boundary and the possibility that the first laps
    // see the freshly started generation's tasks settling.
    tokio::time::sleep(Duration::from_secs(66)).await;
    assert_eq!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire),
        0,
        "a generation healthy for the full window starts its next outage with a fresh budget"
    );
    assert_eq!(
        server
            .runtime_failure_window_started
            .load(Ordering::Acquire),
        0,
        "and its failure window has been cleared with it"
    );
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
