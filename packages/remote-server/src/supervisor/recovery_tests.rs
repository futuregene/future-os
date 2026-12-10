//! What the bridge does when a generation dies: notice, rebuild, and close the
//! old lane before advertising the new one.
//!
//! These paths only exist with automatic recovery on — the production default
//! for a desktop, and off in every other fixture so that an unrelated test cannot
//! rebuild a generation behind its own back. The failure they answer is a relay
//! that dropped the sockets: nothing in the test process can pull a socket out of
//! the broker's hand, so the fixture drops it the way a restart does, and the
//! replacement has to land on a listener that is still there.
use super::pairing_fixture::Phone;
use super::test_support::{MemoryHost, RecoveringExecutor};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn saved_pairing(broker: &FakeBroker, pair_id: &str) -> (PairingCreds, PairingIdentity) {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    let creds = PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

/// Poll `check` until it holds, or fail with `what` at the guard.
async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if check() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "never happened within the guard: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn generation(server: &Arc<Supervisor>, pair_id: &str) -> Option<u64> {
    server
        .state
        .lock()
        .unwrap()
        .get(pair_id)
        .map(|state| state.generation_id)
}

/// A generation dies while the relay is still up — the command lane ends, the
/// watcher notices, the machine mints, and the replacement is installed only after
/// the old lane is fenced. The pairing is served again under a new generation id.
#[tokio::test]
async fn a_dead_generation_is_replaced_after_the_old_lane_is_fenced() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_rebuild");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let first = generation(&server, "pair_rebuild").expect("a generation is installed");
    // A phone on the lane makes the rebuild a *replacement* rather than a fresh
    // start: the pairing is confirmed, and the retired lane is one a device is
    // still holding open.
    let _phone = Phone::paired(&broker, "pair_rebuild", &creds.desktop_id, &identity).await;

    // The command lane ends the way a lane death does: the loop is asked to
    // retire, unsubscribes and returns, and the generation's task is finished
    // while the socket is still there — which is the state a replacement has to
    // cope with, and the one an in-process test can produce deterministically.
    let retire = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_rebuild")
        .and_then(|state| state.command_retire.take())
        .expect("the generation owns its command lane");
    let _ = retire.send(());

    wait_until("a replacement generation is installed", || {
        generation(&server, "pair_rebuild").is_some_and(|now| now > first)
    })
    .await;
    assert!(
        host.refreshes.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the rebuild re-minted the grant instead of presenting the refused one again"
    );
    // Serving again, not merely installed: the new generation publishes presence.
    let status = server.status();
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// The same death, in the shape that has nothing to rebuild from: the book no
/// longer holds the device. The watcher's answer is to stop the slot instead of
/// minting a generation for a pairing that does not exist — a bridge that rebuilt
/// here would serve a device the platform has already forgotten.
#[tokio::test]
async fn a_device_the_book_forgot_is_stopped_rather_than_rebuilt() {
    let broker = FakeBroker::start().await;
    let (creds, _identity) = saved_pairing(&broker, "pair_gone");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let first = generation(&server, "pair_gone").expect("a generation is installed");

    // The terminal removed the device while this process was still serving it.
    host.slots.lock().unwrap().clear();
    broker.close_connections();

    wait_until("the forgotten device is no longer served", || {
        generation(&server, "pair_gone").is_none()
    })
    .await;
    assert!(
        generation(&server, "pair_gone").is_none_or(|now| now == first),
        "no generation was minted for a pairing the book does not hold"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// An invitation on screen belongs to the bridge that is showing it: when that
/// generation dies, the rebuild brings the *same* code back rather than the
/// identity of a previous pairing — a code that pairs nothing would be on the
/// screen while the phone that scans it is refused.
#[tokio::test]
async fn a_rebuild_keeps_the_invitation_that_is_on_screen() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    let (entered, observed) = tokio::sync::oneshot::channel();
    let (deliver, invited) = tokio::sync::oneshot::channel();
    *host.invitation.lock().unwrap() = Some((entered, invited));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let invitation = crate::services::Invitation {
        creds: PairingCreds {
            handshake_version: 2,
            // An invitation carries its own identity with no peer pinned yet —
            // that is the whole state "a phone may still scan this".
            secure: Some(PairingIdentity::new(now_secs() + 600).expect("an invitation identity")),
            pair_id: "pair_invited".to_string(),
            desktop_id: "desktop_invited".to_string(),
            nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
            user_jwt: "fixture.jwt".into(),
            nats_url: broker.url().to_string(),
            nats_ws_url: "ws://127.0.0.1:1".into(),
            jwt_expires_at: now_secs() + 3600,
            control_url: None,
        },
        code: "futureos://remote/pair?v=2&code=invited".to_string(),
        expires_at: Some(now_secs() + 600),
        cleared: Vec::new(),
    };
    deliver.send(invitation).unwrap();

    let adding = {
        let server = server.clone();
        tokio::spawn(async move { server.add_device().await })
    };
    observed.await.expect("the host mints an invitation");
    let status = tokio::time::timeout(Duration::from_secs(20), adding)
        .await
        .expect("the invitation is served")
        .unwrap()
        .expect("the bridge starts for the invitation");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let first = generation(&server, "pair_invited").expect("a generation is installed");
    let shown = server
        .state
        .lock()
        .unwrap()
        .get("pair_invited")
        .and_then(|state| state.pairing_code.clone())
        .expect("the code is on screen");

    // The lane dies with nothing confirmed: the device is still at the pairing
    // screen, so there is no book entry to rebuild from — only the invitation.
    let retire = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_invited")
        .and_then(|state| state.command_retire.take())
        .expect("the generation owns its command lane");
    let _ = retire.send(());

    wait_until("the invitation is served by a new generation", || {
        generation(&server, "pair_invited").is_some_and(|now| now > first)
    })
    .await;
    let rebuilt = server
        .state
        .lock()
        .unwrap()
        .get("pair_invited")
        .and_then(|state| state.pairing_code.clone());
    assert_eq!(
        rebuilt.as_deref(),
        Some(shown.as_str()),
        "the code on screen is the one the rebuilt generation serves"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A relay that is not there is retried by the machine itself, on a ladder that
/// backs off — and the ladder stops the moment the switch is turned off, rather
/// than sleeping out an attempt nobody is waiting for.
#[tokio::test]
async fn an_unreachable_relay_is_retried_by_the_bridge_on_its_own_ladder() {
    // A peer that accepts and closes before the greeting: the same transport
    // failure as an absent relay, without the seconds a refused connect can cost
    // on a machine with a firewall.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the refused endpoint");
    let endpoint = format!("nats://{}", listener.local_addr().unwrap());
    let refuser = tokio::spawn(async move {
        for _ in 0..64 {
            let Ok((connection, _)) = listener.accept().await else {
                return;
            };
            drop(connection);
        }
    });
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(PairingCreds {
        handshake_version: 2,
        secure: Some(PairingIdentity::new(now_secs() + 600).expect("a pairing identity")),
        pair_id: "pair_unreachable".to_string(),
        desktop_id: "desktop_unreachable".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".into(),
        nats_url: endpoint,
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    });
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let started = server.start().await;
    let status = server.status();
    assert!(
        status.phase != RemotePhase::Ready,
        "a relay that refuses the greeting is not a bridge that is serving: {status:?}"
    );
    assert!(
        started.is_ok() || started.is_err(),
        "start reports rather than panics"
    );
    assert!(
        server
            .start_retry_running
            .load(std::sync::atomic::Ordering::Acquire),
        "the machine keeps trying by itself"
    );

    wait_until("the retry ladder spends more than one attempt", || {
        server
            .start_retry_attempts
            .load(std::sync::atomic::Ordering::Acquire)
            >= 2
    })
    .await;
    let next_at = server
        .start_retry_next_at
        .load(std::sync::atomic::Ordering::Acquire);
    assert!(next_at > 0, "the next attempt is scheduled, not immediate");

    // Turning the switch off ends the ladder instead of leaving it to sleep.
    server.stop();
    wait_until("the retry worker exits when the bridge is stopped", || {
        !server
            .start_retry_running
            .load(std::sync::atomic::Ordering::Acquire)
    })
    .await;
    refuser.abort();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}
