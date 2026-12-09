//! What a device is told when it leaves: unpaired from this machine, disconnected
//! from it, superseded by another device, or removed while a second device stays.
//!
//! Every one of these publishes on the departing device's own channel, and the
//! only reader that can confirm it is the device itself — so the assertion is the
//! packet opened with that device's sealed channel, not the fact that a publish
//! happened.
use super::pairing_fixture::Phone;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::{json, Value};
use std::time::Duration;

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

/// Wait for a packet on `subject` that `accepts` describes, and open it.
///
/// Presence carries the liveness beat as well as the departure, so the subject
/// alone answers the wrong question: what matters is the packet that says this
/// device is gone.
async fn departure(
    broker: &FakeBroker,
    phone: &mut Phone,
    subject: &str,
    accepts: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let packets = broker.published_on(subject);
        for packet in packets.iter().rev() {
            let opened = phone.open_published(subject, &packet.payload);
            if accepts(&opened) {
                return opened;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no departure packet on {subject} within the guard; the last one was {:?}",
            packets
                .last()
                .map(|packet| phone.open_published(subject, &packet.payload))
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Unpairing the machine tells the device it is gone, and leaves nothing behind:
/// no device record, no controller, and a status that describes a machine with no
/// pairing at all.
#[tokio::test]
async fn unpairing_tells_the_device_it_was_removed_and_clears_the_machine() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_unpair");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired(&broker, "pair_unpair", &creds.desktop_id, &identity).await;

    let subject = "p.pair_unpair.presence";
    let removed = server.unpair().await.expect("the machine is unpaired");
    let _ = removed;
    let gone = departure(&broker, &mut phone, subject, |packet| {
        packet["unpaired"] == json!(true)
    })
    .await;
    assert_eq!(gone["online"], json!(false), "{gone}");
    assert_eq!(gone["pairId"], "pair_unpair");

    assert!(host.slots.lock().unwrap().is_empty(), "the book is cleared");
    let status = server.status();
    assert_ne!(status.phase, RemotePhase::Ready, "{status:?}");

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// Disconnecting a device is not unpairing it: the device is told it is
/// disconnected, the machine stops serving it, and the pairing stays on disk so
/// the same device takes the machine back when it reconnects.
#[tokio::test]
async fn disconnecting_a_device_keeps_its_pairing_and_releases_control() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_disconnect");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired(&broker, "pair_disconnect", &creds.desktop_id, &identity).await;
    server.remember_device("pair_disconnect");
    *server.active.lock().unwrap() = Some("pair_disconnect".to_string());

    let subject = "p.pair_disconnect.presence";
    let told = server
        .disconnect_device("pair_disconnect")
        .await
        .expect("a connected device is disconnected");
    let gone = departure(&broker, &mut phone, subject, |packet| {
        packet["disconnected"] == json!(true)
    })
    .await;
    assert_eq!(gone["reason"], "disconnected", "{gone}");
    assert_eq!(gone["unpaired"], json!(false), "{gone}");
    let _ = told;

    assert!(
        server.active.lock().unwrap().is_none(),
        "a disconnected device holds nothing"
    );
    assert_eq!(
        host.slots.lock().unwrap().len(),
        1,
        "the pairing is untouched — this device may take the machine back"
    );

    // A device this machine is not serving cannot be disconnected: saying so is
    // more useful than a silent success that hides a typo.
    let refused = server.disconnect_device("pair_disconnect").await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("device_offline")),
        "{refused:?}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// Taking the machine from another device: the newcomer is told it is active and
/// the one it displaced is told it is on standby — on its own channel, which is
/// the only place that device can read it.
#[tokio::test]
async fn takeover_supersedes_the_device_that_held_the_machine() {
    let broker = FakeBroker::start().await;
    let (creds_a, identity_a) = saved_pairing(&broker, "pair_holder");
    let (creds_b, identity_b) = saved_pairing(&broker, "pair_claimant");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds_a.clone());
    host.slots.lock().unwrap().push(creds_b.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    // Two physical devices: the desktop retires an older pairing of the *same*
    // device, so two phones that both call themselves one device is a fixture
    // describing a bug rather than a machine with two devices in front of it.
    let mut holder = Phone::paired_with_device(
        &broker,
        "pair_holder",
        &creds_a.desktop_id,
        &identity_a,
        json!([]),
        "device_holder",
    )
    .await;
    let mut claimant = Phone::paired_with_device(
        &broker,
        "pair_claimant",
        &creds_b.desktop_id,
        &identity_b,
        json!([]),
        "device_claimant",
    )
    .await;
    server.remember_device("pair_holder");
    *server.active.lock().unwrap() = Some("pair_holder".to_string());

    server
        .takeover("pair_claimant")
        .await
        .expect("a connected device can take the machine");

    let active = departure(
        &broker,
        &mut claimant,
        "p.pair_claimant.state.control",
        |packet| packet["control"] == json!("active"),
    )
    .await;
    assert_eq!(active["pairId"], "pair_claimant");
    let standby = departure(
        &broker,
        &mut holder,
        "p.pair_holder.state.control",
        |packet| packet["control"] == json!("standby"),
    )
    .await;
    assert_eq!(standby["pairId"], "pair_holder");
    assert_eq!(
        server.active_pair().as_deref(),
        Some("pair_claimant"),
        "the newcomer drives the machine"
    );

    // A device this machine is not serving cannot take anything.
    let refused = server.takeover("pair_absent").await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("device_offline")),
        "{refused:?}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// Removing one of two devices leaves the other paired, and gives it the machine:
/// a machine that dropped a device in front of the person using it does not
/// become controllerless while the only remaining device is sitting right there.
#[tokio::test]
async fn removing_the_controlling_slot_hands_the_machine_to_the_remaining_device() {
    let broker = FakeBroker::start().await;
    let (creds_a, identity_a) = saved_pairing(&broker, "pair_first");
    let (creds_b, identity_b) = saved_pairing(&broker, "pair_second");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds_a.clone());
    host.slots.lock().unwrap().push(creds_b.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut first = Phone::paired_with_device(
        &broker,
        "pair_first",
        &creds_a.desktop_id,
        &identity_a,
        json!([]),
        "device_first",
    )
    .await;
    let _second = Phone::paired_with_device(
        &broker,
        "pair_second",
        &creds_b.desktop_id,
        &identity_b,
        json!([]),
        "device_second",
    )
    .await;
    server.remember_device("pair_first");
    server.remember_device("pair_second");
    *server.active.lock().unwrap() = Some("pair_first".to_string());

    server
        .unpair_slot("pair_first")
        .await
        .expect("the slot is removed");
    let told = departure(&broker, &mut first, "p.pair_first.presence", |packet| {
        packet["unpaired"] == json!(true)
    })
    .await;
    assert_eq!(told["pairId"], "pair_first");

    let book: Vec<String> = host
        .slots
        .lock()
        .unwrap()
        .iter()
        .map(|slot| slot.pair_id.clone())
        .collect();
    assert_eq!(
        book,
        vec!["pair_second"],
        "only the removed slot left the book"
    );
    assert_eq!(
        server.active_pair().as_deref(),
        Some("pair_second"),
        "the device left on this machine takes it over"
    );

    // A pair id this machine still serves but the book no longer lists is an
    // invitation nobody claimed (or a removal being torn down): there is no
    // credential to revoke, so the platform row it minted is queued for deletion
    // by id instead of being left to hold a slot of the per-desktop cap until it
    // expires.
    host.slots.lock().unwrap().clear();
    server
        .unpair_slot("pair_second")
        .await
        .expect("a served slot with no book entry is removed");
    assert!(
        host.revoked_invitations
            .lock()
            .unwrap()
            .contains(&"pair_second".to_string()),
        "the platform is asked to retire the row this process was serving"
    );

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
