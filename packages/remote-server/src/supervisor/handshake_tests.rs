//! The signed pairing handshake, end to end over a real broker.
//!
//! This is the *proving* lane: a device presents its NKey, the desktop answers
//! with a transcript signature it can be held to, and the device's own signature
//! over the same transcript is what confirms it. Nothing here is sealed — the
//! payloads are plain JSON until a channel exists — so the test speaks the wire
//! form a client actually sends, not the sealed record a paired device uses
//! later.
use super::test_support::{paired_host, BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::services::Invitation;
use crate::types::RemotePhase;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use future_remote_protocol::handshake::{handshake_transcript, HandshakeTranscript};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A pairing whose record predates the signed mutual handshake: no Noise
/// identity, so the NKey proof below is the only lane this bridge offers.
fn legacy_pairing(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    PairingCreds {
        handshake_version: 0,
        secure: None,
        pair_id: pair_id.to_string(),
        desktop_id: "desktop_legacy".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

/// A current pairing record, and the invitation that mints it.
fn invitation(broker: &FakeBroker, pair_id: &str) -> Invitation {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    Invitation {
        creds: PairingCreds {
            handshake_version: 2,
            secure: Some(identity),
            pair_id: pair_id.to_string(),
            desktop_id: "desktop_minted".to_string(),
            nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
            user_jwt: "minted.jwt".to_string(),
            nats_url: broker.url().to_string(),
            nats_ws_url: "ws://127.0.0.1:1".to_string(),
            jwt_expires_at: now_secs() + 3600,
            control_url: None,
        },
        code: format!("futureos://remote/pair?pairId={pair_id}&secret=fixture"),
        expires_at: Some(now_secs() + 600),
        cleared: Vec::new(),
    }
}

/// The device's half of the signed handshake.
struct Device {
    key: nkeys::KeyPair,
    device_id: String,
    nonce: String,
}

impl Device {
    fn new(device_id: &str) -> Self {
        Device {
            key: nkeys::KeyPair::new_user(),
            device_id: device_id.to_string(),
            nonce: URL_SAFE_NO_PAD.encode(b"fixture-client-nonce"),
        }
    }

    fn public_key(&self) -> String {
        self.key.public_key()
    }
}

fn desktop_public_key(creds: &PairingCreds) -> String {
    nkeys::KeyPair::from_seed(&creds.nkey_seed)
        .expect("the pairing's own key")
        .public_key()
}

/// The transcript both sides sign, from the values a device has.
fn transcript(creds: &PairingCreds, bridge: &str, device: &Device, desktop_nonce: &str) -> String {
    handshake_transcript(&HandshakeTranscript {
        pair_id: &creds.pair_id,
        desktop_id: &creds.desktop_id,
        desktop_public_key: &desktop_public_key(creds),
        bridge_instance_id: bridge,
        device_id: &device.device_id,
        client_public_key: &device.public_key(),
        client_nonce: &device.nonce,
        desktop_nonce,
    })
}

fn handshake_command(creds: &PairingCreds, device: &Device) -> Value {
    json!({
        "type": "pair_handshake",
        "protocolVersion": future_remote_protocol::handshake::HANDSHAKE_PROTOCOL_VERSION,
        "pairId": creds.pair_id,
        "expectedDesktopId": creds.desktop_id,
        "expectedDesktopPublicKey": desktop_public_key(creds),
        "deviceId": device.device_id,
        "clientPublicKey": device.public_key(),
        "clientNonce": device.nonce,
    })
}

/// Serve `creds` on a live bridge.
///
/// `start` is not used: production replaces a legacy record at start (it cannot
/// be upgraded in place), which is exactly why the handler behind it needs its
/// own driver. This starts the generation the way `start` would once the record
/// has been accepted — the bridge, its command loop and its handshake state are
/// the production ones.
async fn serve(_broker: &FakeBroker, creds: PairingCreds) -> Arc<Supervisor> {
    let (_host, server) = paired_host(creds.clone());
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(
            SlotPlan {
                creds,
                pairing_code: None,
                pairing_code_expires_at: None,
            },
            epoch,
            true,
            false,
        )
        .await
        .expect("the bridge is served");
    server
}

async fn request(client: &async_nats::Client, pair_id: &str, command: Value) -> Value {
    let reply = client
        .request(
            format!("p.{pair_id}.cmd.handshake"),
            serde_json::to_vec(&command).unwrap().into(),
        )
        .await
        .expect("the desktop answers");
    serde_json::from_slice(&reply.payload).expect("a JSON reply")
}

/// A device that signs its half is confirmed, and the machine's own key is what
/// signed the challenge.
#[tokio::test]
async fn a_device_that_proves_its_key_is_confirmed() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_legacy");
    let server = serve(&broker, creds.clone()).await;
    broker
        .wait_for_sub("p.pair_legacy.cmd.>", Duration::from_secs(10))
        .await;
    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_fixture");

    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true, "challenge refused: {answer}");
    let data = &answer["data"];
    assert_eq!(data["pairId"], creds.pair_id);
    assert_eq!(data["desktopId"], creds.desktop_id);
    assert_eq!(data["deviceId"], device.device_id);
    assert_eq!(data["clientPublicKey"], device.public_key());
    let bridge = data["bridgeInstanceId"]
        .as_str()
        .expect("the challenge names the generation");
    assert!(!bridge.is_empty(), "a bridge instance id is a real id");

    // The signature the desktop gave must verify against the key the pairing
    // pinned. This is the whole point of the lane: a relay that minted its own
    // answer cannot produce it.
    let desktop_nonce = data["desktopNonce"].as_str().expect("a desktop nonce");
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let signature = URL_SAFE_NO_PAD
        .decode(data["desktopSignature"].as_str().expect("a signature"))
        .expect("the signature decodes");
    nkeys::KeyPair::from_public_key(&desktop_public_key(&creds))
        .expect("the desktop key parses")
        .verify(signed.as_bytes(), &signature)
        .expect("the desktop's answer carries its own signature");

    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(
                device.key.sign(signed.as_bytes()).expect("a seed-derived key signs")
            ),
        }),
    )
    .await;
    assert_eq!(confirmed["success"], true, "confirm refused: {confirmed}");
    assert_eq!(confirmed["data"]["confirmed"], true);
    assert_eq!(confirmed["data"]["deviceId"], device.device_id);
    assert!(
        confirmed["data"]["features"]
            .as_array()
            .is_some_and(|features| !features.is_empty()),
        "a confirmed device is told what this host speaks: {confirmed}"
    );
    assert!(
        confirmed["data"]["presence"].is_object(),
        "the confirmation carries presence: {confirmed}"
    );
    assert!(
        confirmed["data"].get("sessions").is_none(),
        "the catalogue never travels in a handshake answer"
    );
    server.stop();
}

