//! What a start, a rebuild and an invitation do with a failing book slot.
//!
//! `start.rs` holds the decisions, not just the plumbing: which class a start
//! failure projects, which slot a rebuild drops, and what happens to the book
//! when the platform says the credential is gone. Each of them is a match arm a
//! user acts on — "sign in again" versus "try later" versus "this device is
//! gone" — so they are asserted here directly instead of through a broker.
use super::test_support::{MemoryHost, TokioExecutor};
use super::*;
use crate::health::unix_millis;
use crate::types::{RemoteFailureReason, RemotePhase};
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn creds_for(pair_id: &str, endpoint: &str) -> PairingCreds {
    PairingCreds {
        handshake_version: 2,
        secure: Some(
            crate::secure::PairingIdentity::new(now_secs() + 600).expect("a pairing identity"),
        ),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".into(),
        nats_url: endpoint.to_string(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    }
}

/// Every class a start can fail with has exactly one answer on the page.
///
/// The mapping is not cosmetic: `Reconnecting` keeps the retry ladder armed,
/// `Revoked` is terminal and stops the entry point, and the reason is what the
/// page renders as the sentence under the status. A class that fell through to
/// the generic `Failed`/`Local` pair would tell a user to check a local fault
/// that does not exist.
#[tokio::test]
async fn every_start_failure_class_projects_its_own_phase_and_reason() {
    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host, Arc::new(TokioExecutor));
    type Case = (
        &'static str,
        fn() -> crate::Error,
        RemotePhase,
        RemoteFailureReason,
    );
    let cases: [Case; 5] = [
        (
            "network",
            || crate::Error::RemoteTransport("Failed to connect to NATS: refused".into()),
            RemotePhase::Reconnecting,
            RemoteFailureReason::Network,
        ),
        (
            "server",
            || crate::Error::Remote {
                status: 500,
                code: None,
                message: "platform fell over".into(),
            },
            RemotePhase::Reconnecting,
            RemoteFailureReason::RemoteServer,
        ),
        (
            "revoked",
            || crate::Error::Remote {
                status: 401,
                code: Some("invalid_remote_credential".into()),
                message: "revoked".into(),
            },
            RemotePhase::Revoked,
            RemoteFailureReason::CredentialRevoked,
        ),
        (
            "service_authorization",
            || crate::Error::RemoteAuthorization("the relay refused this bridge".into()),
            RemotePhase::Failed,
            RemoteFailureReason::ServiceAuthorization,
        ),
        (
            "account_authorization",
            || crate::Error::AccountAuthorization("no account key".into()),
            RemotePhase::Failed,
            RemoteFailureReason::AccountAuthorization,
        ),
    ];
    for (code, make, phase, reason) in cases {
        let status = server
            .start_failure(make())
            .unwrap_or_else(|_| panic!("{code} is a class the page can name"));
        assert_eq!(status.phase, phase, "{code}: {status:?}");
        assert_eq!(status.reason, Some(reason), "{code}: {status:?}");
        assert_eq!(
            server.last_error_code.lock().unwrap().as_deref(),
            Some(code),
            "the page reads this code, not the match arm"
        );
        // A retryable class carries the ladder's progress; a terminal one has no
        // "next attempt" to show, because there will not be one.
        let retryable = matches!(code, "network" | "server");
        assert_eq!(
            status.recovery.is_some(),
            retryable,
            "{code} must{} announce a retry: {status:?}",
            if retryable { "" } else { " not" }
        );
    }
    // A local fault is not a status at all: it must reach the caller as the
    // error it is, or the page would report a platform problem that never
    // happened.
    let local = crate::Error::Message("Invalid desktop NKey".into());
    assert!(server.start_failure(local).is_err());
}

