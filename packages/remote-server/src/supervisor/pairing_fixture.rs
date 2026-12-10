//! The phone side of the wire: a real v2 handshake and a sealed command lane,
//! driven through [`FakeBroker`].
//!
//! This is the half the supervisor never had a fixture for. The control-plane
//! tests stop at `Supervisor::start`/`stop`; everything a *device* does —
//! redeeming an invitation, declaring capabilities, sending a command, being
//! sent a presence packet — only runs on a live connection. The helpers here
//! speak the production protocol (the same `future_remote_crypto` patterns a
//! real client uses), so a test exercises the desktop's real handlers rather
//! than a mock of them.
//! Fixture surface again: the desktop id and the proved identity are read by
//! the reconnect and re-pairing blocks, not by every test that pairs a phone.
#![allow(dead_code)]

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::fake_broker::FakeBroker;
use crate::secure;

/// A paired device talking to one desktop over the fixture broker.
pub struct Phone {
    pub pair_id: String,
    pub desktop_id: String,
    pub client: async_nats::Client,
    pub channel: future_remote_crypto::Channel,
    /// The static key this device proved, for a reconnect test.
    pub identity: [u8; 32],
}

impl Phone {
    /// Redeem `desktop`'s invitation and open the sealed channel.
    ///
    /// Stops before `secure_ready`: the channel is live but the desktop has not
    /// activated it, which is the state a test that drives the declaration
    /// itself needs.
    pub async fn open(
        broker: &FakeBroker,
        pair_id: &str,
        desktop_id: &str,
        desktop: &secure::PairingIdentity,
    ) -> Phone {
        let client = async_nats::connect(broker.url())
            .await
            .expect("connect to the fixture broker");
        let secret: [u8; 32] = URL_SAFE_NO_PAD
            .decode(
                desktop
                    .secret
                    .as_deref()
                    .expect("the invitation has a secret"),
            )
            .expect("the invitation secret decodes")
            .try_into()
            .expect("the invitation secret is 32 bytes");
        let desktop_key = URL_SAFE_NO_PAD
            .decode(desktop.public_key.as_bytes())
            .expect("the desktop key decodes");
        let (private, _) = future_remote_crypto::generate_identity().expect("identity");
        let prologue = future_remote_crypto::prologue(pair_id, desktop_id).expect("prologue");
        let mut handshake = future_remote_crypto::Handshake::new(
            future_remote_crypto::Pattern::Pair,
            true,
            &private,
            None,
            Some(&secret),
            &prologue,
        )
        .expect("pair handshake");

        let subject = handshake_subject(pair_id);
        let first = json!({
            "type": "secure_open",
            "pairing": true,
            "message": URL_SAFE_NO_PAD.encode(handshake.write(b"").expect("first message")),
        });
        let response = client
            .request(subject.clone(), serde_json::to_vec(&first).unwrap().into())
            .await
            .expect("the desktop answers secure_open");
        let response: Value = serde_json::from_slice(&response.payload).expect("a JSON reply");
        assert_eq!(response["success"], true, "secure_open refused: {response}");
        handshake
            .read(
                &URL_SAFE_NO_PAD
                    .decode(response["data"]["message"].as_str().expect("a message"))
                    .expect("the answer decodes"),
            )
            .expect("read the desktop's message");
        assert_eq!(
            handshake.remote_public_key().expect("a remote key"),
            desktop_key,
            "the desktop proved the key the invitation named"
        );
        let finish = json!({
            "type": "secure_finish",
            "id": response["data"]["id"],
            "message": URL_SAFE_NO_PAD.encode(handshake.write(b"").expect("finish message")),
        });
        let response = client
            .request(subject, serde_json::to_vec(&finish).unwrap().into())
            .await
            .expect("the desktop answers secure_finish");
        let response: Value = serde_json::from_slice(&response.payload).expect("a JSON reply");
        assert_eq!(
            response["success"], true,
            "secure_finish refused: {response}"
        );
        let mut channel = handshake.finish().expect("the channel is established");
        let confirmation = URL_SAFE_NO_PAD
            .decode(
                response["data"]["confirmation"]
                    .as_str()
                    .expect("a confirmation"),
            )
            .expect("the confirmation decodes");
        let confirmed: Value = serde_json::from_slice(
            &channel
                .open("handshake-confirm", &confirmation)
                .expect("open the confirmation"),
        )
        .expect("the confirmation is JSON");
        assert_eq!(confirmed["pairId"], pair_id);
        let identity: [u8; 32] = private.as_slice().try_into().expect("a 32-byte identity");
        Phone {
            pair_id: pair_id.to_string(),
            desktop_id: desktop_id.to_string(),
            client,
            channel,
            identity,
        }
    }

    /// [`Phone::open`], then the sealed `secure_ready` a real client sends.
    pub async fn paired(
        broker: &FakeBroker,
        pair_id: &str,
        desktop_id: &str,
        desktop: &secure::PairingIdentity,
    ) -> Phone {
        Phone::paired_with_device(
            broker,
            pair_id,
            desktop_id,
            desktop,
            json!([]),
            "fixture_device",
        )
        .await
    }