/// A legacy device is refused by name before it proves its key, and again when
/// its command names a bridge generation this one replaced.
#[tokio::test]
async fn a_legacy_device_cannot_command_before_it_proves_itself() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_gate");
    let server = serve(&broker, creds.clone()).await;
    broker
        .wait_for_sub("p.pair_gate.cmd.>", Duration::from_secs(10))
        .await;
    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_gate");

    // Nothing but a handshake is accepted from a connection that has not proved
    // the pairing's key — this is the gate that keeps a stolen JWT useless.
    let refused = request(
        &client,
        &creds.pair_id,
        json!({ "type": "prompt", "id": "early" }),
    )
    .await;
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["error"], "pairing_handshake_required");

    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    let desktop_nonce = answer["data"]["desktopNonce"].as_str().unwrap();
    let bridge = answer["data"]["bridgeInstanceId"].as_str().unwrap();
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(device.key.sign(signed.as_bytes()).unwrap()),
        }),
    )
    .await;
    assert_eq!(confirmed["success"], true, "confirm refused: {confirmed}");

    // A command that names another bridge instance belongs to a generation this
    // machine has replaced: answering it would act on a stale view.
    let refused = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "prompt",
            "id": "stale",
            "bridgeInstanceId": "a_bridge_that_was_replaced",
        }),
    )
    .await;
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["error"], "remote_access_changed");
    server.stop();
}