/// `pair_new_device` is the one button: with nothing paired it replaces the
/// pairing (so the platform hands back the same code), and with a device in the
/// book it adds a second one beside it.
///
/// Both answers go through the hosting command's own invitation, which is the
/// point: pairing twice must never leave the book holding a device nobody can
/// claim again.
#[tokio::test]
async fn pairing_a_new_device_replaces_an_empty_book_and_adds_to_a_held_one() {
    let host = Arc::new(MemoryHost::default());
    let (entered, observed) = tokio::sync::oneshot::channel();
    let (deliver, invited) = tokio::sync::oneshot::channel();
    *host.invitation.lock().unwrap() = Some((entered, invited));
    let server = Supervisor::new(host.clone(), Arc::new(TokioExecutor));

    // Nothing paired: the request is a re-pair and still asks the host for an
    // invitation. The host refusing is what makes this fast — the decision under
    // test is which path the call takes, not what a broker does next.
    let pairing = {
        let server = server.clone();
        tokio::spawn(async move { server.pair_new_device().await })
    };
    observed
        .await
        .expect("an empty book asks for an invitation");
    // The host's own invitation is abandoned: the request must come back as a
    // fault rather than as a bridge that was never asked to exist.
    drop(deliver);
    assert!(pairing.await.unwrap().is_err());

    // One device holds the book: the same call adds beside it rather than
    // replacing what is already serving.
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_held", "nats://127.0.0.1:1"));
    let (entered, observed) = tokio::sync::oneshot::channel();
    let (deliver, invited) = tokio::sync::oneshot::channel();
    *host.invitation.lock().unwrap() = Some((entered, invited));
    let pairing = {
        let server = server.clone();
        tokio::spawn(async move { server.pair_new_device().await })
    };
    observed
        .await
        .expect("a held book asks for a second invitation");
    drop(deliver);
    assert!(pairing.await.unwrap().is_err());
    assert_eq!(
        host.slots.lock().unwrap().len(),
        1,
        "a declined invitation must not take the serving device with it"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A credential the platform refuses is not served, and the start answers with
/// that refusal instead of "on, serving nothing".
///
/// The two readings have to agree: a revocation noticed mid-run ends the
/// generation and reports `Revoked`, so a start that meets the same verdict must
/// not report the empty state of an unpaired machine.
#[tokio::test]
async fn a_refused_credential_is_the_starts_answer_and_leaves_no_slot_behind() {
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_revoked", "nats://127.0.0.1:1"));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Remote {
            status: 401,
            code: Some("invalid_remote_credential".into()),
            message: "revoked".into(),
        }));
    let server = Supervisor::new(host.clone(), Arc::new(TokioExecutor));
    // The switch is on, but this start mints nothing: that is the configuration
    // in which a revocation leaves the machine with no answer but the fault.
    server.invite_when_empty.store(false, Ordering::Release);

    let error = server
        .establish_slots()
        .await
        .err()
        .expect("a revoked device is a fault, not an empty book");
    assert_eq!(
        crate::pairing::error_code(&error),
        Some("revoked"),
        "{error:?}"
    );
    assert!(
        host.slots.lock().unwrap().is_empty(),
        "the refused credential must be forgotten, or every start retries it"
    );
}

/// A refresh that fails for any other reason is not a verdict on the device: the
/// book keeps it, and the error reaches the caller unchanged so the class survives.
#[tokio::test]
async fn a_refresh_that_is_not_a_refusal_keeps_the_device_and_propagates() {
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_flaky", "nats://127.0.0.1:1"));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::RemoteTransport(
            "tls handshake timed out".into(),
        )));
    let server = Supervisor::new(host.clone(), Arc::new(TokioExecutor));

    let error = server
        .establish_slots()
        .await
        .err()
        .expect("a transport failure is reported, not swallowed");
    assert_eq!(
        crate::pairing::error_code(&error),
        Some("network"),
        "{error:?}"
    );
    assert_eq!(
        host.slots.lock().unwrap().len(),
        1,
        "a relay that is briefly offline is not a device that is gone"
    );
}

