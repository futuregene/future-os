//! This crate's real `connect` against a real desktop.
//!
//! The phone half has never had a peer to talk to: the handshake, the sealed
//! command lane and the presence subscription only run against a host that
//! answers them, so this drives the production client against the production
//! host protocol — the desktop end is `future_remote_server::secure::Transport`,
//! the same type the bridge uses, over the same in-process broker.
use crate::credentials::{PeerCreds, PeerIdentity};
use crate::session::{self, ConnectionOptions};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use future_remote_server::fake_broker::FakeBroker;
use future_remote_server::secure::{HandshakeHost, PairingIdentity, Transport};
use future_remote_server::PairingCreds;
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// What the host side of a handshake needs: somewhere to record the binding and
/// the presence it will seal into the confirmation.
struct FixtureHost;
impl HandshakeHost for FixtureHost {
    fn save_binding(&self, _creds: &PairingCreds) -> Result<(), future_remote_server::Error> {
        Ok(())
    }
    fn presence(&self, pair_id: &str, bridge: &str) -> Value {
        json!({
            "pairId": pair_id,
            "bridgeInstanceId": bridge,
            "online": true,
            "control": "active",
            "agentAvailable": true,
            "devices": [{ "pairId": pair_id, "online": true, "control": "active" }],
        })
    }
}

/// A desktop answering `p.<pair>.cmd.>`: unsealed handshake legs, then the
/// sealed lane once a device's channel is live.
async fn desktop(broker: &FakeBroker, creds: PairingCreds) -> Arc<Transport> {
    let transport = Arc::new(Transport::new(&creds, Arc::new(FixtureHost)));
    let pair_id = creds.pair_id.clone();
    let client = async_nats::connect(broker.url())
        .await
        .expect("the desktop connects to the fixture broker");
    let mut lane = client
        .subscribe(format!("p.{pair_id}.cmd.>"))
        .await
        .expect("the lane subscribes");
    broker
        .wait_for_sub(&format!("p.{pair_id}.cmd.>"), Duration::from_secs(5))
        .await;
    let answering = transport.clone();
    tokio::spawn(async move {
        while let Some(message) = lane.next().await {
            let payload = message.payload.to_vec();
            let subject = message.subject.to_string();
            let reply_to = message.reply.clone();
            if payload.first() == Some(&b'{') {
                let body = match answering.handshake(&payload, "bridge_fixture") {
                    Ok(data) => json!({ "success": true, "data": data }),
                    Err(error) => json!({ "success": false, "error": error.to_string() }),
                };
                if let Some(reply_to) = reply_to {
                    let bytes = serde_json::to_vec(&body).expect("the handshake reply encodes");
                    let _ = client.publish(reply_to, bytes.into()).await;
                }
                continue;
            }
            let Ok((plain, reply)) = answering.open(&subject, &payload) else {
                continue;
            };
            let command: Value = serde_json::from_slice(&plain).unwrap_or(Value::Null);
            // `secure_ready` is what commits the candidate channel on the host
            // side; until it arrives the sealed lane is not live for anything
            // else, which is why it is answered with a plain acknowledgement.
            if command["type"] == "secure_ready" {
                let _ = answering.activate(&reply);
            }
            let body = json!({ "success": true, "data": { "served": true } });
            if let Some(reply_to) = reply_to {
                if let Ok(sealed) = reply.seal(&serde_json::to_vec(&body).expect("encodes")) {
                    let _ = client.publish(reply_to, sealed.into()).await;
                }
            }
        }
    });
    transport
}