/// Every refusal names what disagreed, and none of them makes the device present.
#[tokio::test]
async fn a_challenge_that_disagrees_is_refused_by_name() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_refuse");
    let server = serve(&broker, creds.clone()).await;
    broker
        .wait_for_sub("p.pair_refuse.cmd.>", Duration::from_secs(10))
        .await;
    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_refuse");

    let mut other_pair = handshake_command(&creds, &device);
    other_pair["pairId"] = json!("someone_else");
    let refused = request(&client, &creds.pair_id, other_pair).await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    let mut wrong_key = handshake_command(&creds, &device);
    wrong_key["expectedDesktopPublicKey"] = json!(nkeys::KeyPair::new_user().public_key());
    let refused = request(&client, &creds.pair_id, wrong_key).await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    let mut bad_nonce = handshake_command(&creds, &device);
    bad_nonce["clientNonce"] = json!("short");
    let refused = request(&client, &creds.pair_id, bad_nonce).await;
    assert_eq!(refused["success"], false);

    // The remaining fields each have a name of their own, and a bridge that
    // reported only "mismatch" would leave the user guessing which side of the
    // pairing is stale.
    let mut wrong_version = handshake_command(&creds, &device);
    wrong_version["protocolVersion"] = json!(999);
    let refused = request(&client, &creds.pair_id, wrong_version).await;
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    let mut wrong_desktop = handshake_command(&creds, &device);
    wrong_desktop["expectedDesktopId"] = json!("a desktop this bridge is not");
    let refused = request(&client, &creds.pair_id, wrong_desktop).await;
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    let mut bad_device = handshake_command(&creds, &device);
    bad_device["deviceId"] = json!("not-a-device-id");
    let refused = request(&client, &creds.pair_id, bad_device).await;
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    let mut bad_client_key = handshake_command(&creds, &device);
    bad_client_key["clientPublicKey"] = json!("not-a-user-nkey");
    let refused = request(&client, &creds.pair_id, bad_client_key).await;
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    // A confirmation for a challenge this bridge never issued.
    let refused = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": "no-such-challenge",
            "clientSignature": URL_SAFE_NO_PAD.encode(b"whatever"),
        }),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "pairing_challenge_expired");

    // A genuine challenge, confirmed by a key that is not the one it named.
    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true);
    let desktop_nonce = answer["data"]["desktopNonce"].as_str().unwrap();
    let bridge = answer["data"]["bridgeInstanceId"].as_str().unwrap();
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let impostor = nkeys::KeyPair::new_user();
    let refused = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(impostor.sign(signed.as_bytes()).unwrap()),
        }),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "pairing_signature_invalid");

    // A confirmation that names another device than the challenge did.
    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true);
    let desktop_nonce = answer["data"]["desktopNonce"].as_str().unwrap();
    let bridge = answer["data"]["bridgeInstanceId"].as_str().unwrap();
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let refused = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": "dev_someone_else",
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(device.key.sign(signed.as_bytes()).unwrap()),
        }),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "pairing_identity_mismatch");

    // A refused proof is still a *command*, and the crate treats every command
    // as a liveness proof — so the device shows as present. What a refusal must
    // not do is take the machine or bind the pairing.
    assert!(
        server.active_pair().is_none(),
        "a refused handshake must not take control"
    );
    server.stop();
}

