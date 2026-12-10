//! What a host says when there is nothing to say: before it ever started, and
//! while it cannot reach its relay.
//!
//! These are the shapes the desktop UI reads on a cold machine and on a laptop
//! that came back without a network, and both are cases a live-broker fixture
//! cannot produce — one has no runtime at all, the other has a runtime whose
//! connect fails.
use super::test_support::{isolated, paired_host};
use super::*;
use crate::types::{RemoteFailureReason, RemotePhase};
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A port nothing is listening on: bound to get one the kernel will not hand
/// out again, then released.
fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = listener.local_addr().expect("an address").port();
    drop(listener);
    port
}

fn pairing_to(url: String) -> PairingCreds {
    PairingCreds {
        handshake_version: 2,
        secure: Some(crate::secure::PairingIdentity::new(now_secs() + 600).expect("an identity")),
        pair_id: "pair_1".to_string(),
        desktop_id: "desktop_fixture".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: url,
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

#[tokio::test]
async fn a_host_that_never_started_reports_nothing_running_but_still_answers_by_name() {
    let server = isolated();

    let status = server.status();
    assert_eq!(status.phase, RemotePhase::Stopped, "{status:?}");
    assert!(status.reason.is_none(), "{status:?}");
    assert!(status.devices.is_empty(), "{status:?}");
    assert_eq!(status.pair_id, "", "no device is being described");
    assert!(status.credential_expires_at.is_none(), "{status:?}");
    assert!(status.nats_url.is_empty(), "nothing was dialled");

    // A caller that names a device gets no name back while that device is not
    // saved: nothing is running and no slot exists, so there is no row for the
    // pointer to land on and inventing one would describe a pairing the book
    // does not have.
    let focused = server.status_focused(Some("pair_absent"));
    assert_eq!(focused.phase, RemotePhase::Stopped, "{focused:?}");
    assert_eq!(focused.pair_id, "");
    assert!(focused.devices.is_empty(), "{focused:?}");
}

#[tokio::test]
async fn a_relay_that_cannot_be_reached_is_reported_as_reconnecting_and_retried() {
    let port = closed_port();
    let (_host, server) = paired_host(pairing_to(format!("nats://127.0.0.1:{port}")));

    let started = tokio::time::timeout(Duration::from_secs(30), server.start())
        .await
        .expect("a start against a closed port returns rather than hanging");
    let status = started.expect("a start that cannot reach its relay still answers");
    assert_eq!(status.phase, RemotePhase::Reconnecting, "{status:?}");
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::Network),
        "{status:?}"
    );

    // Retrying is a property of the *next* status reads, not of the answer: the
    // retry runs off the start task, and a status that dropped back to the raw
    // failure would flicker the UI into "broken" between attempts.
    let mut saw_retrying = false;
    for _ in 0..100 {
        let seen = server.status();
        if seen.phase == RemotePhase::Reconnecting {
            assert_eq!(seen.reason, Some(RemoteFailureReason::Network), "{seen:?}");
            saw_retrying = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_retrying,
        "the retry loop should keep the machine in Reconnecting"
    );

    // Stopping by request answers with the stopped machine: the caller of stop
    // gets the machine it now has, not the failure that preceded it.
    let stopped = server.stop_gracefully("fixture_stop").await;
    assert_eq!(stopped.phase, RemotePhase::Stopped, "{stopped:?}");
    assert!(stopped.reason.is_none(), "{stopped:?}");
    assert!(stopped.devices.is_empty(), "{stopped:?}");
}

/// A machine that sleeps tells the device in front of it, and comes back to the
/// same device when it wakes.
///
/// This is the one lifecycle transition a phone cannot observe any other way:
/// the socket simply goes quiet, so the desktop owes it a last word saying the
/// machine is asleep rather than gone.
#[tokio::test]
async fn sleeping_tells_the_device_and_waking_brings_the_bridge_back() {
    use super::pairing_fixture::Phone;
    use super::test_support::paired_host;
    use crate::fake_broker::FakeBroker;
    use crate::secure::PairingIdentity;
    use futures::StreamExt;
    use serde_json::json;

    let broker = FakeBroker::start().await;
    let identity = PairingIdentity::new(now_secs() + 600).expect("an identity");
    let creds = PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: "pair_live".to_string(),
        desktop_id: "desktop_fixture".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    let (_host, server) = paired_host(creds);
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    // A device in front of the machine: the notice is sealed to its channel, so
    // a notice that reached a subscriber it was not meant for would still be
    // unreadable — the point of the assertion is that it arrives at all.
    let mut phone = Phone::paired(&broker, "pair_live", "desktop_fixture", &identity).await;
    let declared = phone.declare(json!(["transfer"]), "device_1").await;
    assert!(declared["success"].as_bool().unwrap_or(false), "{declared}");
    let mut presence = phone
        .client
        .subscribe("p.pair_live.presence".to_string())
        .await
        .expect("the phone listens to presence");

    server.handle_system_suspend().await;

    let mut notice = None;
    for _ in 0..200 {
        match tokio::time::timeout(Duration::from_millis(50), presence.next()).await {
            Ok(Some(message)) => {
                let body = phone.open_published("p.pair_live.presence", &message.payload);
                if body["disconnected"].as_bool() == Some(true) {
                    notice = Some(body);
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let notice = notice.expect("the sleeping machine tells the device it is going away");
    assert_eq!(notice["reason"], json!("system_sleep"), "{notice}");
    // The retiring flag is only ever *present* when the pairing really ended:
    // a sleep is not an unpairing, and a device must not read it as one.
    assert!(notice.get("unpaired").is_none(), "{notice}");
    assert_eq!(notice["pairId"], json!("pair_live"), "{notice}");
    assert_eq!(notice["online"], json!(false), "{notice}");

    // While it sleeps the machine is not serving, and the reason names the sleep
    // rather than the network: a laptop lid closing is not a relay fault.
    let asleep = server.status();
    assert!(
        !server.state.lock().unwrap().contains_key("pair_live"),
        "a sleeping machine serves no generation"
    );
    assert_ne!(asleep.phase, RemotePhase::Ready, "{asleep:?}");

    // Waking rebuilds the generation by itself when remote access was on.
    server.handle_system_resume();
    let mut awake = server.status();
    for _ in 0..500 {
        if awake.phase == RemotePhase::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        awake = server.status();
    }
    assert_eq!(awake.phase, RemotePhase::Ready, "{awake:?}");
    broker
        .wait_for_sub("p.pair_live.cmd.>", Duration::from_secs(10))
        .await;
    server.stop();
}

/// A wake that cannot rebuild its grant says so: the machine is not serving, and
/// `reconnect_required` is the one code the page can act on. A wake whose relay
/// is still away must not report success either — the recovery spawn clears its
/// running flag and records the fault.
#[tokio::test]
async fn a_wake_whose_rebuild_fails_asks_for_a_reconnect() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let (host, server) = paired_host(pairing_to(broker.url().to_string()));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    // The rebuild's mint fails locally (a disk that will not write): no relay
    // fault to classify, so the error itself is handed back.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Message("no space left on device".into())));
    server.handle_system_suspend().await;
    server.handle_system_resume();

    let mut waited = 0;
    while waited < 400
        && *server.last_error_code.lock().unwrap() != Some("reconnect_required".to_string())
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    assert_eq!(
        *server.last_error_code.lock().unwrap(),
        Some("reconnect_required".to_string()),
        "a wake that cannot rebuild asks for a reconnect instead of staying silent"
    );
    assert!(
        !server.resume_recovery_running.load(Ordering::Acquire),
        "the recovery spawn owns and clears its running flag"
    );
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// Remote access was never switched on: a wake has nothing to bring back, so it
/// returns before rotating an epoch or spawning a recovery.
#[tokio::test]
async fn a_wake_with_remote_access_off_starts_nothing() {
    use super::test_support::{BridgeExecutor, MemoryHost};

    let server = Supervisor::new(Arc::new(MemoryHost::default()), Arc::new(BridgeExecutor));
    assert!(!server.start_requested.load(Ordering::Acquire));
    server.handle_system_resume();
    assert!(!server.resume_recovery_running.load(Ordering::Acquire));
    assert!(server.state.lock().unwrap().is_empty());
    assert_eq!(*server.last_error_code.lock().unwrap(), None);
}

/// The readiness seam the host fixture uses is a real pause: a start that parks
/// its candidate reports that it got there and installs nothing until released.
#[tokio::test]
async fn a_start_parked_at_readiness_reports_it_and_waits_for_the_release() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let (_host, server) = paired_host(pairing_to(broker.url().to_string()));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    *server.hooks.readiness_pause.lock().unwrap() = Some((entered_tx, release_rx));

    let starting = {
        let server = server.clone();
        tokio::spawn(async move { server.start().await })
    };
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("a parked start says it reached the readiness gate")
        .expect("the gate's sender is alive");
    assert!(
        server.state.lock().unwrap().is_empty(),
        "nothing is installed while the gate is held"
    );
    release_tx.send(()).expect("the gate is still waiting");

    let status = tokio::time::timeout(Duration::from_secs(10), starting)
        .await
        .expect("the released start finishes")
        .expect("the start task did not panic")
        .expect("the host serves the released start");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A wake whose rebuild hits a network fault arms the retry instead of standing
/// down: the answer from `start_once` is `Reconnecting(Network)`, which is the
/// one status the retry worker owns.
#[tokio::test]
async fn a_wake_whose_rebuild_hits_the_network_arms_the_retry() {
    use super::test_support::{MemoryHost, RecoveringExecutor};
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(pairing_to(broker.url().to_string()));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    broker.shutdown();

    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::RemoteTransport(
            "the platform is unreachable".into(),
        )));
    server.handle_system_suspend().await;
    server.handle_system_resume();

    let mut waited = 0;
    while waited < 200 && server.start_retry_since.load(Ordering::Acquire) == 0 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    assert!(
        server.start_retry_running.load(Ordering::Acquire),
        "the retry worker was armed for the network fault"
    );
    assert!(
        server.start_retry_since.load(Ordering::Acquire) != 0,
        "the retry episode starts when the worker does"
    );
    assert!(!server.resume_recovery_running.load(Ordering::Acquire));
    assert_eq!(
        *server.last_error_code.lock().unwrap(),
        Some("network".to_string()),
        "the wake reports the fault it hit, not the sleep it is leaving"
    );
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A catalogue push the endpoint never took is not a delivery: the guard leaves
/// the counters (and the entry that owns them) untouched.
#[tokio::test]
async fn a_catalogue_push_that_was_not_delivered_is_not_counted() {
    use super::test_support::isolated;

    let server = isolated();
    server.note_catalogue_delivery(
        "pair_x",
        crate::secure::Pushed {
            delivered: false,
            plain_bytes: 10,
            compressed_bytes: 5,
            wire_bytes: 7,
        },
        None,
    );
    assert!(
        server.bridge_shared.lock().unwrap().is_empty(),
        "a dropped push creates no delivery record"
    );

    server.note_catalogue_delivery(
        "pair_x",
        crate::secure::Pushed {
            delivered: true,
            plain_bytes: 10,
            compressed_bytes: 5,
            wire_bytes: 7,
        },
        None,
    );
    let shared = server.bridge_shared.lock().unwrap();
    assert_eq!(
        shared["pair_x"]
            .catalogue_compressed_bytes
            .load(Ordering::Acquire),
        5,
        "a delivered push is counted"
    );
}

/// A start that failed on the network and then found the relay consumes the
/// failure episode: the recovery is logged once, and the second start is Ready.
#[tokio::test]
async fn a_start_that_recovers_from_a_network_failure_says_so() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let (host, server) = paired_host(pairing_to(broker.url().to_string()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::RemoteTransport(
            "the relay is away".into(),
        )));
    let first = server
        .start()
        .await
        .expect("a network fault is reported as a status, not an error");
    assert_eq!(first.phase, RemotePhase::Reconnecting, "{first:?}");

    let second = server.start().await.expect("the relay is back");
    assert_eq!(second.phase, RemotePhase::Ready, "{second:?}");
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