    /// [`Phone::paired`] with the capability declaration a client makes.
    ///
    /// The declaration is per connection and decides which lane this device is
    /// served, so a test about one lane has to make it the way a client would.
    pub async fn paired_with(
        broker: &FakeBroker,
        pair_id: &str,
        desktop_id: &str,
        desktop: &secure::PairingIdentity,
        features: Value,
    ) -> Phone {
        Phone::paired_with_device(
            broker,
            pair_id,
            desktop_id,
            desktop,
            features,
            "fixture_device",
        )
        .await
    }

    /// The full form: which physical device this is, and what it declares.
    ///
    /// The device id is not cosmetic. The desktop retires an *older pairing of
    /// the same device*, so two phones that both call themselves one device is
    /// a fixture describing a bug — the second pairing would evict the first.
    pub async fn paired_with_device(
        broker: &FakeBroker,
        pair_id: &str,
        desktop_id: &str,
        desktop: &secure::PairingIdentity,
        features: Value,
        device_id: &str,
    ) -> Phone {
        let mut phone = Phone::open(broker, pair_id, desktop_id, desktop).await;
        let reply = phone.declare(features, device_id).await;
        assert_eq!(reply["success"], true, "secure_ready refused: {reply}");
        phone
    }

    /// Declare capabilities on this connection, the way a client does.
    pub async fn declare(&mut self, features: Value, device_id: &str) -> Value {
        self.request(
            "handshake",
            json!({
                "type": "secure_ready",
                "features": features,
                "deviceId": device_id,
                "bridgeInstanceId": "",
            }),
        )
        .await
    }

    /// Open a packet the desktop published on `subject`.
    ///
    /// Every packet on the presence and event lanes is sealed with the channel
    /// the handshake established, so this is the only way a test can read what
    /// a device would read — and the reason a test that asserted on the raw
    /// bytes would be asserting about ciphertext.
    pub fn open_published(&mut self, subject: &str, published: &[u8]) -> Value {
        let plain = self.open_published_bytes(subject, published);
        // A packet worth compressing travels compressed inside the sealed
        // record, so this is the same inflate every real reader does.
        let plain = future_remote_protocol::json::plain_json_bytes(&plain)
            .expect("the opened packet inflates");
        serde_json::from_slice(&plain).expect("the opened packet is JSON")
    }

    /// [`Phone::open_published`] without the JSON step.
    ///
    /// A download chunk is bytes, not a document: the lane carries the file's
    /// content raw, and the only thing between it and the disk is the seal.
    pub fn open_published_bytes(&mut self, subject: &str, published: &[u8]) -> Vec<u8> {
        self.channel
            .open(subject, published)
            .expect("the published packet opens on the device's channel")
    }

    /// One sealed request on `p.<pair>.cmd.<lane>`, answered by the command loop.
    pub async fn request(&mut self, lane: &str, command: Value) -> Value {
        let subject = format!("p.{}.cmd.{}", self.pair_id, lane);
        let plain = serde_json::to_vec(&command).expect("the command serializes");
        self.request_on(&subject, &plain).await
    }

    /// One sealed request on any subject, for the lanes that are not commands.
    ///
    /// The transfer lane carries raw chunk bytes rather than a JSON command, so
    /// it cannot go through [`Phone::request`]; everything else about the round
    /// trip — the seal, the reply context, the open — is the same.
    pub async fn request_on(&mut self, subject: &str, plain: &[u8]) -> Value {
        let plain = self.request_bytes(subject, plain).await;
        serde_json::from_slice(&plain).expect("the reply is JSON")
    }

    /// One sealed request whose answer is bytes rather than a document.
    ///
    /// A read page has two carriers — a JSON body and a binary frame — and only
    /// the reader can say which one arrived, so the reply cannot be parsed here.
    pub async fn request_bytes(&mut self, subject: &str, plain: &[u8]) -> Vec<u8> {
        let wire = self
            .channel
            .seal(subject, plain)
            .expect("seal the request");
        let context = future_remote_crypto::reply_context(subject, &wire).expect("reply context");
        let response = self
            .client
            .request(subject.to_string(), wire.into())
            .await
            .expect("the desktop answers the command");
        self.channel
            .open(&context, &response.payload)
            .expect("open the reply")
    }

    /// One sealed publish with no reply subject: the shape a fire-and-forget
    /// writer uses, and the only way to reach the lane's no-answer branch.
    pub async fn publish_on(&mut self, subject: &str, plain: &[u8]) {
        let wire = self
            .channel
            .seal(subject, plain)
            .expect("seal the publish");
        self.client
            .publish(subject.to_string(), wire.into())
            .await
            .expect("publish to the fixture broker");
    }
}

fn handshake_subject(pair_id: &str) -> String {
    format!("p.{pair_id}.cmd.handshake")
}

/// A current pairing record and the identity a device redeems it with.
///
/// One device on one desktop: the shape every lane test starts from, kept here
/// so a test that is about a lane rather than about pairing does not restate it.
pub fn pairing(
    broker: &FakeBroker,
    pair_id: &str,
    desktop_id: &str,
) -> (crate::PairingCreds, secure::PairingIdentity) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    let identity = secure::PairingIdentity::new(now + 600).expect("a pairing identity");
    let creds = crate::PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: pair_id.to_string(),
        desktop_id: desktop_id.to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now + 3600,
        control_url: None,
    };
    (creds, identity)
}
