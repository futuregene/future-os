//! What a start, an invitation and a watch do with the slot they are given.
//!
//! `start.rs` takes four decisions that are each about *which* state the machine
//! was in when it ran: whether the invitation on screen is still the identity a
//! rebuild serves, whether an invitation is already out (so a second "add a
//! device" mints nothing), whether a start may touch a serving generation, and
//! whether an epoch the caller was admitted under still holds by the time the
//! broker answers. Every one of them is a state a device can be in, not a race:
//! they are asserted here over a live broker and the package's in-memory host.
use super::test_support::{paired_host, BridgeExecutor, MemoryHost, RecoveringExecutor};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A pairing pointing at `broker` whose identity has not pinned a peer: the
/// invitation credentials a QR code is served from.
fn invitation_creds(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    PairingCreds {
        handshake_version: 2,
        secure: Some(PairingIdentity::new(now_secs() + 600).expect("a pairing identity")),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".into(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

/// The same device as the book stores it *after* a pairing completed: the
/// identity has pinned its peer, so it is no longer an invitation.
fn paired_creds(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    let mut creds = invitation_creds(broker, pair_id);
    if let Some(identity) = creds.secure.as_mut() {
        identity.peer_public_key = Some(format!("peer_{pair_id}"));
    }
    creds
}

const CODE: &str = "futureos://remote/pair?pairId=pair_carry&secret=fixture";

/// A start that re-reads the book keeps the invitation on screen serving, and
/// keeps serving it *as the invitation*.
///
/// The invitation is the one part of a slot the pairing book does not hold: an
/// unconfirmed device is not a device yet. A rebuild from the book alone brings
/// back the identity of the previous pairing on the same `pair_id`, which has
/// already pinned a peer — so a code the desktop is still showing would be
/// refused with `invitation_already_used`. The plan is therefore the refreshed
/// grant plus the *invitation's* identity and code.
#[tokio::test]
async fn a_start_that_reruns_the_book_carries_the_invitation_it_is_still_serving() {
    let broker = FakeBroker::start().await;
    let book = paired_creds(&broker, "pair_carry");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(book.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);

    let mut invitation = book.clone();
    let pending = PairingIdentity::new(now_secs() + 600).expect("a pending identity");
    invitation.secure = Some(pending.clone());
    let expires_at = now_secs() + 600;
    server
        .start_slot(
            SlotPlan {
                creds: invitation,
                pairing_code: Some(CODE.to_string()),
                pairing_code_expires_at: Some(expires_at),
            },
            server.access.current(),
            true,
            false,
        )
        .await
        .expect("the invitation is served");

    let plans = server.establish_slots().await.expect("the book refreshes");
    assert_eq!(plans.len(), 1, "one device is in the book");
    let plan = &plans[0];
    assert_eq!(
        plan.pairing_code.as_deref(),
        Some(CODE),
        "the plan must keep the code the desktop is showing"
    );
    assert_eq!(plan.pairing_code_expires_at, Some(expires_at));
    let carried = plan
        .creds
        .secure
        .as_ref()
        .expect("a v2 plan carries a secure identity");
    assert_eq!(
        carried.public_key, pending.public_key,
        "the plan is served from the invitation's own identity, not the one the book remembers"
    );
    assert_eq!(
        plan.creds.nkey_seed, book.nkey_seed,
        "the grant still comes from the refreshed book slot"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A code that has already expired is not carried: it would be refused, and the
/// rebuilt slot must not pretend to still be waiting for that device.
#[tokio::test]
async fn an_expired_code_is_not_carried_into_a_rebuilt_plan() {
    let broker = FakeBroker::start().await;
    let book = paired_creds(&broker, "pair_expired");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(book.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);

    let mut invitation = book.clone();
    let pending = PairingIdentity::new(now_secs() + 600).expect("a pending identity");
    invitation.secure = Some(pending);
    server
        .start_slot(
            SlotPlan {
                creds: invitation,
                pairing_code: Some(CODE.replace("pair_carry", "pair_expired")),
                // Inclusive-upper `exp`, the same rule the client and the
                // handshake use: one second ago is spent.
                pairing_code_expires_at: Some(now_secs() - 1),
            },
            server.access.current(),
            true,
            false,
        )
        .await
        .expect("the invitation is served");

    let plans = server.establish_slots().await.expect("the book refreshes");
    assert_eq!(plans.len(), 1);
    assert!(
        plans[0].pairing_code.is_none(),
        "a spent code must not be announced again: {:?}",
        plans[0].pairing_code
    );
    let identity = plans[0]
        .creds
        .secure
        .as_ref()
        .expect("a v2 plan carries a secure identity");
    assert_eq!(
        identity.public_key,
        book.secure
            .as_ref()
            .expect("the book's identity")
            .public_key,
        "with nothing pending, the plan is the book's own credential"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// Pressing "add a device" while a code is on screen answers with that code
/// instead of spending a second row of the platform's allowance.
///
/// The first invitation belongs to a bridge that is already running and is what
/// the user is looking at; minting another one orphaned it, and each one counted
/// against a cap the user filled without ever pairing anything.
#[tokio::test]
async fn a_second_add_device_answers_with_the_code_already_on_screen() {
    let broker = FakeBroker::start().await;
    let book = paired_creds(&broker, "pair_shown");
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);
    let code = CODE.replace("pair_carry", "pair_shown");
    let shown_expires_at = now_secs() + 600;
    let mut invitation = book.clone();
    invitation.secure = Some(PairingIdentity::new(now_secs() + 600).expect("a pending identity"));
    server
        .start_slot(
            SlotPlan {
                creds: invitation,
                pairing_code: Some(code.clone()),
                pairing_code_expires_at: Some(shown_expires_at),
            },
            server.access.current(),
            true,
            false,
        )
        .await
        .expect("the invitation is served");

    let status = server.add_device().await.expect("the second add answers");
    assert_eq!(status.pair_id, "pair_shown");
    assert_eq!(
        status.pairing_code.as_deref(),
        Some(code.as_str()),
        "the answer describes the code on screen, not a new one: {status:?}"
    );
    assert_eq!(
        status.pairing_code_expires_at,
        Some(shown_expires_at),
        "and the expiry the user is counting down from"
    );
    assert_eq!(
        host.invites.load(Ordering::Acquire),
        0,
        "no second invitation reached the platform"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A start that is not allowed to replace anything leaves a serving generation
/// exactly as it is: the retry ladder calls this on a timer and must not tear a
/// working bridge down to rebuild it.
#[tokio::test]
async fn a_non_replacing_start_leaves_a_serving_generation_alone() {
    let broker = FakeBroker::start().await;
    let (host, server) = paired_host(invitation_creds(&broker, "pair_once"));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let generation = server
        .state
        .lock()
        .unwrap()
        .get("pair_once")
        .map(|state| state.generation_id)
        .expect("a generation is installed");

    let status = server
        .start_once(false)
        .await
        .expect("the second start answers");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_once")
            .map(|state| state.generation_id),
        Some(generation),
        "the generation that was serving is the one still serving"
    );
    assert!(
        host.saves.load(Ordering::Acquire) <= 1,
        "a start that changed nothing must not rewrite the book"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A slot whose epoch was superseded while the broker was being reached installs
/// nothing.
///
/// The epoch is the fence between "stop" and "install": a stop that lands during
/// the round trip makes `commit` refuse, and the slot that was waiting then has
/// to leave without a half-installed generation behind.
#[tokio::test]
async fn a_slot_admitted_under_a_superseded_epoch_installs_nothing() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);
    let stale = server.access.current();
    // What a stop does to the fence, without dragging the whole teardown in.
    server.access.invalidate(|| ());

    let installed = server
        .start_slot(
            SlotPlan {
                creds: invitation_creds(&broker, "pair_stale"),
                pairing_code: Some(CODE.replace("pair_carry", "pair_stale")),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            stale,
            true,
            false,
        )
        .await;
    assert!(
        installed.is_ok(),
        "a slot that lost its epoch is not an error: {installed:?}"
    );
    assert!(
        server.state.lock().unwrap().is_empty(),
        "nothing may be published under an epoch the caller no longer holds"
    );

    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A rebuild whose invitation cannot reach the relay answers the network fault.
///
/// The device was never paired, so its slot exists only in memory: dropping it
/// would take down the bridge serving the code on screen with nothing to bring
/// it back. It is rebuilt from its own invitation, and when that rebuild fails
/// the user gets the class they can act on rather than a silent disappearance.
#[tokio::test]
async fn a_rebuild_of_a_pending_invitation_reports_the_fault_that_stopped_it() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    server.start_requested.store(true, Ordering::Release);
    let mut invitation = invitation_creds(&broker, "pair_pending");
    invitation.nats_url = broker.url().to_string();
    server
        .start_slot(
            SlotPlan {
                creds: invitation,
                pairing_code: Some(CODE.replace("pair_carry", "pair_pending")),
                pairing_code_expires_at: Some(now_secs() + 600),
            },
            server.access.current(),
            true,
            false,
        )
        .await
        .expect("the invitation is served");

    // The relay goes away with the code still on screen.
    broker.shutdown();
    let mut waited = 0;
    while waited < 600 && *server.last_error_code.lock().unwrap() != Some("network".to_string()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert_eq!(
        *server.last_error_code.lock().unwrap(),
        Some("network".to_string()),
        "a rebuild that cannot reach the relay says so, naming the class"
    );
    assert!(
        server.shown_invitations() == vec!["pair_pending".to_string()],
        "the code on screen is still announced while the relay is unreachable: {:?}",
        server.shown_invitations()
    );
    assert!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire) >= 1,
        "the failed rebuild is recorded as the attempt it was"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A credential the relay refuses while a rebuild re-mints it is a verdict on
/// the device: the slot is forgotten instead of being retried for ever.
#[tokio::test]
async fn a_rebuild_whose_credential_was_refused_forgets_the_device() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(invitation_creds(&broker, "pair_refused"));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 401,
            code: Some("invalid_remote_credential".into()),
            message: "revoked".into(),
        }));
    // The generation dies the deterministic way: its command lane is retired
    // while the socket is still there, which is what the health watch sees.
    let retire = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_refused")
        .and_then(|state| state.command_retire.take())
        .expect("the generation owns its command lane");
    let _ = retire.send(());

    let mut waited = 0;
    while waited < 400 && !host.slots.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert!(
        host.slots.lock().unwrap().is_empty(),
        "a credential the platform refuses must leave the book, or every rebuild retries it"
    );
    assert!(
        server.state.lock().unwrap().get("pair_refused").is_none(),
        "and its generation must not outlive the credential"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// The retry ladder stops at an answer it cannot improve on.
///
/// A start retry exists to wait out a relay that is coming back or a token that
/// is being refreshed. A refused credential is neither: the same request gets the
/// same verdict, so the worker spends its one attempt, records it and lets the
/// status carry the answer.
#[tokio::test]
async fn a_start_retry_that_meets_a_verdict_stops_asking() {
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    let mut creds = PairingCreds {
        handshake_version: 2,
        secure: Some(PairingIdentity::new(now_secs() + 600).expect("a pairing identity")),
        pair_id: "pair_verdict".into(),
        desktop_id: "desktop_verdict".into(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".into(),
        nats_url: "nats://127.0.0.1:1".into(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    if let Some(identity) = creds.secure.as_mut() {
        identity.peer_public_key = Some("peer_verdict".into());
    }
    host.slots.lock().unwrap().push(creds);
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 401,
            code: Some("invalid_remote_credential".into()),
            message: "revoked".into(),
        }));
    // The configuration in which a revocation leaves nothing to serve, so the
    // retry's answer is the verdict itself.
    server.invite_when_empty.store(false, Ordering::Release);
    server.start_requested.store(true, Ordering::Release);

    server.spawn_start_retry();
    let mut waited = 0;
    while waited < 200 && server.start_retry_running.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert!(
        !server.start_retry_running.load(Ordering::Acquire),
        "the worker released its singleton"
    );
    assert_eq!(
        server.start_retry_attempts.load(Ordering::Acquire),
        1,
        "one attempt, then the answer is final"
    );
    assert_eq!(server.status().phase, RemotePhase::Revoked);
    assert!(
        host.slots.lock().unwrap().is_empty(),
        "the refused credential is gone, so no later attempt can meet it again"
    );

    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A watch ends when the machine stops serving, rather than reading the stop as
/// a dead generation.
///
/// A stop cancels the tasks, which is exactly what a crash looks like from the
/// health watch. Counting that as a failure records an `[RT001]` episode and a
/// `reconnect_required` code for a stop nobody suffered. The flag is what the
/// stop clears first; the state is deliberately left published here so the only
/// thing that can end the watch is the intent itself.
#[tokio::test]
async fn a_watch_ends_when_the_machine_stops() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(invitation_creds(&broker, "pair_stopped"));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    server.start_requested.store(false, Ordering::Release);
    tokio::time::sleep(Duration::from_millis(1_400)).await;
    assert_eq!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire),
        0,
        "a stopped machine must not spend an attempt on its own teardown"
    );
    assert_eq!(
        server
            .runtime_failure_window_started
            .load(Ordering::Acquire),
        0,
        "and must not open a failure window for it"
    );
    assert!(
        !server
            .state
            .lock()
            .unwrap()
            .get("pair_stopped")
            .expect("the state is left published")
            .cmd_task
            .is_finished(),
        "nothing was torn down behind the flag: the watch ended on intent alone"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A watch ends when the generation it was started for is gone: a replacement
/// installs its own watch, and two watches over one device would rebuild it
/// twice.
#[tokio::test]
async fn a_watch_ends_when_its_generation_is_gone() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(invitation_creds(&broker, "pair_replaced"));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    // The slot goes away under the watch — a device removed, the machine still
    // asked to serve.
    server.stop_slot("pair_replaced");
    assert!(server.start_requested.load(Ordering::Acquire));
    tokio::time::sleep(Duration::from_millis(1_400)).await;
    assert_eq!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire),
        0,
        "a watch must not rebuild a device the machine no longer serves"
    );
    assert!(
        server.state.lock().unwrap().is_empty(),
        "and must not put a generation back"
    );

    server.shutdown(Duration::from_secs(5)).await.unwrap();
}