/// The credentials of one fresh invitation, from each side, plus the key the
/// host will have pinned once the pairing completes.
fn pair(broker: &FakeBroker) -> (PairingCreds, PeerCreds, String) {
    let desktop = PairingIdentity::new(now_secs() + 600).expect("an invitation");
    let server = PairingCreds {
        handshake_version: 2,
        secure: Some(desktop.clone()),
        pair_id: "pair_1".to_string(),
        desktop_id: "desktop_fixture".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    let (private, public) = future_remote_crypto::generate_identity().expect("a device identity");
    let phone_key = URL_SAFE_NO_PAD.encode(&public);
    let client = PeerCreds {
        pair_id: "pair_1".to_string(),
        desktop_id: "desktop_fixture".to_string(),
        device_id: "device_1".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        refresh_token: "fixture.refresh".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        token_url: "http://127.0.0.1:1/client/v1/remote/auth/token".to_string(),
        secure: Some(PeerIdentity {
            private_key: URL_SAFE_NO_PAD.encode(private),
            public_key: URL_SAFE_NO_PAD.encode(public),
            peer_public_key: Some(desktop.public_key.clone()),
            secret: desktop.secret.clone(),
        }),
    };
    (server, client, phone_key)
}

fn options() -> ConnectionOptions {
    ConnectionOptions::new("Fixture Phone", "computer").for_loopback_fixture()
}

/// A plaintext fixture endpoint is accepted only on this machine. The switch
/// exists to reach a fixture broker over loopback, so an `http://` URL naming a
/// host off loopback is refused before a socket is opened — otherwise a test
/// build would ship a plaintext transport to the internet.
#[tokio::test]
async fn a_plaintext_fixture_endpoint_off_this_machine_is_refused() {
    let broker = FakeBroker::start().await;
    let (_, mut creds, _) = pair(&broker);
    creds.nats_url = "nats://example.com:4222".to_string();
    let error = match session::connect(&creds, &options()).await {
        Ok(_) => panic!("a non-loopback fixture endpoint must not be dialled"),
        Err(error) => error,
    };
    assert_eq!(error.to_string(), "remote_test_endpoint_not_loopback");
    broker.shutdown();
}

/// A phone redeems its invitation, is confirmed, and is served on the sealed
/// lane — the whole client half of a pairing, through the real handshake.
#[tokio::test]
async fn a_phone_pairs_over_the_invitation_and_is_served_on_the_sealed_lane() {
    let broker = FakeBroker::start().await;
    let (server, client_creds, _phone_key) = pair(&broker);
    let _transport = desktop(&broker, server).await;

    let connected = tokio::time::timeout(
        Duration::from_secs(20),
        session::connect(&client_creds, &options()),
    )
    .await
    .expect("the handshake answers rather than hanging")
    .expect("the invitation pairs");
    assert!(
        connected.consumed_invitation,
        "a first pairing spends the invitation secret, and the caller must drop its copy"
    );
    let session = connected.session;
    assert_eq!(session.pair_id(), "pair_1");
    assert_eq!(session.bridge_instance_id(), "bridge_fixture");
    assert!(session.is_connected(), "the socket is live");
    assert!(
        session
            .features()
            .iter()
            .any(|f| f == "selective_events_v1"),
        "the host confirmed the features the phone declared: {:?}",
        session.features()
    );
    assert!(
        session.agent_available(),
        "the confirmation's presence says the machine has an agent, control {:?}",
        session.control().state
    );

    // The sealed lane answers: a request the host served comes back decoded, and
    // a reply that was not sealed for this channel would fail to open.
    let served = session
        .request(
            &session.command_subject("list"),
            json!({ "type": "get_status" }),
            Duration::from_secs(10),
        )
        .await
        .expect("the host answers on the sealed lane");
    assert_eq!(served.data()["served"], json!(true));

    // Leaving is a presence packet the host can seal for this channel; the phone
    // does not keep a socket it said goodbye on.
    session
        .leave("bye")
        .await
        .expect("the goodbye is delivered");
}

/// A reconnect proves the pinned key instead of the invitation: the same pair,
/// no secret, and the host still confirms it.
#[tokio::test]
async fn a_reconnect_proves_the_pinned_key_and_spends_nothing() {
    let broker = FakeBroker::start().await;
    let (mut server, client_creds, phone_key) = pair(&broker);
    // What a host that completed the first pairing holds: this phone's key.
    if let Some(identity) = server.secure.as_mut() {
        identity.peer_public_key = Some(phone_key);
    }
    let _transport = desktop(&broker, server).await;

    let mut second = client_creds.clone();
    // What the host pins after the first pairing: its copy of the phone's key.
    if let Some(identity) = second.secure.as_mut() {
        identity.secret = None;
    }
    let connected = tokio::time::timeout(
        Duration::from_secs(20),
        session::connect(&second, &options()),
    )
    .await
    .expect("the reconnect answers")
    .expect("a pairing with a pinned key reconnects");
    assert!(
        !connected.consumed_invitation,
        "an IK reconnect spends no invitation; reporting that it did would delete a live secret"
    );
    assert_eq!(connected.session.bridge_instance_id(), "bridge_fixture");
}

/// An invitation the host no longer accepts falls back to the pinned key.
///
/// A pairing's response can be lost after the host has already bound the
/// identity and dropped its copy of the secret, so a phone retrying with the
/// secret must not be stuck: `IK` proves the same local identity against the
/// pinned key, and that is not a TOFU or plaintext fallback.
#[tokio::test]
async fn an_invitation_the_host_refuses_falls_back_to_the_pinned_key() {
    let broker = FakeBroker::start().await;
    let (mut server, client_creds, phone_key) = pair(&broker);
    if let Some(identity) = server.secure.as_mut() {
        // Bound already, and the invitation has lapsed: exactly the state a lost
        // confirmation leaves behind.
        identity.peer_public_key = Some(phone_key);
        identity.expires_at = now_secs() - 60;
    }
    let _transport = desktop(&broker, server).await;

    let connected = tokio::time::timeout(
        Duration::from_secs(20),
        session::connect(&client_creds, &options()),
    )
    .await
    .expect("the refusal is answered")
    .expect("the pinned key proves the same identity");
    assert!(
        !connected.consumed_invitation,
        "the secret was refused and not spent; the caller must keep what it holds"
    );
    assert_eq!(connected.session.bridge_instance_id(), "bridge_fixture");

    // And the fallback leaves a live session, not a half-open one: the sealed
    // lane answers after the invitation was refused.
    assert!(connected.session.is_connected());
    let served = connected
        .session
        .request(
            &connected.session.command_subject("list"),
            json!({ "type": "get_status" }),
            Duration::from_secs(10),
        )
        .await
        .expect("the fallback session is served");
    assert_eq!(served.data()["served"], json!(true));
}
