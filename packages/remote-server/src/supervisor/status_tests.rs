//! The status projection's exceptional readings.
//!
//! [`super::status`] derives health from a live generation instead of assuming
//! that "the map entry exists" means "the bridge serves". The happy path is
//! covered by the broker tests; these drive the states a *user* reads when
//! something is wrong — a refused credential, a dead generation, a socket that
//! went away, a machine that is on but serving nothing — and the row fields that
//! only appear in those states.
use super::test_support::{paired_host, BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::services::PairingHost;
use crate::types::{DeviceControl, RemoteFailureReason, RemotePhase};
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn saved_pairing(broker: &FakeBroker, pair_id: &str) -> PairingCreds {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    PairingCreds {
        handshake_version: 2,
        secure: Some(identity),
        pair_id: pair_id.to_string(),
        desktop_id: "desktop_status".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

/// A bridge whose single generation is up and Ready, with the host handle the
/// book lives in (a status about "no device" has to take the device away).
async fn started(broker: &FakeBroker, pair_id: &str) -> (Arc<MemoryHost>, Arc<Supervisor>) {
    let (host, server) = paired_host(saved_pairing(broker, pair_id));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(
        status.phase,
        RemotePhase::Ready,
        "the fixture bridge must be Ready before the projection is disturbed: {:?} ({:?})",
        status.phase,
        status.reason
    );
    (host, server)
}

/// A generation whose socket is gone but whose health says nothing is wrong is
/// exactly what the renderer must not call "connected": the client reports
/// `Network`, and the phase says whether the machine still intends to serve.
///
/// The client is replaced with one connected without the health callback, so the
/// drop below is the only fact that reaches the projection — this is about the
/// projection's own input, not about the runtime's recovery.
#[tokio::test]
async fn a_socket_that_went_away_is_a_network_failure() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_network").await;
    let plain = async_nats::connect(broker.url())
        .await
        .expect("a client without the health callback");
    server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_network")
        .expect("the generation is installed")
        .client = plain;
    broker.shutdown();

    let mut status = server.status_focused(Some("pair_network"));
    for _ in 0..100 {
        if status.reason == Some(RemoteFailureReason::Network) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        status = server.status_focused(Some("pair_network"));
    }
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::Network),
        "a client that is not connected is a network fact"
    );
    assert_eq!(
        status.phase,
        RemotePhase::Reconnecting,
        "a requested bridge is retrying, not failed"
    );
    let recovery = status
        .recovery
        .expect("a reconnecting bridge says which attempt it is on");
    assert_eq!(
        recovery.max_attempts, None,
        "a network recovery spends the startup budget, not the generation one"
    );

    // The same socket, on a bridge nobody asked to serve: the answer is final.
    server.start_requested.store(false, Ordering::Release);
    let status = server.status_focused(Some("pair_network"));
    assert_eq!(status.phase, RemotePhase::Failed);
    assert_eq!(status.reason, Some(RemoteFailureReason::Network));
    server.stop();
}

/// A startup retry that has already scheduled its next attempt reports when it
/// will be, so the page can count down instead of saying "reconnecting" forever.
#[tokio::test]
async fn a_scheduled_startup_retry_names_its_next_attempt() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_retry").await;
    let plain = async_nats::connect(broker.url())
        .await
        .expect("a client without the health callback");
    server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_retry")
        .expect("the generation is installed")
        .client = plain;
    broker.shutdown();
    let at = crate::health::unix_millis() + 5_000;
    server.start_retry_next_at.store(at, Ordering::Release);

    let mut status = server.status_focused(Some("pair_retry"));
    for _ in 0..100 {
        if status.reason == Some(RemoteFailureReason::Network) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        status = server.status_focused(Some("pair_retry"));
    }
    assert_eq!(
        status.recovery.and_then(|progress| progress.next_retry_at),
        Some(at),
        "the scheduled attempt is part of the answer"
    );
    server.stop();
}

