//! The command lane healing itself after the relay goes away and comes back.
//!
//! A bridge that still reports "serving" while nobody is subscribed to
//! `p.<pair>.cmd.>` is a phone whose every request times out behind a full
//! deadline, and `Subscriber::drop` sends no UNSUB — so the loop owns putting its
//! own subscription back. That path only runs when the subscription really ends,
//! which the client's one-reconnect budget makes reachable: take the listener
//! away, and the bridge's own socket closes for good.
use super::pairing_fixture::Phone;
use super::test_support::MemoryHost;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::json;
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

/// One command through the lane, so "the lane works" is a fact and not a count of
/// subscriptions. The fixture host answers business commands with a refusal, which
/// is still an answer — what is asserted is that the request came back at all.
async fn served(phone: &mut Phone) -> serde_json::Value {
    tokio::time::timeout(
        Duration::from_secs(10),
        phone.request("session", json!({ "type": "fixture_ping" })),
    )
    .await
    .expect("the command lane answers rather than timing out")
}

/// The relay goes away, the subscription ends, the relay comes back — and the
/// bridge's own loop has put the lane back before the next device asks.
#[tokio::test]
async fn the_command_lane_puts_itself_back_after_the_relay_returns() {
    let broker = FakeBroker::start().await;
    let url = broker.url().to_string();
    let (creds, identity) = saved_pairing(&broker, "pair_lane");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired(&broker, "pair_lane", &creds.desktop_id, &identity).await;
    let reply = served(&mut phone).await;
    assert!(reply.get("success").is_some(), "the lane answers: {reply}");
    let generation = server
        .state
        .lock()
        .unwrap()
        .get("pair_lane")
        .map(|state| state.generation_id)
        .expect("a generation is installed");

    // The relay restarts. The bridge's own client has one reconnect to spend and
    // nothing to spend it on, so its connection closes and every subscription
    // with it — the state that used to leave the generation deaf.
    broker.shutdown();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let broker = FakeBroker::restart_at(&url).await;

    let deadline = Instant::now() + Duration::from_secs(25);
    while broker.subscriptions("p.pair_lane.cmd.>") == 0 {
        assert!(
            Instant::now() < deadline,
            "the command lane never re-subscribed to a relay that came back"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A device asking now is answered — the subscription is not merely present.
    // The same phone: its channel is the one the pairing established, and a second
    // handshake with a spent invitation is exactly what the host must refuse.
    let reply = served(&mut phone).await;
    assert!(
        reply.get("success").is_some(),
        "the healed lane answers: {reply}"
    );
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_lane")
            .map(|state| state.generation_id),
        Some(generation),
        "the lane healed inside its generation; nothing had to be rebuilt"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