/// A rebuild that stops at the retirement fence must not leave its candidate
/// looking ready.
///
/// Publication comes before the fence on purpose — the replacement is what serves
/// the device — so a fence that never closes has to take that publication back,
/// or the page shows a bridge that is serving and no lane is watching. The
/// injection is the only way to fail the fence deterministically; everything else
/// in the path is the shipping one.
#[tokio::test]
async fn a_rebuild_that_cannot_close_its_fence_takes_its_publication_back() {
    use super::test_support::RecoveringExecutor;
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let creds = creds_for("pair_fence", broker.url());
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let first = server
        .state
        .lock()
        .unwrap()
        .get("pair_fence")
        .map(|state| state.generation_id)
        .expect("a generation is installed");

    server
        .hooks
        .inject_retirement_failure
        .store(1, Ordering::SeqCst);
    let retire = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_fence")
        .and_then(|state| state.command_retire.take())
        .expect("the generation owns its command lane");
    let _ = retire.send(());

    let mut waited = 0;
    while waited < 400 {
        let recovering = matches!(
            *server.last_error_code.lock().unwrap(),
            Some(ref code) if code == "network" || code == "reconnect_required"
        );
        if recovering {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_fence")
            .is_none_or(|state| state.generation_id == first),
        "the candidate whose fence failed must not stay published"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A pairing created before the signed handshake cannot be upgraded in place:
/// when its generation dies the device is forgotten, not served for ever.
///
/// Serving it would mean presenting a credential the relay will keep refusing,
/// which is the state the whole recovery ladder exists to leave.
#[tokio::test]
async fn a_device_with_an_unupgradable_pairing_is_forgotten_when_its_generation_dies() {
    use super::test_support::RecoveringExecutor;
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let mut creds = creds_for("pair_legacy", broker.url());
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    // The book now holds a pre-v2 row — what an install from before the signed
    // handshake still has on disk.
    creds.handshake_version = 1;
    creds.secure = None;
    host.slots.lock().unwrap().clear();
    host.slots.lock().unwrap().push(creds);

    broker.close_connections();
    // The lane death is produced the deterministic way the rebuild tests use: the
    // generation's command lane is retired, so its task is finished while the
    // socket is still there.
    if let Some(retire) = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_legacy")
        .and_then(|state| state.command_retire.take())
    {
        let _ = retire.send(());
    }
    let mut waited = 0;
    while waited < 400 && !host.slots.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert!(
        host.slots.lock().unwrap().is_empty(),
        "an unupgradable pairing must leave the book instead of being served"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A validation surface whose listener can be refused and then granted.
///
/// `validation_enabled` is the switch the shipping desktop turns on for its
/// local browser client, and it is the only thing that makes the web arms in
/// `start_slot` and `spawn_web_reconnect` run at all. The surface's own task is a
/// pending future: what is asserted is that the bridge records and retries the
/// listener, not what the listener serves.
struct ValidationExecutor {
    refuse_bind: std::sync::atomic::AtomicBool,
    attempts: std::sync::atomic::AtomicU64,
}
impl Default for ValidationExecutor {
    fn default() -> Self {
        Self {
            refuse_bind: std::sync::atomic::AtomicBool::new(true),
            attempts: std::sync::atomic::AtomicU64::new(0),
        }
    }
}
impl TaskExecutor for ValidationExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
    fn options(&self) -> RuntimeOptions {
        RuntimeOptions {
            publisher: PublisherTiming::new(
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(20),
            )
            .expect("a nonzero fixture cadence"),
            refresh_tick: std::time::Duration::from_secs(30),
            expired_retry: std::time::Duration::from_secs(30),
            transfer_cleanup: std::time::Duration::from_secs(30),
            reply_ttl: std::time::Duration::from_secs(30),
            automatic_recovery: true,
            revoke_cleanup: false,
        }
    }
    fn connection_options(&self) -> crate::connection::ConnectionOptions {
        crate::connection::ConnectionOptions::default().for_loopback_fixture()
    }
    fn validation_enabled(&self) -> bool {
        true
    }
    fn bind_validation(&self) -> BoxFuture<'_, Result<ValidationSurface, crate::Error>> {
        self.attempts.fetch_add(1, Ordering::AcqRel);
        let refused = self.refuse_bind.load(Ordering::Acquire);
        Box::pin(async move {
            if refused {
                return Err(crate::Error::Message("the validation port is taken".into()));
            }
            Ok(ValidationSurface {
                task: Box::pin(std::future::pending()),
                url: "http://127.0.0.1:1/".into(),
                lan_url: None,
            })
        })
    }
}

/// A listener that could not bind is not fatal and is not silence: the first
/// status carries the warning, and the bridge keeps retrying until the port is
/// free — then it installs the surface without asking anyone.
#[tokio::test]
async fn a_web_listener_that_could_not_bind_is_retried_and_installed() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_web", broker.url()));
    let executor = Arc::new(ValidationExecutor::default());
    let server = Supervisor::new(host.clone(), executor.clone());

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    assert_eq!(
        status.warning_code.as_deref(),
        Some("web_bind"),
        "the first status is where the page learns the listener is missing"
    );
    let mut waited = 0;
    while waited < 200 && executor.attempts.load(Ordering::Acquire) < 2 {
        // Each status poll is what re-arms the retry in the shipping app.
        server.status();
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    assert!(
        executor.attempts.load(Ordering::Acquire) >= 2,
        "a refused listener must be retried, not reported once and forgotten"
    );

    executor.refuse_bind.store(false, Ordering::Release);
    let mut waited = 0;
    while waited < 200
        && server
            .state
            .lock()
            .unwrap()
            .get("pair_web")
            .is_none_or(|state| state.web_task.is_none())
    {
        server.status();
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    let (web_task_present, web_url) = {
        let state = server.state.lock().unwrap();
        let state = state
            .get("pair_web")
            .expect("the bridge still serves the device");
        (state.web_task.is_some(), state.web_url.clone())
    };
    assert!(web_task_present, "the surface is installed");
    assert_eq!(web_url.as_deref(), Some("http://127.0.0.1:1/"));
    assert_eq!(
        server.web_reconnect_attempts.load(Ordering::Acquire),
        0,
        "a listener that came back resets the attempt budget"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A rebuild that fails with a fault the page cannot classify still has to arm
/// the watch again, or nothing is left watching that device.
///
/// A mint that comes back as a local fault (a disk that will not write) has no
/// error code, so `start_failure` hands the error back instead of projecting it.
/// That is the arm the `reconnect_required` code exists for: the machine is not
/// serving, and the one honest thing to say is that a reconnect is needed.
#[tokio::test]
async fn a_rebuild_that_fails_without_a_class_asks_for_a_reconnect() {
    use super::test_support::RecoveringExecutor;
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_unwritable", broker.url()));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let first = server
        .state
        .lock()
        .unwrap()
        .get("pair_unwritable")
        .map(|state| state.generation_id)
        .expect("a generation is installed");

    // The rebuild's mint fails locally: nothing about the relay, so the answer is
    // not a phase — it is the fault itself.
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::Message("no space left on device".into())));
    let retire = server
        .state
        .lock()
        .unwrap()
        .get_mut("pair_unwritable")
        .and_then(|state| state.command_retire.take())
        .expect("the generation owns its command lane");
    let _ = retire.send(());

    let mut waited = 0;
    while waited < 400
        && *server.last_error_code.lock().unwrap() != Some("reconnect_required".to_string())
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert_eq!(
        *server.last_error_code.lock().unwrap(),
        Some("reconnect_required".to_string()),
        "a rebuild with no class is reported as a reconnect, not as silence"
    );
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .get("pair_unwritable")
            .is_none_or(|state| state.generation_id == first),
        "a rebuild that never installed must not leave its candidate published"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A rebuild past its burst budget names its slow retry instead of going quiet.
#[tokio::test]
async fn a_rebuild_past_its_burst_budget_names_its_slow_retry() {
    use super::test_support::RecoveringExecutor;

    let host = Arc::new(MemoryHost::default());
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));
    server
        .runtime_reconnect_attempts
        .store(MAX_RUNTIME_RECONNECT_ATTEMPTS, Ordering::Release);
    server
        .runtime_failure_window_started
        .store(unix_millis(), Ordering::Release);

    server.spawn_runtime_reconnect("pair_absent".to_string(), 7);

    let mut waited = 0;
    while waited < 200
        && server.runtime_reconnect_attempts.load(Ordering::Acquire)
            <= MAX_RUNTIME_RECONNECT_ATTEMPTS
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    assert!(
        server.runtime_reconnect_attempts.load(Ordering::Acquire) > MAX_RUNTIME_RECONNECT_ATTEMPTS,
        "the attempt that spends the cooldown is recorded, not dropped"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