/// The browser listener is one per process and belongs to one slot; one that
/// died with its retry budget spent is a warning, not a silent absence.
#[tokio::test]
async fn a_dead_browser_listener_without_budget_is_a_warning() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_web").await;
    *server.web_owner.lock().unwrap() = Some("pair_web".to_string());
    server
        .web_reconnect_attempts
        .store(MAX_WEB_RECONNECT_ATTEMPTS, Ordering::Release);

    let projection = server.project_status(Some("pair_web"), true);
    assert_eq!(
        projection.status.warning_code.as_deref(),
        Some("web_bind"),
        "a listener that is gone and out of retries is a warning"
    );
    assert!(
        projection.retry_web.is_none(),
        "and not a reconnection that will never happen"
    );

    // One retry left: the listener is rebuilt instead of reported.
    server
        .web_reconnect_attempts
        .store(MAX_WEB_RECONNECT_ATTEMPTS - 1, Ordering::Release);
    let projection = server.project_status(Some("pair_web"), true);
    assert_eq!(projection.status.warning_code, None);
    assert_eq!(projection.retry_web.as_deref(), Some("pair_web"));
    server.stop();
}

/// A generation can die while the socket is up: one of the five tasks that make
/// a bridge exits, and from then on the machine answers nothing. The status has
/// to spend the crash-loop budget and say so, and stop saying "reconnecting"
/// once the budget is gone.
#[tokio::test]
async fn a_dead_generation_is_reported_until_its_rebuild_budget_is_spent() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_dead").await;
    server
        .state
        .lock()
        .unwrap()
        .get("pair_dead")
        .expect("the generation is installed")
        .cmd_task
        .abort();
    for _ in 0..100 {
        if server
            .state
            .lock()
            .unwrap()
            .get("pair_dead")
            .unwrap()
            .cmd_task
            .is_finished()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let status = server.status_focused(Some("pair_dead"));
    assert_eq!(status.phase, RemotePhase::Reconnecting);
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::GenerationUnhealthy)
    );
    let recovery = status.recovery.expect("the attempt is reported");
    assert_eq!(
        recovery.max_attempts,
        Some(MAX_RUNTIME_RECONNECT_ATTEMPTS as u64),
        "a dead generation spends the rebuild budget, and the reader is told its size"
    );

    // The retired generation's row still carries the relay facts: a spent budget
    // is a wait, and the lane the device used to have is reported as down.
    server
        .runtime_reconnect_attempts
        .store(MAX_RUNTIME_RECONNECT_ATTEMPTS, Ordering::Release);
    server
        .runtime_failure_window_started
        .store(crate::health::unix_millis(), Ordering::Release);
    {
        let state = server.state.lock().unwrap();
        state
            .get("pair_dead")
            .unwrap()
            .nats_health
            .command_lane_down();
    }
    let status = server.status_focused(Some("pair_dead"));
    let relay = &status.devices[0].relay;
    assert!(
        relay.command_lane.starts_with("down("),
        "a deaf lane is a duration, not a boolean: {}",
        relay.command_lane
    );
    assert!(
        relay.next_attempt_in_sec.is_some(),
        "a spent budget names the cooldown it is waiting out"
    );

    // Nothing was asked to serve any more: the same generation is a failure.
    server.start_requested.store(false, Ordering::Release);
    let status = server.status_focused(Some("pair_dead"));
    assert_eq!(status.phase, RemotePhase::Failed);
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::GenerationUnhealthy)
    );
    let relay = &status.devices[0].relay;
    assert_eq!(
        relay.next_attempt_in_sec, None,
        "a stopped bridge schedules no rebuild"
    );
    server.stop();
}

