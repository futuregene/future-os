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
    use super::fake_broker::FakeBroker;
    use super::pairing_fixture::Phone;
    use super::test_support::paired_host;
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