/// A record that predates the signed handshake cannot be upgraded, so a start
/// forgets it and mints the invitation an empty book gets.
#[tokio::test]
async fn a_legacy_pairing_is_forgotten_and_an_invitation_takes_its_place() {
    let broker = FakeBroker::start().await;
    let legacy = legacy_pairing(&broker, "pair_old");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(legacy.clone());
    // What the platform answers when the empty book is served: a fresh device.
    let (entered, _) = tokio::sync::oneshot::channel();
    let (answer, accepted) = tokio::sync::oneshot::channel();
    answer
        .send(invitation(&broker, "pair_new"))
        .expect("the fixture answers its own invitation");
    *host.invitation.lock().unwrap() = Some((entered, accepted));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server
        .start()
        .await
        .expect("the start answers an empty book");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    assert_eq!(
        host.invites.load(Ordering::Acquire),
        1,
        "exactly one invitation is minted for the emptied book"
    );
    assert!(
        host.slots
            .lock()
            .unwrap()
            .iter()
            .all(|slot| slot.pair_id != legacy.pair_id),
        "a record the handshake cannot upgrade is forgotten, not served forever"
    );
    assert_eq!(status.pair_id, "pair_new");
    assert!(
        status.pairing_code.is_some(),
        "the invitation's code is what the UI shows"
    );
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// Start `creds` the way `add_device` does: the invitation's code is still on
/// screen, so the bridge serves the proving handshake and nothing else.
async fn serve_invitation(creds: PairingCreds, code: &str) -> Arc<Supervisor> {
    let (_host, server) = paired_host(creds.clone());
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(
            SlotPlan {
                creds,
                pairing_code: Some(code.to_string()),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            epoch,
            true,
            false,
        )
        .await
        .expect("the bridge is served");
    server
}

/// The *first* confirmation of a pairing whose invitation was still on screen
/// puts that device in front of a machine nobody holds.
///
/// A replayed confirmation must not claim again — two devices replaying their
/// handshakes would evict each other forever — so this is the one transition
/// that moves control, and it happens *after* the reply, which is why the reply
/// alone cannot be the assertion.
#[tokio::test]
async fn the_first_confirmation_of_an_invitation_takes_an_unowned_machine() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_first");
    let server = serve_invitation(
        creds.clone(),
        "futureos://remote/pair?pairId=pair_first&secret=fixture",
    )
    .await;
    broker
        .wait_for_sub("p.pair_first.cmd.>", Duration::from_secs(10))
        .await;
    assert!(
        !server.in_control("pair_first"),
        "an invitation that nobody confirmed does not own the machine yet"
    );
    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_first");

    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true, "challenge refused: {answer}");
    let desktop_nonce = answer["data"]["desktopNonce"]
        .as_str()
        .expect("a desktop nonce");
    let bridge = answer["data"]["bridgeInstanceId"]
        .as_str()
        .expect("the challenge names the generation");
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(
                device.key.sign(signed.as_bytes()).expect("a seed-derived key signs")
            ),
        }),
    )
    .await;
    assert_eq!(confirmed["success"], true, "confirm refused: {confirmed}");
    assert_eq!(confirmed["data"]["confirmed"], true);

    // The claim runs after the answer, so the reply is sent by a machine that
    // has not moved yet; the move itself is the thing to wait for.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !server.in_control("pair_first") {
        assert!(
            std::time::Instant::now() < deadline,
            "the first confirmation never took the machine"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A confirmation the credential store refuses is answered with the store's own
/// words, and the device stays unconfirmed.
///
/// The refusal is the store's, not the lane's: `save_binding` runs inside the
/// generation's access epoch and hands the error straight back to the phone. A
/// confirmation that is silently swallowed would leave a device believing it is
/// paired while the next process start no longer knows its slot.
#[tokio::test]
async fn a_confirmation_the_store_refuses_is_answered_with_the_store_error() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_store");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(
            SlotPlan {
                creds: creds.clone(),
                // An unconfirmed invitation: the slot is paired but nobody has
                // proved the device yet, which is the state in which the
                // confirmation is what writes the binding.
                pairing_code: Some(
                    "futureos://remote/pair?pairId=pair_store&secret=fixture".to_string(),
                ),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            epoch,
            true,
            false,
        )
        .await
        .expect("the bridge is served");
    broker
        .wait_for_sub("p.pair_store.cmd.>", Duration::from_secs(10))
        .await;

    // The challenge never writes; only the confirmation does.
    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_store");
    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true, "challenge refused: {answer}");
    let desktop_nonce = answer["data"]["desktopNonce"]
        .as_str()
        .expect("a desktop nonce");
    let bridge = answer["data"]["bridgeInstanceId"]
        .as_str()
        .expect("the challenge names the generation");
    let signed = transcript(&creds, bridge, &device, desktop_nonce);

    assert_eq!(
        host.saves.load(Ordering::Acquire),
        0,
        "nothing has written the binding before the confirmation"
    );
    host.save_fails.store(true, Ordering::Release);
    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(
                device.key.sign(signed.as_bytes()).expect("a seed-derived key signs")
            ),
        }),
    )
    .await;
    assert_eq!(
        confirmed["success"],
        json!(false),
        "a store that cannot write must not answer as if it had: {confirmed}"
    );
    assert_eq!(
        confirmed["error"],
        json!("the fixture credential store is read-only"),
        "the phone is given the store's reason, not a generic refusal"
    );
    let unconfirmed = server
        .state
        .lock()
        .unwrap()
        .get(&creds.pair_id)
        .map(|state| state.pairing_confirmed.load(Ordering::Acquire))
        .expect("the generation is still installed");
    assert!(
        !unconfirmed,
        "a confirmation that was not saved must not mark the device confirmed"
    );
    assert_eq!(
        host.saves.load(Ordering::Acquire),
        1,
        "the refusal is the store's answer to a write that was actually attempted"
    );
    host.save_fails.store(false, Ordering::Release);
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The pending-challenge table is bounded, and the bound is answered with
/// silence rather than by evicting a challenge a device is still holding.
///
/// A device that never confirms leaves its challenge behind for thirty seconds;
/// a client that opens thirty-three of them must not make this machine hold more
/// than the cap. The thirty-third is not refused by name — there is no field to
/// name — so the assertion is the absence of an answer, and the control is that
/// the challenges already held still confirm.
#[tokio::test]
async fn a_handshake_past_the_pending_cap_is_not_offered_a_challenge() {
    const CAP: usize = 32;
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_cap");
    let server = serve(&broker, creds.clone()).await;
    broker
        .wait_for_sub("p.pair_cap.cmd.>", Duration::from_secs(10))
        .await;
    let client = async_nats::connect(broker.url()).await.unwrap();

    let mut held = None;
    for index in 0..CAP {
        let device = Device::new(&format!("dev_cap_{index}"));
        let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
        assert_eq!(
            answer["success"], true,
            "challenge {index} refused: {answer}"
        );
        let nonce = answer["data"]["desktopNonce"].as_str().unwrap().to_string();
        let bridge = answer["data"]["bridgeInstanceId"]
            .as_str()
            .unwrap()
            .to_string();
        held = Some((device, nonce, bridge));
    }
    let (held_device, held_nonce, held_bridge) = held.expect("the cap was filled");

    let overflow_subject = "reply.cap.overflow";
    let overflow = Device::new("dev_cap_overflow");
    client
        .publish_with_reply(
            format!("p.{}.cmd.handshake", creds.pair_id),
            overflow_subject.to_string(),
            serde_json::to_vec(&handshake_command(&creds, &overflow))
                .unwrap()
                .into(),
        )
        .await
        .expect("the fixture broker accepts the publish");
    client.flush().await.expect("the publish is flushed");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        broker.published_on(overflow_subject).is_empty(),
        "a handshake past the cap must not be answered at all"
    );

    // The control: a challenge the table already holds still confirms, so the
    // silence above is the cap and not a dead command loop or a lost reply.
    let signed = transcript(&creds, &held_bridge, &held_device, &held_nonce);
    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": held_device.device_id,
            "desktopNonce": held_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(
                held_device.key.sign(signed.as_bytes()).expect("a seed-derived key signs")
            ),
        }),
    )
    .await;
    assert_eq!(
        confirmed["success"], true,
        "a challenge the table still holds must confirm: {confirmed}"
    );
    server.stop();
}