/// A refused credential that was already renewed is not an expired one: the
/// relay will not honour this machine at all, and the status must not promise a
/// retry that its own policy will not make.
#[tokio::test]
async fn a_refused_renewed_grant_outranks_every_other_failure() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_refused").await;
    {
        let state = server.state.lock().unwrap();
        let health = &state.get("pair_refused").unwrap().nats_health;
        health
            .credential_was_refreshed
            .store(true, Ordering::Release);
        health
            .credential_expires_at
            .store((now_secs() + 600) as u64, Ordering::Release);
        health.mark_authorization_rejected();
    }

    let status = server.status_focused(Some("pair_refused"));
    assert_eq!(status.phase, RemotePhase::Failed);
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::ServiceAuthorization)
    );
    assert!(
        status.devices[0].relay.last_issue_at.is_some(),
        "the moment of the refusal is shown, not reconstructed from the phase"
    );
    server.stop();
}

/// The three answers while a grant is being replaced: the phase names the
/// renewal, the row says `pending`, and after repeated failed mints it says how
/// many instead of pretending the renewal is merely slow.
#[tokio::test]
async fn a_renewal_in_progress_and_one_that_is_stuck_read_differently() {
    let broker = FakeBroker::start().await;
    let (_host, server) = started(&broker, "pair_renew").await;
    server.credential_refreshing.store(true, Ordering::Release);

    let status = server.status_focused(Some("pair_renew"));
    assert_eq!(status.phase, RemotePhase::Refreshing);
    assert_eq!(status.reason, Some(RemoteFailureReason::CredentialExpired));
    assert_eq!(
        status.devices[0].relay.refreshing.as_deref(),
        Some("pending"),
        "a renewal in flight is not a healthy link"
    );

    {
        let state = server.state.lock().unwrap();
        let health = &state.get("pair_renew").unwrap().nats_health;
        for _ in 0..crate::health::MINT_FAILURES_BEFORE_STUCK {
            health.note_mint_failure();
        }
    }
    let status = server.status_focused(Some("pair_renew"));
    assert_eq!(
        status.devices[0].relay.refreshing,
        Some(format!(
            "stuck({})",
            crate::health::MINT_FAILURES_BEFORE_STUCK
        )),
        "three missed mints is a stuck renewal, and the count is shown"
    );
    server.stop();
}

/// A machine that is on with nothing to serve is `Enabled`, not `Stopped`, and a
/// caller that named a device still gets that device back — even though there is
/// no row to point at.
#[tokio::test]
async fn an_on_machine_with_no_device_is_enabled_not_stopped() {
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start_requested.store(true, Ordering::Release);
    // The user turned the switch on for a machine with nothing paired, rather
    // than asking for an invitation to add one.
    server.invite_when_empty.store(false, Ordering::Release);

    let status = server.status_focused(None);
    assert_eq!(status.phase, RemotePhase::Enabled);
    assert_eq!(status.reason, None);
    assert!(status.devices.is_empty());
    assert_eq!(status.pair_id, "");

    let status = server.status_focused(Some("pair_asked"));
    assert_eq!(status.phase, RemotePhase::Enabled);
    assert_eq!(
        status.pair_id, "",
        "with neither a runtime nor a book entry there is no row to answer about"
    );

    // And the same machine whose runtime outlived its book entry: the row is not
    // listed (the device is gone), so the answer is the same "serving nothing".
    let broker = FakeBroker::start().await;
    let (host, server) = started(&broker, "pair_orphan").await;
    host.clear().expect("the book empties");
    server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_orphan")
        .expect("the generation is installed")
        .pairing_code = None;
    let status = server.status_focused(None);
    assert_eq!(status.phase, RemotePhase::Enabled);
    assert!(status.devices.is_empty());
    // A caller that asked about the device by name still gets it back: the row
    // is gone, but the question was about that device.
    let status = server.status_focused(Some("pair_orphan"));
    assert_eq!(status.phase, RemotePhase::Enabled);
    assert_eq!(status.pair_id, "pair_orphan");
    assert!(status.devices.is_empty());
    server.stop();
}

