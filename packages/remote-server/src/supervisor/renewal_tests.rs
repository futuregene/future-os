//! Credential renewal: what a bridge does when its grant is about to lapse.
//!
//! The relay issues a short-lived JWT and the bridge renews inside its last four
//! minutes. A renewal is a platform round trip followed by a transport rebuild,
//! and each answer has its own consequence: a mint replaces the generation, a
//! mint that comes back already expired must not be presented, and a refusal ends
//! the device's bridge instead of retrying forever.
use super::test_support::{MemoryHost, RenewingExecutor};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A pairing whose grant is already inside the renewal lead, so the renewal lane
/// is due the moment the bridge comes up.
fn due_pairing(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    PairingCreds {
        handshake_version: 2,
        secure: Some(identity),
        pair_id: pair_id.to_string(),
        desktop_id: "desktop_renew".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "stale.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        // Inside REFRESH_LEAD: the renewal is due, which is what these tests are
        // about, without waiting four minutes for it.
        jwt_expires_at: now_secs() + 30,
        control_url: None,
    }
}

fn renewed(creds: &PairingCreds) -> PairingCreds {
    let mut creds = creds.clone();
    creds.user_jwt = "renewed.jwt".to_string();
    creds.jwt_expires_at = now_secs() + 3600;
    creds
}

async fn wait_for_connection(broker: &FakeBroker, at_least: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while broker.connections() < at_least {
        assert!(
            std::time::Instant::now() < deadline,
            "the bridge never reached {at_least} connections"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A renewed mint replaces the generation, and the new socket carries the new
/// grant — not the one it replaced.
#[tokio::test]
async fn a_renewed_grant_replaces_the_generation() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_renew");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let fresh = renewed(&creds);
    // The first answer is the start's own refresh (`establish_slots` asks once
    // per saved device); the second is the renewal lane's. A queue holding only
    // the renewed mint would be spent before the bridge ever came up.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(fresh.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready);
    wait_for_connection(&broker, 2).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !broker
        .presented_jwts()
        .iter()
        .any(|jwt| jwt == "renewed.jwt")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the renewed grant was never presented: {:?}",
            broker.presented_jwts()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_renew")
            .map(|state| state.credential_expires_at),
        Some(fresh.jwt_expires_at),
        "the installed generation reports the renewed deadline"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A mint that came back already expired is not presented: it would earn an
/// authorization refusal and spend a whole generation on a dead credential.
#[tokio::test]
async fn an_expired_mint_is_never_presented() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_stale");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let mut expired = creds.clone();
    expired.user_jwt = "expired.jwt".to_string();
    expired.jwt_expires_at = now_secs() - 60;
    // The start's refresh first, then the renewal lane's dead mint.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers.lock().unwrap().push_back(Ok(expired));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    wait_for_connection(&broker, 1).await;
    // The renewal wakes every 20 ms, so a window this wide separates "asked
    // again" from "presented the dead grant".
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        broker.connections(),
        1,
        "an expired mint must not open a second connection"
    );
    assert!(
        !broker
            .presented_jwts()
            .iter()
            .any(|jwt| jwt == "expired.jwt"),
        "an expired mint reached the relay: {:?}",
        broker.presented_jwts()
    );
    assert_eq!(
        host.refresh_answers.lock().unwrap().len(),
        0,
        "both answers were consumed: the start's refresh and the renewal's"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A credential the platform no longer honours ends that device's bridge — and
/// only that device's.
#[tokio::test]
async fn a_refused_credential_forgets_the_device() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_revoked");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 401,
            code: Some("invalid_remote_credential".to_string()),
            message: "the pairing was revoked".to_string(),
        }));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while host
        .slots
        .lock()
        .unwrap()
        .iter()
        .any(|slot| slot.pair_id == "pair_revoked")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "a revoked credential must leave the pairing book"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        server.last_error_code.lock().unwrap().as_deref(),
        Some("revoked"),
        "the reason a device went away is what the UI shows"
    );
    assert!(
        !server.state.lock().unwrap().contains_key("pair_revoked"),
        "nothing is served for a device this machine no longer has"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A refusal of the *account* is not a device fact: the whole machine cannot
/// authenticate any more, so every bridge stops instead of this one retrying.
#[tokio::test]
async fn an_account_authorization_refusal_stops_every_bridge() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_account");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 403,
            code: Some("account_forbidden".to_string()),
            message: "the account may not use remote access".to_string(),
        }));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.last_error_code.lock().unwrap().as_deref() != Some("account_authorization") {
        assert!(
            std::time::Instant::now() < deadline,
            "an account refusal is reported as such"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        server.state.lock().unwrap().is_empty(),
        "every device stops when the machine itself may not authenticate"
    );
    assert!(
        !server.start_requested.load(Ordering::Acquire),
        "and it does not ask to start again"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A network failure on the way to a mint is a retry, not an ending: the device
/// keeps being served and the lane asks again.
#[tokio::test]
async fn a_network_failure_during_renewal_is_retried_not_fatal() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_flaky");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Message(
            "the relay timed out".to_string(),
        )));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while host.refreshes.load(Ordering::Acquire) < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "a failed renewal is asked again, not abandoned"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        server.state.lock().unwrap().len(),
        1,
        "the generation is still installed after a network failure"
    );
    assert_eq!(server.last_error_code.lock().unwrap().as_deref(), None);
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The renewal lane stops with the generation it belongs to: a stopped bridge
/// does not keep asking the platform for a credential.
#[tokio::test]
async fn a_stopped_bridge_stops_renewing() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_quiet");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    wait_for_connection(&broker, 1).await;
    server.stop();
    // Give the lane every chance to ask again before asserting it did not.
    let before = host.refresh_answers.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        host.refresh_answers.lock().unwrap().len(),
        before,
        "a stopped generation must not consume another mint"
    );
    assert!(
        !server.start_requested.load(Ordering::Acquire),
        "stop clears the intent the renewal lane reads"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