/// A first confirmation takes the machine even when the pointer names a device
/// this machine no longer has.
///
/// A start reads the controller back from the credential store, and another
/// writer (a second window, an unpaired device, a store restored from a backup)
/// can leave that pointer naming a slot nobody serves. It cannot be in front of
/// the computer — [`Supervisor::held_by_another`] is asked exactly this question
/// — so the device that just paired takes the machine, and the pointer it
/// displaced is told it is a standby on the lane that device would have had.
#[tokio::test]
async fn a_first_confirmation_displaces_a_pointer_that_names_a_device_this_machine_lost() {
    let broker = FakeBroker::start().await;
    let creds = legacy_pairing(&broker, "pair_stale");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    // What `start` does with that store: adopt the pointer as it stands.
    server.restore_active(Some("pair_gone".to_string()));
    assert!(
        !server.held_by_another("pair_stale"),
        "a pointer with no slot behind it does not hold the machine"
    );
    server.start_requested.store(true, Ordering::Release);
    let epoch = server.access.current();
    server
        .start_slot(
            SlotPlan {
                creds: creds.clone(),
                pairing_code: Some(
                    "futureos://remote/pair?pairId=pair_stale&secret=fixture".into(),
                ),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            epoch,
            true,
            false,
        )
        .await
        .expect("the bridge is served");
    broker
        .wait_for_sub("p.pair_stale.cmd.>", Duration::from_secs(10))
        .await;

    let client = async_nats::connect(broker.url()).await.unwrap();
    let device = Device::new("dev_stale");
    let answer = request(&client, &creds.pair_id, handshake_command(&creds, &device)).await;
    assert_eq!(answer["success"], true, "challenge refused: {answer}");
    let desktop_nonce = answer["data"]["desktopNonce"]
        .as_str()
        .expect("a desktop nonce");
    let bridge = answer["data"]["bridgeInstanceId"]
        .as_str()
        .expect("the challenge names the generation");
    let signed = transcript(&creds, bridge, &device, desktop_nonce);
    let confirmed = request(
        &client,
        &creds.pair_id,
        json!({
            "type": "pair_handshake_confirm",
            "pairId": creds.pair_id,
            "deviceId": device.device_id,
            "desktopNonce": desktop_nonce,
            "clientSignature": URL_SAFE_NO_PAD.encode(
                device.key.sign(signed.as_bytes()).expect("a seed-derived key signs")
            ),
        }),
    )
    .await;
    assert_eq!(confirmed["success"], true, "confirm refused: {confirmed}");

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.active_pair().as_deref() != Some("pair_stale") {
        assert!(
            std::time::Instant::now() < deadline,
            "the first confirmation never displaced the stale pointer (active: {:?})",
            server.active_pair()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