/// An invitation nobody has claimed yet is a row in the status even though it is
/// not a device in the book, and it reads as a code — never as a connected or
/// present device.
#[tokio::test]
async fn an_unclaimed_invitation_is_a_row_and_never_a_connected_device() {
    let broker = FakeBroker::start().await;
    let (host, server) = started(&broker, "pair_invite").await;
    {
        let mut state = server.state.lock().unwrap();
        let live = state.get_mut("pair_invite").expect("the generation");
        live.pairing_code = Some("CODE123".to_string());
        live.pairing_code_expires_at = Some(now_secs() + 600);
        live.pairing_confirmed.store(false, Ordering::Release);
    }
    // The invitation is not a device yet: it becomes one at the handshake.
    host.clear().expect("the book empties");
    server.set_catalogue_lane("pair_invite", 1);

    let status = server.status_focused(None);
    assert_eq!(status.devices.len(), 1, "the invitation is on screen");
    let row = &status.devices[0];
    assert_eq!(row.pairing_code.as_deref(), Some("CODE123"));
    assert_eq!(
        row.catalogue_lane,
        crate::types::CatalogueLane::Delta,
        "the row reports the lane this generation was told to serve"
    );
    assert!(!row.connected, "an invitation has nobody behind it");
    assert!(!row.present, "nor a client that answered it");
    assert_eq!(status.pairing_code.as_deref(), Some("CODE123"));
    let shown = server.shown_invitations();
    assert_eq!(
        shown,
        vec!["pair_invite".to_string()],
        "the invitation is one the cap rules must leave alone"
    );

    // Once claimed it stops being an invitation: the same row is a device.
    server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_invite")
        .unwrap()
        .pairing_confirmed
        .store(true, Ordering::Release);
    assert!(server.shown_invitations().is_empty());
    server.stop();
}

/// Every answer a stopped machine can give, taken from the one record that
/// survives a generation: the last error code.
#[test]
fn a_stopped_machine_explains_itself_from_the_last_error_code() {
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(saved_pairing_for("pair_offline"));
    let server = Supervisor::new(host, Arc::new(BridgeExecutor));

    let cases = [
        (
            "revoked",
            RemotePhase::Revoked,
            RemoteFailureReason::CredentialRevoked,
        ),
        (
            "account_authorization",
            RemotePhase::Failed,
            RemoteFailureReason::AccountAuthorization,
        ),
        (
            "service_authorization",
            RemotePhase::Failed,
            RemoteFailureReason::ServiceAuthorization,
        ),
        (
            "reconnect_required",
            RemotePhase::Failed,
            RemoteFailureReason::GenerationUnhealthy,
        ),
        (
            "server",
            RemotePhase::Reconnecting,
            RemoteFailureReason::RemoteServer,
        ),
        ("weird", RemotePhase::Failed, RemoteFailureReason::Local),
    ];
    for (code, phase, reason) in cases {
        *server.last_error_code.lock().unwrap() = Some(code.to_string());
        let status = server.status_focused(None);
        assert_eq!(status.phase, phase, "code {code}");
        assert_eq!(status.reason, Some(reason), "code {code}");
        assert!(
            status.devices.iter().all(|row| !row.connected),
            "nothing is running, so no row is connected: {code}"
        );
    }

    // A stopped machine still lists its devices — as offline rows — and a caller
    // that names one gets that row's identity back.
    let status = server.status_focused(Some("pair_offline"));
    assert_eq!(status.phase, RemotePhase::Failed);
    assert_eq!(status.pair_id, "pair_offline");
    assert_eq!(status.devices.len(), 1);
    assert_eq!(status.devices[0].control, DeviceControl::Standby);
    assert!(!status.devices[0].connected);
}

/// A pairing that is in the book but has no runtime anywhere.
fn saved_pairing_for(pair_id: &str) -> PairingCreds {
    PairingCreds {
        handshake_version: 2,
        secure: None,
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: "nats://127.0.0.1:1".to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: 0,
        control_url: None,
    }
}
