//! The command channel: deduplication, control arbitration between two devices,
//! departure and a phone-initiated unpair — all over a live connection.
//!
//! These are the paths a user drives from a phone. Each one answers on the wire,
//! so a test can read the decision the desktop actually made rather than a
//! function's return value.
use super::pairing_fixture::Phone;
use super::test_support::MemoryHost;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn pairing(
    broker: &FakeBroker,
    pair_id: &str,
    desktop_id: &str,
) -> (PairingCreds, PairingIdentity) {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    let creds = PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: pair_id.to_string(),
        desktop_id: desktop_id.to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

async fn wait_true(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A machine serving two devices, both connected.
async fn two_devices(
    broker: &FakeBroker,
    controller: &str,
) -> (
    Arc<MemoryHost>,
    Arc<Supervisor>,
    Phone,
    Phone,
    PairingIdentity,
    PairingIdentity,
) {
    let (first, first_identity) = pairing(broker, "pair_a", "desktop_two");
    let (second, second_identity) = pairing(broker, "pair_b", "desktop_two");
    let host = Arc::new(MemoryHost::default());
    {
        let mut slots = host.slots.lock().unwrap();
        slots.push(first.clone());
        slots.push(second.clone());
    }
    *host.active.lock().unwrap() = Some(controller.to_string());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server
        .start()
        .await
        .expect("the bridge serves both devices");
    broker
        .wait_for_sub("p.pair_a.cmd.>", Duration::from_secs(10))
        .await;
    broker
        .wait_for_sub("p.pair_b.cmd.>", Duration::from_secs(10))
        .await;
    let a = Phone::paired_with_device(
        broker,
        "pair_a",
        "desktop_two",
        &first_identity,
        json!([]),
        "dev_a",
    )
    .await;
    let b = Phone::paired_with_device(
        broker,
        "pair_b",
        "desktop_two",
        &second_identity,
        json!([]),
        "dev_b",
    )
    .await;
    (host, server, a, b, first_identity, second_identity)
}

/// The same command id twice is answered from the cache: a phone that retries
/// after a flaky reply must not run the prompt twice.
#[tokio::test]
async fn the_same_command_id_is_answered_once() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = pairing(&broker, "pair_once", "desktop_once");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_once".to_string());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server.start().await.expect("the bridge starts");
    let mut phone = Phone::paired(&broker, "pair_once", "desktop_once", &identity).await;

    let command = json!({
        "type": "prompt",
        "id": "cmd_once",
        "pairId": "pair_once",
        "sessionId": "s1",
        "message": "hello",
    });
    let first = phone.request("cmd", command.clone()).await;
    let second = phone.request("cmd", command).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        1,
        "a retried command id must not reach the host twice"
    );
    assert_eq!(
        first["success"], second["success"],
        "the cached reply is the same answer: {first} vs {second}"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A standby device that asks for the machine gets it, and both ends are told on
/// their own channel.
#[tokio::test]
async fn a_standby_device_takes_the_machine_from_the_controller() {
    let broker = FakeBroker::start().await;
    let (_host, server, mut a, mut b, _id_a, _id_b) = two_devices(&broker, "pair_a").await;
    // `a` holds the machine; `b` asks for it.
    let claimed = b.request("cmd", json!({ "type": "takeover" })).await;
    assert_eq!(claimed["success"], true, "{claimed}");
    assert_eq!(claimed["data"]["control"], "active");
    assert_eq!(
        claimed["data"]["changed"], true,
        "the machine moved: {claimed}"
    );
    assert_eq!(claimed["data"]["previous"], "pair_a");
    assert_eq!(server.active_pair().as_deref(), Some("pair_b"));

    // A second ask changes nothing and says so — a device already driving must
    // not read `changed: false` as a refusal.
    let again = b.request("cmd", json!({ "type": "takeover" })).await;
    assert_eq!(again["data"]["changed"], false);
    assert_eq!(again["data"]["previous"], Value::Null);

    // The device that lost the machine is told on its own channel, which is the
    // only place its client learns it is a standby now.
    let notice = broker
        .await_publish("p.pair_a.state.control", |_| true, Duration::from_secs(10))
        .await;
    let body = a.open_published("p.pair_a.state.control", &notice.payload);
    assert_eq!(body["control"], "standby");
    assert_eq!(body["pairId"], "pair_a");

    // The winner is told the same thing about itself, so it stops reading
    // control back from the next heartbeat.
    let granted = broker
        .await_publish("p.pair_b.state.control", |_| true, Duration::from_secs(10))
        .await;
    let body = b.open_published("p.pair_b.state.control", &granted.payload);
    assert_eq!(body["control"], "active");
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A device that leaves for good gives up the machine; one that only went to the
/// background does not.
#[tokio::test]
async fn a_departing_device_gives_up_the_machine() {
    let broker = FakeBroker::start().await;
    let (_host, server, mut a, _b, _id_a, _id_b) = two_devices(&broker, "pair_a").await;
    assert_eq!(server.active_pair().as_deref(), Some("pair_a"));

    // Backgrounded: it stops being present, but it keeps the machine.
    let left = a
        .request(
            "cmd",
            json!({ "type": "client_disconnect", "reason": "background" }),
        )
        .await;
    assert_eq!(left["success"], true, "{left}");
    wait_true("the device to stop being present", || {
        !server.client_link("pair_a").present()
    })
    .await;
    assert_eq!(
        server.active_pair().as_deref(),
        Some("pair_a"),
        "a suspended phone is not a user who quit"
    );

    // Back, then gone for good: the pointer is released and the other device may
    // take the machine.
    a.request("cmd", json!({ "type": "client_presence" })).await;
    let left = a
        .request(
            "cmd",
            json!({ "type": "client_disconnect", "reason": "disconnected" }),
        )
        .await;
    assert_eq!(left["success"], true, "{left}");
    // The pointer is released and, with exactly one other device actually in
    // front of the machine, that device takes it: leaving the machine
    // uncontrolled because one phone stopped is not the product rule.
    wait_true(
        "the machine to move to the device that is still here",
        || server.active_pair().as_deref() == Some("pair_b"),
    )
    .await;
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A standby device is served its own liveness and nothing else: it may not run
/// a business command, and the machine's catalogue is not handed to it.
#[tokio::test]
async fn a_standby_device_is_told_it_is_standby_and_cannot_command() {
    let broker = FakeBroker::start().await;
    let (_host, server, _a, mut b, _id_a, _id_b) = two_devices(&broker, "pair_a").await;

    // The business arm stops before any handler: a standby device has no
    // authority over this machine, and that is decided here, not by the phone.
    let refused = b
        .request("cmd", json!({ "type": "prompt", "id": "standby_prompt" }))
        .await;
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["error"], "superseded");

    // Asking for presence is one of the commands a standby device may speak —
    // and the answer is the light one: who holds the machine, with no
    // catalogue attached.
    let presence = b.request("cmd", json!({ "type": "get_presence" })).await;
    assert_eq!(presence["success"], true, "{presence}");
    assert_eq!(presence["data"]["control"], "standby");
    assert_eq!(presence["data"]["holder"]["pairId"], "pair_a");
    assert!(
        presence["data"].get("sessions").is_none(),
        "the catalogue belongs to the machine, not to a device sitting beside it: {presence}"
    );

    // A departure that gives no reason is still logged, as `unknown` rather
    // than as a blank field.
    let left = b
        .request("cmd", json!({ "type": "client_disconnect" }))
        .await;
    assert_eq!(left["success"], true, "{left}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// Unpairing from the phone removes that device — not the machine, and not the
/// other paired device.
#[tokio::test]
async fn unpairing_from_the_phone_removes_only_that_device() {
    let broker = FakeBroker::start().await;
    let (host, server, mut a, _b, _id_a, _id_b) = two_devices(&broker, "pair_a").await;

    let reply = a.request("cmd", json!({ "type": "unpair" })).await;
    assert_eq!(reply["success"], true, "{reply}");
    wait_true("the device to leave the pairing book", || {
        host.slots
            .lock()
            .unwrap()
            .iter()
            .all(|slot| slot.pair_id != "pair_a")
    })
    .await;
    assert!(
        host.slots
            .lock()
            .unwrap()
            .iter()
            .any(|slot| slot.pair_id == "pair_b"),
        "the other paired device keeps its credential"
    );
    assert_eq!(
        server.active_pair().as_deref(),
        Some("pair_b"),
        "the remaining device is promoted rather than leaving the machine uncontrolled"
    );

    // A device that is no longer paired cannot serve commands on this machine.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.state.lock().unwrap().contains_key("pair_a") {
        assert!(
            std::time::Instant::now() < deadline,
            "the unpaired device's generation is torn down"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A cached reply is retired when its TTL elapses, and the retry then executes.
///
/// The TTL is a property of the entry — a read past it replaces the slot on the
/// spot — *and* a background timer reclaims it. This drives the timer: the TTL is
/// short enough to watch, the map is read on the connection the command loop is
/// serving, and nothing but that timer can empty it (the phone does not send a
/// second command until the map is already empty).
#[tokio::test]
async fn a_cached_reply_is_retired_when_its_ttl_elapses() {
    use crate::commands::test_support::reply_slot_count;

    let broker = FakeBroker::start().await;
    let (creds, identity) = pairing(&broker, "pair_ttl", "desktop_ttl");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_ttl".to_string());
    let server = Supervisor::new(
        host.clone(),
        Arc::new(super::test_support::QuickReplyExecutor(
            Duration::from_millis(150),
        )),
    );
    server.start().await.expect("the bridge starts");
    let mut phone = Phone::paired(&broker, "pair_ttl", "desktop_ttl", &identity).await;

    let slots = server
        .bridge_shared
        .lock()
        .unwrap()
        .get("pair_ttl")
        .expect("the connection keeps its reply slots")
        .reply_slots
        .clone();
    let command = json!({
        "type": "prompt",
        "id": "cmd_ttl",
        "pairId": "pair_ttl",
        "sessionId": "s1",
        "message": "hello",
    });
    let first = phone.request("cmd", command.clone()).await;
    // The fixture host answers this command with its own refusal, which is all
    // this test needs: what matters is *how often* it was asked.
    assert_eq!(
        first["error"],
        json!("unused fixture business"),
        "got: {first}"
    );
    assert_eq!(host.business_calls.load(Ordering::Acquire), 1);
    assert_eq!(
        reply_slot_count(&slots),
        1,
        "the executing delivery owns the slot's expiry"
    );

    wait_true("the reply TTL retires the slot", || {
        reply_slot_count(&slots) == 0
    })
    .await;

    // The same id now has to execute again: the cached answer is gone, so the
    // phone's retry reaches the host a second time.
    let second = phone.request("cmd", command).await;
    assert_eq!(
        second, first,
        "the answer is the host's own, whether it came from the cache or a second run"
    );
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        2,
        "a retry past the TTL executes instead of receiving the retired answer"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A plaintext command on a sealed connection is refused by the handshake stage,
/// not served, and the refusal is recorded once and sent back to the client.
///
/// This is the client that speaks the wrong lane: it holds a current pairing but
/// sends a bare JSON document where the bridge expects a Noise message. The
/// refusal is the one fact this path leaves behind — the phone only knows the
/// desktop would not authenticate.
#[tokio::test]
async fn a_plaintext_command_on_a_sealed_connection_is_refused_by_the_handshake() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = pairing(&broker, "pair_plain", "desktop_plain");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_plain".to_string());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server.start().await.expect("the bridge starts");
    let _phone = Phone::paired(&broker, "pair_plain", "desktop_plain", &identity).await;

    let reply_subject = "reply.plaintext_refused";
    let client = async_nats::connect(broker.url())
        .await
        .expect("the fixture broker accepts a second client");
    let reply = client
        .request(
            "p.pair_plain.cmd.handshake".to_string(),
            serde_json::to_vec(&json!({
                "type": "secure_open",
                "pairing": true,
                // Not a Noise message: the stage that reads it refuses here.
                "message": "AAAA",
            }))
            .expect("the command serializes")
            .into(),
        )
        .await
        .expect("the desktop answers a refusal");
    let body: Value = serde_json::from_slice(&reply.payload).expect("a JSON reply");
    assert_eq!(body["success"], json!(false), "got: {body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "the refusal names its cause: {body}"
    );
    assert_eq!(
        body["data"],
        Value::Null,
        "a refused handshake mints nothing: {body}"
    );
    // Nothing reached the host: the command lane never routed it as business.
    assert_eq!(host.business_calls.load(Ordering::Acquire), 0);
    let _ = reply_subject;
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
