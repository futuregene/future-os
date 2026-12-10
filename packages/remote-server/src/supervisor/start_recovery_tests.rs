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
    /// Whether a generation that dies is rebuilt. The surface's entries are
    /// reached from different sides of that switch: `start_slot` retries a
    /// failed bind through `spawn_web_reconnect`, which does nothing at all
    /// when the product is not asked to recover on its own.
    recovery: bool,
}
impl Default for ValidationExecutor {
    fn default() -> Self {
        Self {
            refuse_bind: std::sync::atomic::AtomicBool::new(true),
            attempts: std::sync::atomic::AtomicU64::new(0),
            recovery: true,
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
            automatic_recovery: self.recovery,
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

/// A listener that is free when the bridge comes up is installed by the start
/// itself, and the statuses that follow report it without a warning.
///
/// The arm is the ordinary case of the surface — the reason it also needs
/// asserting is that the *retry* path is the one the restoration test above
/// drives, and a start that binds first time must not be mistaken for one that
/// failed and then recovered.
#[tokio::test]
async fn a_web_listener_that_binds_first_time_is_installed_by_the_start() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_web_ok", broker.url()));
    let executor = Arc::new(ValidationExecutor::default());
    executor.refuse_bind.store(false, Ordering::Release);
    let server = Supervisor::new(host.clone(), executor.clone());

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    assert_eq!(
        status.warning_code, None,
        "a surface that bound is not a warning: {status:?}"
    );
    let (web_task, web_url, web_lan_url) = {
        let state = server.state.lock().unwrap();
        let state = state
            .get("pair_web_ok")
            .expect("the generation is installed");
        (
            state.web_task.is_some(),
            state.web_url.clone(),
            state.web_lan_url.clone(),
        )
    };
    assert!(web_task, "the start installed the listener it bound");
    assert_eq!(web_url.as_deref(), Some("http://127.0.0.1:1/"));
    assert_eq!(web_lan_url, None, "a loopback-only surface has no LAN url");
    assert_eq!(
        server.web_reconnect_attempts.load(Ordering::Acquire),
        0,
        "nothing had to be retried"
    );
    assert_eq!(
        server.web_owner.lock().unwrap().as_deref(),
        Some("pair_web_ok"),
        "the one listener the process has is owned by this slot"
    );

    // Losing the slot loses the ownership with it, or the next slot to bind
    // would be told the surface is taken.
    server.stop_slot("pair_web_ok");
    assert_eq!(
        server.web_owner.lock().unwrap().as_deref(),
        None,
        "stopping the owning slot releases the browser surface"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A start that reaches the relay after failing on the network consumes the
/// episode it recovered from, exactly once.
///
/// The line it writes is the only record that a machine was down and came back;
/// leaving the episode armed would make the next failure report as a
/// continuation of a fault that had already ended.
#[tokio::test]
async fn a_start_that_finds_the_relay_again_consumes_its_failure_episode() {
    use super::test_support::RecoveringExecutor;
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_episode", broker.url()));
    host.refresh_answers
        .lock()
        .unwrap()
        .push_back(Err(crate::Error::RemoteTransport(
            "Failed to connect to NATS: refused".into(),
        )));
    let server = Supervisor::new(host.clone(), Arc::new(RecoveringExecutor));

    let failed = server.start().await.expect("a network fault is a status");
    assert_eq!(failed.phase, RemotePhase::Reconnecting, "{failed:?}");
    assert_eq!(
        server.last_error_code.lock().unwrap().as_deref(),
        Some("network"),
        "the fault is recorded before the retry"
    );

    let recovered = server.start().await.expect("the retry starts");
    assert_eq!(recovered.phase, RemotePhase::Ready, "{recovered:?}");
    assert_eq!(recovered.warning_code, None, "{recovered:?}");
    assert!(
        server.start_failures.recovered().is_none(),
        "the start that served the device consumed the episode it recovered from"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A replacement takes the listener its predecessor owned with it.
///
/// The browser surface is one listener for the process, so the generation that
/// is being retired is the one holding it. Retiring only its command lane leaves
/// a surface serving a generation nobody reads — the state in which the page
/// answers from a bridge that is gone.
#[tokio::test]
async fn a_replacement_retires_the_listener_its_predecessor_owned() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_web_replace", broker.url()));
    let executor = Arc::new(ValidationExecutor::default());
    executor.refuse_bind.store(false, Ordering::Release);
    let server = Supervisor::new(host.clone(), executor.clone());

    let first = server.start().await.expect("the bridge starts");
    assert_eq!(first.phase, RemotePhase::Ready, "{first:?}");
    let first_generation = server
        .state
        .lock()
        .unwrap()
        .get("pair_web_replace")
        .map(|state| state.generation_id)
        .expect("a generation is installed");

    // The switch is off and on again: a full start, which replaces the binding
    // generation rather than reusing it.
    let second = server.start().await.expect("the replacement starts");
    assert_eq!(second.phase, RemotePhase::Ready, "{second:?}");
    let (generation, web_task) = {
        let state = server.state.lock().unwrap();
        let state = state
            .get("pair_web_replace")
            .expect("the replacement is installed");
        (state.generation_id, state.web_task.is_some())
    };
    assert_ne!(generation, first_generation, "the generation was rebuilt");
    assert!(
        web_task,
        "the browser surface came back with the replacement, not only with the first generation"
    );
    assert_eq!(executor.attempts.load(Ordering::Acquire), 2);

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A failed listener is not retried by a product that is not asked to recover on
/// its own: the warning is the answer, and no worker is armed behind it.
#[tokio::test]
async fn a_failed_listener_is_not_retried_without_automatic_recovery() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_web_manual", broker.url()));
    let executor = Arc::new(ValidationExecutor {
        recovery: false,
        ..ValidationExecutor::default()
    });
    let server = Supervisor::new(host.clone(), executor.clone());

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    assert_eq!(
        status.warning_code.as_deref(),
        Some("web_bind"),
        "the surface is still missing, and the page is told so"
    );
    assert_eq!(
        server.web_reconnect_attempts.load(Ordering::Acquire),
        0,
        "no retry worker was armed"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        executor.attempts.load(Ordering::Acquire),
        1,
        "and the listener was not asked for a second time"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}

/// A second reconnect request replaces the listener that is already installed
/// instead of leaving a second one behind.
///
/// The surface is one listener per process: two of them would fight for the port
/// and the loser's page would answer nothing while the status still says the
/// browser client is up.
#[tokio::test]
async fn a_second_web_reconnect_replaces_the_listener_already_installed() {
    use crate::fake_broker::FakeBroker;

    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    host.slots
        .lock()
        .unwrap()
        .push(creds_for("pair_web_twice", broker.url()));
    let executor = Arc::new(ValidationExecutor::default());
    executor.refuse_bind.store(false, Ordering::Release);
    let server = Supervisor::new(host.clone(), executor.clone());
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");

    server.spawn_web_reconnect("pair_web_twice".to_string());
    let mut waited = 0;
    while waited < 200 && server.web_reconnect_running.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        waited += 1;
    }
    assert!(
        !server.web_reconnect_running.load(Ordering::Acquire),
        "the reconnect finished"
    );
    assert_eq!(
        executor.attempts.load(Ordering::Acquire),
        2,
        "the listener was rebuilt"
    );
    let (web_task, web_url) = {
        let state = server.state.lock().unwrap();
        let state = state
            .get("pair_web_twice")
            .expect("the generation still serves");
        (state.web_task.is_some(), state.web_url.clone())
    };
    assert!(web_task, "one listener is installed, not none");
    assert_eq!(web_url.as_deref(), Some("http://127.0.0.1:1/"));
    assert_eq!(
        server.web_owner.lock().unwrap().as_deref(),
        Some("pair_web_twice"),
        "and the slot still owns it"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}
