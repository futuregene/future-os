//! `publish_event`'s per-connection arms, on a live sealed lane.
//!
//! The function decides three things before anything is sent: whether this
//! device may see the body at all, whether it declared the lean feed, and
//! whether the controlling connection is up. None of that is observable from the
//! control plane — the packet only exists on `p.<pair>.evt.>` — so these drive a
//! paired phone and read what it would read.
use super::pairing_fixture::Phone;
use super::test_support::{BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use futures::StreamExt as _;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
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

/// Start a bridge whose only device is `pair_id`, and a phone watching its lane.
async fn live_pair(pair_id: &'static str) -> (FakeBroker, Arc<Supervisor>, Phone, PairingIdentity) {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, pair_id);
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let phone = Phone::paired(&broker, pair_id, &creds.desktop_id, &identity).await;
    (broker, server, phone, identity)
}

/// One packet on the device's event lane, or `None` if nothing arrives in `wait`.
async fn next_event(
    phone: &mut Phone,
    subscription: &mut async_nats::Subscriber,
    wait: Duration,
) -> Option<(String, serde_json::Value)> {
    let message = tokio::time::timeout(wait, subscription.next())
        .await
        .ok()??;
    let subject = message.subject.to_string();
    let body = phone.open_published(&subject, &message.payload);
    Some((subject, body))
}

/// A peer that never declared segmented content cannot be sent a canonical body:
/// it gets one explicit upgrade outcome for the run, and the frames after it are
/// suppressed rather than each carrying the same refusal.
#[tokio::test]
async fn a_legacy_peer_is_told_to_upgrade_instead_of_sent_a_canonical_body() {
    let (broker, server, mut phone, _identity) = live_pair("pair_legacy").await;
    let mut events = phone
        .client
        .subscribe("p.pair_legacy.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();

    let canonical = json!({ "content_format": 2, "text": "segmented" }).to_string();
    server.publish_event(
        "sess_1",
        "agent_message",
        &canonical,
        "run_1",
        1,
        0,
        "evt_1",
        "t1",
        0,
        0,
    );

    let (subject, body) = next_event(&mut phone, &mut events, Duration::from_secs(5))
        .await
        .expect("the refusal reaches the device");
    assert_eq!(subject, "p.pair_legacy.evt.sess_1");
    assert_eq!(body["type"], json!("agent_end"), "{body}");
    let reported = body["data"].to_string();
    assert!(
        reported.contains("client_upgrade_required"),
        "the refusal names the upgrade: {body}"
    );

    // The same run sends nothing more: the refusal is the whole message, and a
    // second copy would be the phone showing the same error twice.
    server.publish_event(
        "sess_1",
        "agent_message",
        &canonical,
        "run_1",
        2,
        0,
        "evt_2",
        "t2",
        0,
        0,
    );
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "a second canonical frame for the run was published after the refusal"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A lean peer loses the reasoning stream entirely and the envelope fields no
/// subscriber reads — but keeps the ones it renders, which is the whole risk of
/// trimming: a body that arrives missing its `sessionId` opens the wrong
/// conversation.
#[tokio::test]
async fn a_lean_peer_gets_a_trimmed_body_and_no_reasoning() {
    let (broker, server, mut phone, _identity) = live_pair("pair_lean").await;
    let mut events = phone
        .client
        .subscribe("p.pair_lean.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();
    server
        .lean_events("pair_lean")
        .store(true, Ordering::Release);

    // Streamed reasoning is dropped before it reaches the queue at all.
    server.publish_event(
        "sess_1",
        "thinking_delta",
        r#"{"text":"a thought"}"#,
        "run_1",
        1,
        0,
        "evt_a",
        "t1",
        0,
        0,
    );
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "a lean peer was sent streamed reasoning"
    );

    // Everything else is delivered, minus the fields only the desktop reads.
    server.publish_event(
        "sess_1",
        "agent_message",
        r#"{"text":"hello"}"#,
        "run_1",
        2,
        0,
        "evt_b",
        "t2",
        0,
        0,
    );
    let (_, body) = next_event(&mut phone, &mut events, Duration::from_secs(5))
        .await
        .expect("the message reaches the device");
    assert_eq!(body["sessionId"], json!("sess_1"), "{body}");
    assert_eq!(body["type"], json!("agent_message"), "{body}");
    assert_eq!(body["runId"], json!("run_1"), "{body}");
    assert_eq!(body["idx"], json!(2), "{body}");
    assert!(
        body.get("epoch").is_none() && body.get("timestamp").is_none(),
        "a lean body still carries the full envelope: {body}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
