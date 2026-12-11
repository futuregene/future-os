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
use crate::types::{RemoteFailureReason, RemotePhase};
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
    // Two steps move here, and they are not atomic with each other: the new
    // socket presents the renewed grant first, and the bookkeeping that records
    // its deadline is written after. Waiting only on the broker read the state
    // in the gap between them (round 11: once under the full lane's load), so
    // the loop waits for the state itself and reports both if it never comes.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let presented = broker
            .presented_jwts()
            .iter()
            .any(|jwt| jwt == "renewed.jwt");
        let installed = server
            .state
            .lock()
            .unwrap()
            .get("pair_renew")
            .map(|state| state.credential_expires_at);
        if presented && installed == Some(fresh.jwt_expires_at) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the renewal never landed: presented={:?} installed={installed:?}",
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

/// The mint succeeded on the platform and the socket it needs never opens. That
/// is not a refusal — the grant is good, the relay is not there — so the lane
/// retries, counts the misses, and says `stuck(n)` once the count is what a
/// reader has to hear.
#[tokio::test]
async fn a_renewal_that_cannot_reach_the_relay_is_counted_until_it_is_stuck() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_mint_fail");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    let mut unreachable = creds.clone();
    unreachable.user_jwt = "minted.jwt".to_string();
    // A relay that is not there. The mint itself is fine; the socket that would
    // carry it is refused, which is the answer this arm is about.
    unreachable.nats_url = "nats://127.0.0.1:9".to_string();
    for _ in 0..16 {
        host.refresh_answers
            .lock()
            .unwrap()
            .push_back(Ok(unreachable.clone()));
    }
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let failures = server
            .state
            .lock()
            .unwrap()
            .get("pair_mint_fail")
            .map(|state| state.nats_health.mint_failures())
            .unwrap_or(0);
        if failures >= crate::health::MINT_FAILURES_BEFORE_STUCK {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the unreachable relay was never counted: {failures} consecutive mints"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let status = server.status_focused(Some("pair_mint_fail"));
    assert_eq!(
        status.devices[0].relay.refreshing,
        Some(format!(
            "stuck({})",
            crate::health::MINT_FAILURES_BEFORE_STUCK
        )),
        "a renewal that keeps missing is reported, not left as a generic offline"
    );
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_mint_fail")
            .map(|state| state.credential_expires_at),
        Some(creds.jwt_expires_at),
        "the generation that works is still the one serving"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A renewal whose socket opens but whose transport cannot be built leaves the
/// previous generation serving. It is not a mint failure — the grant was fine —
/// so the count that decides `stuck(n)` must not move.
#[tokio::test]
async fn a_renewal_whose_transport_cannot_be_built_leaves_the_old_generation_serving() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_build_fail");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    let fresh = renewed(&creds);
    for _ in 0..16 {
        host.refresh_answers
            .lock()
            .unwrap()
            .push_back(Ok(fresh.clone()));
    }
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server.start().await.expect("the bridge starts");

    // Every transport the renewal lane tries to build fails, so the answer under
    // test is the one after a *successful* connect.
    server
        .hooks
        .inject_build_failure
        .store(1000, Ordering::SeqCst);
    wait_for_connection(&broker, 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The socket that carried the renewed grant opened (it is the second
    // connection) and is then abandoned, because its transport never completed.
    assert!(
        broker.connections() >= 2,
        "the renewal did reach the relay before its transport failed"
    );
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_build_fail")
            .map(|state| state.credential_expires_at),
        Some(creds.jwt_expires_at),
        "the old generation keeps serving until a replacement is complete"
    );
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_build_fail")
            .map(|state| state.nats_health.mint_failures()),
        Some(0),
        "a transport that cannot be built is not a failed mint"
    );
    server.hooks.inject_build_failure.store(0, Ordering::SeqCst);
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The relay refuses the grant the platform just minted.
///
/// A stale relay-side cache refuses a credential that is perfectly valid, and no
/// amount of presenting it again can succeed. The generation records the
/// verdict by name (`service_authorization`) and hands the decision to the
/// supervisor's rebuild budget instead of spending the loop on a credential the
/// relay has already answered.
#[tokio::test]
async fn a_minted_grant_the_relay_refuses_ends_the_renewal_without_retrying() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_refused");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let mut refused = renewed(&creds);
    refused.user_jwt = "refused.jwt".to_string();
    // The relay accepts the grant it is serving under and refuses the mint.
    broker.revoke(&refused.user_jwt);
    // The start's own refresh first, then the renewal lane's refused mint.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(refused.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while server.status_focused(Some("pair_refused")).reason
        != Some(RemoteFailureReason::ServiceAuthorization)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the refused mint was never reported: {:?}",
            server.status_focused(Some("pair_refused"))
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The refusal was presented exactly once: a retrying lane would present it
    // again on its next tick.
    let presented = broker
        .presented_jwts()
        .iter()
        .filter(|jwt| *jwt == &refused.user_jwt)
        .count();
    assert_eq!(presented, 1, "the refused grant was presented again");
    assert!(
        !server.credential_refreshing.load(Ordering::Acquire),
        "the renewal lane kept running on a credential the relay refused"
    );
    let status = server.status_focused(Some("pair_refused"));
    assert_eq!(status.phase, RemotePhase::Failed, "{status:?}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A grant the relay refuses *after* the renewal lane installed it ends that
/// lane, instead of rotating a credential that is already dead.
///
/// The refusal does not arrive as a mint error — the mint succeeded, the socket
/// opened, and only then did the relay answer the rotated grant with an
/// authorization verdict. The generation records it; the lane must read that and
/// stop, because the supervisor's bounded rebuild is the one owner of what
/// happens next.
#[tokio::test]
async fn a_renewal_stops_once_its_generation_is_refused_by_the_relay() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_late_refusal");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let mut rotated = renewed(&creds);
    rotated.user_jwt = "rotated.jwt".to_string();
    // The start's own refresh, then the lane's rotation — which the relay will
    // refuse once it is presented on a reconnect.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(rotated.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));

    server.start().await.expect("the bridge starts");
    wait_for_connection(&broker, 2).await;
    // The installed generation is the rotated one: its grant is what the relay
    // now refuses, which is what makes the refusal a fact about this generation.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server
        .state
        .lock()
        .unwrap()
        .get("pair_late_refusal")
        .map(|state| state.credential_expires_at)
        != Some(rotated.jwt_expires_at)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the rotation was never installed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    broker.revoke(&rotated.user_jwt);
    broker.close_connections();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !server
        .state
        .lock()
        .unwrap()
        .get("pair_late_refusal")
        .is_some_and(|state| state.nats_health.is_terminal())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the relay's refusal was never recorded on the generation"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The lane wakes every 20 ms; a lane that kept rotating would spend the next
    // mint inside this window.
    let settled = host.refreshes.load(Ordering::Acquire);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.refreshes.load(Ordering::Acquire),
        settled,
        "a refused generation must not be rotated again"
    );
    assert_eq!(
        server.status_focused(Some("pair_late_refusal")).reason,
        Some(RemoteFailureReason::ServiceAuthorization),
        "the reader is told what the relay said"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A store that cannot write the rotated grant leaves the previous generation
/// serving and asks for another mint, rather than presenting a grant the store
/// does not describe.
///
/// The socket for the new grant did open — the mint and the connect both worked —
/// so this is the last step of the swap failing, and the swap must not happen
/// half-way: the state a reader inspects still names the grant the store holds.
#[tokio::test]
async fn a_rotation_the_store_cannot_write_leaves_the_old_generation_serving() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_readonly_store");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let rotated = renewed(&creds);
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    for _ in 0..8 {
        host.refresh_answers
            .lock()
            .unwrap()
            .push_back(Ok(rotated.clone()));
    }
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server.start().await.expect("the bridge starts");
    wait_for_connection(&broker, 1).await;

    host.save_fails.store(true, Ordering::Release);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while host.saves.load(Ordering::Acquire) < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the rotation never reached the store"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The lane retries on its own: the store refusing a write is a write to
    // retry, not a reason to stop renewing a credential that is still due.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while host.refreshes.load(Ordering::Acquire) < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "a refused write was not retried: {} mints",
            host.refreshes.load(Ordering::Acquire)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    {
        let state = server.state.lock().unwrap();
        let served = state.get("pair_readonly_store").expect("still installed");
        assert_eq!(
            served.credential_expires_at, creds.jwt_expires_at,
            "the store refused the rotation, so the old grant is still the one serving"
        );
        assert_eq!(state.len(), 1, "and it is still the only generation");
    }
    assert!(
        broker.connections() >= 2,
        "the rotated grant did reach the relay before the store refused it"
    );
    assert!(
        host.saves.load(Ordering::Acquire) >= 2,
        "the store was asked to write the rotation"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A pairing whose grant is nowhere near its renewal window: the lane is up and
/// quiet, which is the state a takeover or an unpair lands in.
fn quiet_pairing(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    let mut creds = due_pairing(broker, pair_id);
    creds.jwt_expires_at = now_secs() + 3600;
    creds
}

/// The device leaves the machine while its refresh lane waits for the next
/// tick: the lane stops, because the generation it belongs to is not the one
/// installed anymore. Nothing rebuilds from here — that decision has one owner.
#[tokio::test]
async fn a_slot_that_leaves_before_the_next_tick_stops_the_refresh_lane() {
    let broker = FakeBroker::start().await;
    let creds = quiet_pairing(&broker, "pair_quiet");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    // A confirmed pairing is what the lane waits for before it checks its slot at
    // all; this device was confirmed long before the moment under test.
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server
        .shared_or_insert("pair_quiet")
        .pairing_confirmed
        .store(true, Ordering::Release);
    server.start().await.expect("the bridge starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let refresh_task = loop {
        if let Some(task) = server
            .state
            .lock()
            .unwrap()
            .get("pair_quiet")
            .map(|state| state.refresh_task.clone())
        {
            break task;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the generation was never installed"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    // Unpairing removes the slot; the lane is asleep between ticks and must
    // notice before it touches the platform again.
    server.state.lock().unwrap().remove("pair_quiet");
    let mints = host.refreshes.load(Ordering::Acquire);
    tokio::time::timeout(Duration::from_secs(10), refresh_task.completed())
        .await
        .expect("the lane kept serving a device this machine no longer has");
    assert_eq!(
        host.refreshes.load(Ordering::Acquire),
        mints,
        "a lane whose slot is gone minted again"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The device leaves while the mint is in flight: the rotation finishes, the
/// new transport is built, and then it is thrown away instead of being installed
/// for a device this machine no longer serves.
#[tokio::test]
async fn a_slot_that_leaves_during_the_mint_discards_the_rotation() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_swap_lost");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server
        .shared_or_insert("pair_swap_lost")
        .pairing_confirmed
        .store(true, Ordering::Release);
    server.start().await.expect("the bridge starts");

    // Hold the next mint at the platform, then take the device away while it is
    // held: the lane is mid-rotation when the slot disappears.
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    *host.refresh_pause.lock().unwrap() = Some((entered, release_rx));
    entered_rx.await.expect("a mint never reached the platform");
    let refresh_task = server
        .state
        .lock()
        .unwrap()
        .get("pair_swap_lost")
        .expect("the generation is installed")
        .refresh_task
        .clone();
    server.state.lock().unwrap().remove("pair_swap_lost");
    let saves = host.saves.load(Ordering::Acquire);
    let _ = release.send(());

    tokio::time::timeout(Duration::from_secs(20), refresh_task.completed())
        .await
        .expect("the lane kept rotating a credential for a device that left");
    assert_eq!(
        host.saves.load(Ordering::Acquire),
        saves,
        "the rotation was written to the store of a device this machine no longer has"
    );
    assert!(
        !server.state.lock().unwrap().contains_key("pair_swap_lost"),
        "a generation nobody serves was installed anyway"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The platform refuses the credential while the device is on its way out: the
/// refusal is not recorded, because there is no device left to report it for and
/// nothing to forget.
#[tokio::test]
async fn a_refusal_for_a_slot_that_left_is_not_recorded() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_refused_late");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server
        .shared_or_insert("pair_refused_late")
        .pairing_confirmed
        .store(true, Ordering::Release);
    server.start().await.expect("the bridge starts");

    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    *host.refresh_pause.lock().unwrap() = Some((entered, release_rx));
    // The answer the held mint will receive, and the pause that makes it arrive
    // after the device is gone.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 401,
            code: Some("invalid_remote_credential".to_string()),
            message: "the pairing was revoked".to_string(),
        }));
    entered_rx.await.expect("a mint never reached the platform");
    let refresh_task = server
        .state
        .lock()
        .unwrap()
        .get("pair_refused_late")
        .expect("the generation is installed")
        .refresh_task
        .clone();
    server.state.lock().unwrap().remove("pair_refused_late");
    let _ = release.send(());

    tokio::time::timeout(Duration::from_secs(20), refresh_task.completed())
        .await
        .expect("the lane outlived the device it served");
    assert_eq!(
        server.last_error_code.lock().unwrap().as_deref(),
        None,
        "a refusal was recorded for a device this machine no longer has"
    );
    assert!(
        host.slots
            .lock()
            .unwrap()
            .iter()
            .any(|slot| slot.pair_id == "pair_refused_late"),
        "a device that left gained a credential-side effect it should not have"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A mint that fails once and succeeds on the next rung closes the failure
/// episode: the lane says so, then keeps the renewed grant serving.
#[tokio::test]
async fn a_renewal_that_fails_once_and_then_lands_reports_the_recovery() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_recovers");
    let fresh = renewed(&creds);
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(creds.clone()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::RemoteTransport(
            "the platform was unreachable".into(),
        )));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Ok(fresh.clone()));
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    server
        .shared_or_insert("pair_recovers")
        .pairing_confirmed
        .store(true, Ordering::Release);
    server.start().await.expect("the bridge starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while server
        .state
        .lock()
        .unwrap()
        .get("pair_recovers")
        .map(|state| state.credential_expires_at)
        != Some(fresh.jwt_expires_at)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the retried mint never replaced the generation"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        host.refreshes.load(Ordering::Acquire) >= 3,
        "the lane did not retry after the failed mint: {} mints",
        host.refreshes.load(Ordering::Acquire)
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A refresh lane spawned before its generation was installed ends the moment it
/// learns the generation never will be: it must not mint a credential for a
/// bridge that does not exist.
#[tokio::test]
async fn a_refresh_lane_that_was_never_installed_does_not_mint() {
    let broker = FakeBroker::start().await;
    let creds = due_pairing(&broker, "pair_never_installed");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RenewingExecutor));
    let confirmed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let handshake =
        server.new_handshake_state(creds.clone(), confirmed.clone(), "bridge_never".into());
    let (installed, installed_rx) = tokio::sync::oneshot::channel();
    drop(installed);

    let lane = server.spawn_credential_refresh(
        creds.pair_id.clone(),
        crate::commands::new_reply_slots(),
        confirmed,
        handshake,
        Some(installed_rx),
    );
    tokio::time::timeout(Duration::from_secs(10), lane.completed())
        .await
        .expect("a lane whose generation never installed kept running");
    assert_eq!(
        host.refreshes.load(Ordering::Acquire),
        0,
        "a lane that was never installed minted anyway"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
