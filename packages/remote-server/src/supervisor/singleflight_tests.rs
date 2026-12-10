//! The command reply cache: a retry is answered, a hijacked id is refused.
//!
//! A phone that loses a reply retries the same command with the same id. The
//! host must answer that from what it already produced — running it twice is a
//! second side effect the device never asked for, and on a slow command a retry
//! storm is how a machine ends up executing one request many times. The same
//! cache is what makes a *different* command under a used id a conflict rather
//! than a stale answer for a question nobody asked.
use super::pairing_fixture::Phone;
use super::test_support::{BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

async fn live_pair(
    pair_id: &str,
    identity_expiry_offset: i64,
) -> (FakeBroker, Arc<Supervisor>, Phone, Arc<MemoryHost>) {
    let broker = FakeBroker::start().await;
    let identity = PairingIdentity::new(now_secs() + identity_expiry_offset).expect("identity");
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
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let phone = Phone::paired(&broker, pair_id, &creds.desktop_id, &identity).await;
    (broker, server, phone, host)
}

/// The same command twice: one execution, and the second device gets the first
/// answer rather than a second side effect.
#[tokio::test]
async fn a_retried_command_is_answered_from_the_cache() {
    let (broker, server, mut phone, host) = live_pair("pair_retry", 600).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    // Wait until the declaration has made this device the controlling one.
    while server.controlling_pair().as_deref() != Some("pair_retry") {
        assert!(Instant::now() < deadline, "the device never took control");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let command = json!({ "id": "cmd_retry", "type": "fixture_ping" });
    let first = phone.request("session", command.clone()).await;
    assert_eq!(host.business_calls.load(Ordering::Acquire), 1);

    let second = phone.request("session", command).await;
    assert_eq!(
        second, first,
        "a retry must be answered with the reply the first delivery produced"
    );
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        1,
        "the retry executed the command a second time"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A used id carrying a different request is refused, not answered with the
/// cached reply for a command the device never sent.
#[tokio::test]
async fn a_reused_id_with_a_different_request_is_refused() {
    let (broker, server, mut phone, host) = live_pair("pair_conflict", 600).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.controlling_pair().as_deref() != Some("pair_conflict") {
        assert!(Instant::now() < deadline, "the device never took control");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = phone
        .request(
            "session",
            json!({ "id": "cmd_taken", "type": "fixture_ping" }),
        )
        .await;
    let refused = phone
        .request(
            "session",
            json!({ "id": "cmd_taken", "type": "fixture_ping", "turns": 2 }),
        )
        .await;
    assert_eq!(refused["success"], json!(false), "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("command_id_conflict")),
        "a reused id was served instead of refused: {refused}"
    );
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        1,
        "a refused command must not reach the business host"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
