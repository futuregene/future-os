//! The bridge end to end: a real supervisor, a live broker and a real device.
//!
//! Every other supervisor test in this crate stops at the control plane — who
//! owns the machine, which generation is installed — because there was nothing
//! to connect to. These drive what a phone actually sees: the invitation
//! redeemed over the wire, the sealed declaration that activates the channel,
//! the presence a connected device is sent, and the retirement of a generation
//! when the bridge stops.
use super::pairing_fixture::Phone;
use super::test_support::paired_host;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::json;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A saved pairing pointing at `broker`, with the invitation identity a device
/// redeems.
fn saved_pairing(broker: &FakeBroker, pair_id: &str) -> (PairingCreds, PairingIdentity) {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    let creds = PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: pair_id.to_string(),
        desktop_id: "desktop_fixture".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

/// A bridge that is up: the command lane is subscribed and the start reported
/// Ready.
///
/// Presence is deliberately not waited for here: a generation has no channel key
/// until a device completes the handshake, so a *paired but not connected*
/// bridge publishes nothing on `p.<pair>.presence` and a test that expected a
/// packet at this point would be asserting about a packet the product cannot
/// send.
async fn started(
    broker: &FakeBroker,
    pair_id: &str,
) -> (PairingCreds, PairingIdentity, Arc<Supervisor>) {
    let (creds, identity) = saved_pairing(broker, pair_id);
    let (_host, server) = paired_host(creds.clone());
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(
        status.phase,
        RemotePhase::Ready,
        "a saved pairing that connects over a live broker is Ready, got {:?} ({:?})",
        status.phase,
        status.reason
    );
    assert_eq!(status.pair_id, pair_id);
    broker
        .wait_for_sub(&format!("p.{pair_id}.cmd.>"), Duration::from_secs(10))
        .await;
    (creds, identity, server)
}

/// Nothing is published before a device is on the channel, and the lane that
/// matters is up before start returns.
#[tokio::test]
async fn a_saved_pairing_brings_a_real_bridge_up_and_takes_it_down() {
    let broker = FakeBroker::start().await;
    let (creds, _identity, server) = started(&broker, "pair_live").await;

    {
        let state = server.state.lock().unwrap();
        let live = state.get("pair_live").expect("the generation is installed");
        assert_eq!(live.pair_id, "pair_live");
        assert_eq!(live.desktop_id, creds.desktop_id);
        assert_eq!(live.nats_url, creds.nats_url);
    }
    assert_eq!(server.status().phase, RemotePhase::Ready);
    assert!(broker.connections() >= 1, "the bridge opened a socket");
    assert!(
        broker
            .presented_jwts()
            .iter()
            .any(|jwt| jwt == "fixture.jwt"),
        "the bridge authorized with the pairing's grant"
    );
    assert!(
        broker.published_on("p.pair_live.presence").is_empty(),
        "a generation with no channel key has nothing to seal a presence with"
    );

    let stopped = server.stop();
    assert_eq!(stopped.phase, RemotePhase::Stopped);
    assert!(
        server.state.lock().unwrap().is_empty(),
        "a stopped bridge serves no device"
    );
    server
        .shutdown(Duration::from_secs(2))
        .await
        .expect("shutdown drains its tasks");
    assert!(!server.start().await.unwrap_err().to_string().is_empty());
}

/// A device redeems the invitation over the wire, activates the channel, and a
/// command is answered on it.
#[tokio::test]
async fn a_phone_pairs_over_the_live_bridge_and_is_answered() {
    let broker = FakeBroker::start().await;
    let (creds, identity, server) = started(&broker, "pair_phone").await;

    let mut phone = Phone::paired(&broker, "pair_phone", &creds.desktop_id, &identity).await;
    let reply = phone
        .request("state", json!({ "type": "get_presence" }))
        .await;
    assert_eq!(
        reply["success"], true,
        "get_presence over a sealed channel: {reply}"
    );

    // The presence lane is live only once the channel has a key: the packet is
    // sealed, so before this handshake there is nothing to seal it with.
    broker
        .await_publish("p.pair_phone.presence", |_| true, Duration::from_secs(10))
        .await;

    // The declaration is a fact the bridge recorded, not just a reply: the
    // connection is now the one the publisher addresses.
    assert!(
        server.client_link("pair_phone").present(),
        "the declaration is what proves the device is here"
    );
    server.stop();
}

/// The presence a device is sent names the connection that is actually live.
#[tokio::test]
async fn the_publisher_reaches_the_paired_device() {
    let broker = FakeBroker::start().await;
    let (creds, identity, server) = started(&broker, "pair_presence").await;

    let mut phone = Phone::paired(&broker, "pair_presence", &creds.desktop_id, &identity).await;

    let packet = broker
        .await_publish(
            "p.pair_presence.presence",
            |_| true,
            Duration::from_secs(10),
        )
        .await;
    let body = phone.open_published("p.pair_presence.presence", &packet.payload);
    assert_eq!(body["pairId"], "pair_presence");
    assert!(
        body["bridgeInstanceId"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "the presence names the generation that published it: {body}"
    );
    server.stop();
}

/// The first secure pairing to complete a handshake on a machine whose control
/// pointer names a device this machine no longer has *displaces* that pointer
/// and tells it so — the pointer is stale, so nobody consults it, but a
/// replacement that left it alone would report two controllers.
///
/// The announcement goes to a pair nothing serves, so the only observable half
/// is the move itself plus the presence the device is then sent; the row this
/// closes is the publish call, which a build that skipped it would make
/// unreachable while still passing every assertion about control.
#[tokio::test]
async fn a_first_secure_pairing_displaces_a_pointer_that_names_a_lost_device() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_take");
    let (_host, server) = paired_host(creds.clone());
    server
        .start_requested
        .store(true, std::sync::atomic::Ordering::Release);
    let epoch = server.access.current();
    // An invitation that is still on screen: the device that redeems it has
    // never confirmed a pairing here, which is what makes its handshake a
    // *first* one — an already-paired slot's handshake is a reconnect and
    // deliberately never claims.
    server
        .start_slot(
            SlotPlan {
                creds: creds.clone(),
                pairing_code: Some(
                    "futureos://remote/pair?pairId=pair_take&secret=fixture".to_string(),
                ),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            epoch,
            true,
            false,
        )
        .await
        .expect("the invitation is served");
    // What a process start does when the book still names the device that held
    // control last time and that device is not here.
    server.restore_active(Some("pair_gone".to_string()));
    assert!(
        !server.held_by_another("pair_take"),
        "a pointer with no slot behind it does not hold the machine"
    );

    let mut phone = Phone::paired(&broker, "pair_take", &creds.desktop_id, &identity).await;
    // The claim runs after the handshake's reply; the move is what to wait for.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.active_pair().as_deref() != Some("pair_take") {
        assert!(
            std::time::Instant::now() < deadline,
            "the first secure pairing never displaced the stale pointer (active: {:?})",
            server.active_pair()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        server.in_control("pair_take"),
        "the device that displaced the pointer drives the machine"
    );
    let presence = phone
        .request("state", json!({ "type": "get_presence" }))
        .await;
    assert_eq!(presence["success"], true, "get_presence: {presence}");
    assert_eq!(
        presence["data"]["control"],
        json!("active"),
        "and is told it controls: {presence}"
    );
    drop(phone);
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A stopped bridge stops answering: the phone's next request finds no lane.
#[tokio::test]
async fn a_stopped_bridge_stops_answering_the_phone() {
    let broker = FakeBroker::start().await;
    let (creds, identity, server) = started(&broker, "pair_stop").await;
    let mut phone = Phone::paired(&broker, "pair_stop", &creds.desktop_id, &identity).await;
    assert_eq!(
        phone
            .request("state", json!({ "type": "get_presence" }))
            .await["success"],
        true
    );

    server.stop();
    // `stop` aborts the generation's tasks, so the lane disappears when the
    // socket closes rather than inside `stop`; the bound is what makes "it goes
    // away" an assertion instead of a sleep.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while broker.subscriptions("p.pair_stop.cmd.>") != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the command lane is still subscribed after stop"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let answered = tokio::time::timeout(
        Duration::from_millis(500),
        phone.request("state", json!({ "type": "get_presence" })),
    )
    .await;
    assert!(
        answered.is_err(),
        "a request to a stopped bridge must not be answered, got {:?}",
        answered.map(|reply| reply["success"].clone())
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
