//! What the controller runtime does when a grant ages, a host is offline, or the
//! app shuts down.
//!
//! These are the paths a healthy fixture never takes: a grant inside its
//! rotation window, a pairing whose grant lapsed while it was offline, a book
//! with a host that cannot be reached, and the shutdown that has to wait for its
//! own tasks. Each one is a decision (rotate *now*, renew *this* grant, report
//! *that* host) that only the real worker threads can make, so they are driven
//! through the real client rather than asserted on paper.
use crate::broker_fixture::{connected, recorder, Fixture, DESKTOP, DEVICE, PAIR};
use crate::credentials::PeerRecord;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Wait for `done` to hold, failing with `why` after `budget`.
async fn wait_until(budget: Duration, why: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + budget;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{why}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A second pairing in the same book, whose grant is expired and whose address
/// reaches nothing: the host the app is paired with but not connected to.
fn lapsed_peer(desktop: &str, expires_at: i64) -> PeerRecord {
    PeerRecord {
        creds: crate::credentials::PeerCreds {
            pair_id: format!("pair_{desktop}"),
            desktop_id: desktop.to_string(),
            device_id: DEVICE.to_string(),
            nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
            user_jwt: "lapsed-token-fixture".into(),
            refresh_token: "lapsed-refresh-fixture".into(),
            nats_url: "nats://127.0.0.1:1".into(),
            nats_ws_url: "ws://127.0.0.1:1".into(),
            jwt_expires_at: expires_at,
            token_url: "http://127.0.0.1:1/client/v1/remote/auth/token".into(),
            secure: None,
        },
        label: Default::default(),
    }
}

/// A grant that lapsed while its host was offline is renewed, because nothing
/// else would ever renew it: there is no socket to refresh on.
#[tokio::test]
async fn an_offline_pairings_lapsed_grant_is_renewed() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer("desktop_offline", 1));
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    // A pairing that has been offline just as long, but whose grant has not
    // lapsed, is not this pass's business: nothing about it needs a mint.
    host.book.lock().unwrap().peers.push(lapsed_peer(
        "desktop_current",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default()
            + 600,
    ));

    wait_until(
        Duration::from_secs(10),
        "the lapsed grant was never renewed",
        || {
            host.creds_of("desktop_offline")
                .is_some_and(|creds| creds.user_jwt == "renewed-token-fixture")
        },
    )
    .await;
    assert!(
        host.refreshes.load(Ordering::SeqCst) >= 1,
        "the platform was asked for a fresh grant"
    );
    // The live host is left alone: its grant is inside its lifetime, and a mint
    // for a socket that is already serving spends a rotation for nothing.
    assert_eq!(
        host.creds_of(DESKTOP).map(|creds| creds.user_jwt),
        Some("fixture.jwt".to_string())
    );
    // And so is an offline host whose grant is still good.
    assert_eq!(
        host.creds_of("desktop_current").map(|creds| creds.user_jwt),
        Some("lapsed-token-fixture".to_string()),
        "a grant inside its lifetime is not renewed for an offline host"
    );
    client.disconnect(DESKTOP).await;
}

/// A credential store that cannot be read renews nothing.
///
/// The offline pass is built on one read: the book it iterates *is* `load`. A
/// store that answers `Err` (locked, half-written, a disk that went away) leaves
/// the pass with no record to renew, and the one thing it must not do is mint
/// from a book it never saw — the grant it wrote would be for a pairing this
/// process cannot vouch for. The same fixture renews the same lapsed grant when
/// the store answers (`an_offline_pairings_lapsed_grant_is_renewed`), so the
/// difference under test is the read and nothing else.
#[tokio::test]
async fn an_offline_renewal_pass_with_an_unreadable_store_renews_nothing() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer("desktop_unreadable", 1));
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    // Counted after the connect: a fresh pairing refreshes before it stores
    // anything, and that mint is not the pass under test.
    let mints = host.refreshes.load(Ordering::SeqCst);

    host.fail_load.store(true, Ordering::SeqCst);
    let reads = host.load_attempts.load(Ordering::SeqCst);
    wait_until(
        Duration::from_secs(10),
        "the renewal pass never went back to the store",
        || host.load_attempts.load(Ordering::SeqCst) > reads,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.refreshes.load(Ordering::SeqCst),
        mints,
        "a store the pass could not read still produced a mint"
    );
    assert_eq!(
        host.creds_of("desktop_unreadable")
            .map(|creds| creds.user_jwt),
        Some("lapsed-token-fixture".to_string()),
        "a grant was written from a book that could not be read"
    );

    host.fail_load.store(false, Ordering::SeqCst);
    client.disconnect(DESKTOP).await;
}

/// A mint that comes back already lapsed is held on the retry rung instead of
/// being asked for again on every tick.
#[tokio::test]
async fn a_renewal_that_arrives_lapsed_is_not_asked_for_again_immediately() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer("desktop_offline", 1));
    // What an expired platform token looks like: the refresh answers, and what it
    // answers with is already past.
    *host.refreshed_answer.lock().unwrap() = Some(crate::host::Refreshed {
        user_jwt: "already-lapsed".into(),
        nats_url: "nats://127.0.0.1:1".into(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: 1,
    });
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");

    wait_until(
        Duration::from_secs(10),
        "the lapsed mint was never attempted",
        || {
            host.creds_of("desktop_offline")
                .is_some_and(|creds| creds.user_jwt == "already-lapsed")
        },
    )
    .await;
    let after_first = host.refreshes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.refreshes.load(Ordering::SeqCst),
        after_first,
        "a mint that arrived lapsed must wait its backoff, not be re-asked every tick"
    );
    client.disconnect(DESKTOP).await;
}

/// A live grant inside the rotation window is replaced before the relay can
/// refuse the socket it authorises.
#[tokio::test]
async fn a_live_grant_inside_its_rotation_window_is_replaced() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    // Inside the bridge's own 240 s lead: due immediately.
    {
        let mut book = host.book.lock().unwrap();
        book.peers[0].creds.jwt_expires_at = crate::broker_fixture::now_secs() + 60;
    }
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    wait_until(
        Duration::from_secs(10),
        "the live grant was never rotated before its deadline",
        || host.updates.load(Ordering::SeqCst) >= 1,
    )
    .await;
    assert_eq!(
        host.creds_of(DESKTOP).map(|creds| creds.user_jwt),
        Some("renewed-token-fixture".to_string()),
        "the store holds the rotated grant, not only memory"
    );
    assert_eq!(
        client.live_count().await,
        1,
        "the connection is rebuilt on the new grant, not dropped"
    );
    client.disconnect(DESKTOP).await;
}

/// A grant the relay refuses on the first handshake is renewed once, for both
/// verdicts the relay uses, and the replacement connects without spending the
/// library's reconnect budget.
#[tokio::test]
async fn a_refused_initial_grant_is_renewed_for_both_relay_verdicts() {
    for (verdict, expire) in [
        ("Authorization Violation", false),
        ("User Authentication Expired", true),
    ] {
        let fixture = Fixture::start().await;
        if expire {
            fixture.broker.expire("fixture.jwt");
        } else {
            fixture.broker.revoke("fixture.jwt");
        }
        let (client, host) = fixture.client();
        let (emitter, _seen) = recorder();
        client
            .connect_with_emitter(DESKTOP, Some(emitter))
            .await
            .unwrap_or_else(|error| {
                panic!("the {verdict} refusal was not renewed into a connect: {error}")
            });
        assert_eq!(
            host.creds_of(DESKTOP).map(|creds| creds.user_jwt),
            Some("renewed-token-fixture".to_string()),
            "the {verdict} refusal renewed and persisted a fresh grant"
        );
        assert_eq!(
            client.live_count().await,
            1,
            "the {verdict} refusal left no live connection"
        );
        assert_eq!(
            fixture.broker.presented_jwts().last().map(String::as_str),
            Some("renewed-token-fixture"),
            "the live connection presents the renewed grant after {verdict}"
        );
        assert_eq!(
            fixture.broker.auth_refusals(),
            vec![("fixture.jwt".to_string(), verdict.to_string())],
            "the refused bytes are presented once, then replaced"
        );
        client.disconnect(DESKTOP).await;
    }
}

/// A live grant inside the rotation window is renewed before the relay has a
/// reason to end the socket that carries it.
///
/// The window is [`crate::runtime`]'s 240 s rotation lead, which is wider than
/// the 60 s margin a connect refreshes on. A grant 120 s from expiry is due for
/// rotation but not due for a connect-time refresh: the worker has to mint the
/// replacement itself. The relay expiring the grant that was live at connect is
/// what makes a worker that only rebuilt the socket on the same bytes visible —
/// async-nats then spends its one reconnect attempt on the expired JWT, logs
/// `User Authentication Expired` / `max reconnection attempts reached`, and only
/// afterwards does the supervisor mint and recover.
#[tokio::test]
async fn a_live_grant_in_the_rotation_window_is_renewed_before_the_relay_expires_it() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    // Inside the 240 s rotation lead, outside the 60 s connect margin.
    {
        let mut book = host.book.lock().unwrap();
        book.peers[0].creds.jwt_expires_at = crate::broker_fixture::now_secs() + 120;
    }
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    fixture
        .broker
        .wait_for_sub(&format!("p.{PAIR}.evt.>"), Duration::from_secs(5))
        .await;
    fixture
        .broker
        .wait_for_sub(&format!("p.{PAIR}.state.>"), Duration::from_secs(5))
        .await;
    let connections_ready = fixture.broker.connections();
    // Wait for the rotation to finish before expiring anything. On the fixed
    // logic that means the store holds the new grant and the rebuilt connection
    // presents it; on the old logic the rotation pass only reconnects with the
    // old grant (a second presentation of `fixture.jwt` with no store update),
    // which exposes the missing mint as soon as the relay expires it below.
    let rotate_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let renewed_store = host.updates.load(Ordering::SeqCst) >= 1;
        let current_jwts = fixture.broker.connection_jwts();
        let renewed_live = fixture
            .broker
            .presented_jwts()
            .iter()
            .any(|jwt| jwt == "renewed-token-fixture")
            && current_jwts
                .iter()
                .any(|jwt| jwt == "renewed-token-fixture")
            && !current_jwts.iter().any(|jwt| jwt == "fixture.jwt")
            && client.live_count().await == 1;
        if renewed_store && renewed_live {
            break;
        }
        let old_path_reconnected = !renewed_store
            && fixture.broker.connections() > connections_ready
            && fixture
                .broker
                .presented_jwts()
                .iter()
                .filter(|jwt| *jwt == "fixture.jwt")
                .count()
                >= 2;
        if old_path_reconnected {
            break;
        }
        assert!(
            tokio::time::Instant::now() < rotate_deadline,
            "the rotation did not finish before its deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The relay ends the grant the original socket was opened with, as it does
    // at expiry: `-ERR 'User Authentication Expired'` and close. Any CONNECT
    // presenting that grant is refused the same way from now on.
    fixture.broker.expire("fixture.jwt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if host.updates.load(Ordering::SeqCst) >= 1
            && fixture
                .broker
                .presented_jwts()
                .iter()
                .any(|jwt| jwt == "renewed-token-fixture")
            && fixture
                .broker
                .connection_jwts()
                .iter()
                .any(|jwt| jwt == "renewed-token-fixture")
            && client.live_count().await == 1
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the client did not reconnect on the renewed grant"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        host.creds_of(DESKTOP).map(|creds| creds.user_jwt),
        Some("renewed-token-fixture".to_string()),
        "the store holds the rotated grant, not only memory"
    );
    assert_eq!(
        client.live_count().await,
        1,
        "the connection is rebuilt on the new grant, not dropped"
    );
    assert!(
        fixture.broker.auth_refusals().is_empty(),
        "the relay had to refuse the old grant, so async-nats spent its reconnect budget: {:?}",
        fixture.broker.auth_refusals()
    );
    client.disconnect(DESKTOP).await;
}

/// A store that keeps reporting the old grant must not make the worker rotate
/// the same expiry twice in a row.
#[tokio::test]
async fn a_rotation_the_store_refuses_is_retried_on_its_backoff() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    // Now the grant enters the window and the store starts refusing the mint:
    // the platform answers, and what it wrote cannot be kept.
    host.refuse_updates.store(true, Ordering::SeqCst);
    {
        let mut book = host.book.lock().unwrap();
        book.peers[0].creds.jwt_expires_at = crate::broker_fixture::now_secs() + 60;
    }
    wait_until(Duration::from_secs(10), "no rotation was attempted", || {
        host.updates.load(Ordering::SeqCst) >= 1
    })
    .await;
    let attempts = host.updates.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.updates.load(Ordering::SeqCst),
        attempts,
        "a refused store write waits its retry window instead of spinning"
    );
    client.disconnect(DESKTOP).await;
}

/// "Reconnect all" brings every paired host up in parallel and reports the one
/// that cannot be reached on its own row.
#[tokio::test]
async fn connect_all_leaves_an_unreachable_host_on_its_own_row() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book.lock().unwrap().peers.push(lapsed_peer(
        "desktop_unreachable",
        crate::broker_fixture::now_secs() + 3600,
    ));
    let (emitter, _seen) = recorder();
    let listed = client
        .connect_all(Some(emitter))
        .await
        .expect("the book reads");
    assert_eq!(listed.len(), 2);
    let live = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the reachable host is in the list");
    assert!(live.connected, "the fixture host came up");
    let dead = listed
        .iter()
        .find(|peer| peer.desktop_id == "desktop_unreachable")
        .expect("the unreachable host keeps its row");
    assert!(!dead.connected);
    assert!(
        dead.error.is_some(),
        "its own row says why it is not live, rather than failing the whole call"
    );
    client.disconnect(DESKTOP).await;
}

/// A chunk written to a host is acknowledged, and a write to a host that is not
/// connected reports it instead of throwing the bytes away silently.
#[tokio::test]
async fn a_chunk_written_to_the_host_is_acknowledged() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    client
        .client
        .put_chunk(DESKTOP, "up_1", 0, b"first part")
        .await
        .expect("the host acknowledges the chunk");
    wait_until(
        Duration::from_secs(5),
        "the chunk never reached the host",
        || fixture.desktop.sent_chunk("up_1", 0).as_deref() == Some(&b"first part"[..]),
    )
    .await;

    // And the budget form: a host that is not there is a refusal, not a wait.
    let error = client
        .client
        .put_chunk_within(
            DESKTOP,
            "up_1",
            1,
            b"second part",
            Duration::from_millis(500),
        )
        .await;
    assert!(error.is_ok(), "a live host still accepts the second part");

    client.client.disconnect(DESKTOP).await;
    let error = client
        .client
        .put_chunk_within(
            DESKTOP,
            "up_1",
            2,
            b"third part",
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "peer_not_connected");
}

/// A pull the host acknowledges but never delivers bytes for is a named,
/// retryable failure rather than a wait that outlives the caller — and a pull
/// from a host this client is not connected to fails before any request.
#[tokio::test]
async fn a_chunk_that_is_never_delivered_reports_a_missing_download() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    // The fixture host answers a pull for a chunk it does not hold with an
    // acknowledgement and publishes nothing — the state the wait exists for.
    let error = client
        .client
        .pull_chunk_within(DESKTOP, "xfer_absent", 0, Duration::from_millis(150))
        .await
        .expect_err("no chunk was published for this pull");
    assert!(
        error.to_string().contains("remote_download_chunk_missing"),
        "the caller has to get a name it can retry on, got {error}"
    );

    let error = client
        .client
        .pull_chunk_within(
            "desktop_absent",
            "xfer_absent",
            0,
            Duration::from_millis(50),
        )
        .await
        .expect_err("an unknown host has no transfer lane");
    assert!(
        error.to_string().contains("peer_not_connected"),
        "a host that is not connected is named as such, got {error}"
    );
    client.client.disconnect(DESKTOP).await;
}

/// Shutdown stops admission and waits for the client's own tasks.
#[tokio::test]
async fn shutdown_retires_the_tasks_it_started() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    client
        .client
        .shutdown(Duration::from_secs(2))
        .await
        .expect("the client shuts down within its budget");
    assert!(client.client.is_stopped());
    assert_eq!(client.client.live_count().await, 0);
    // Admission is closed: a connect after shutdown is refused rather than
    // opening a socket the process is about to lose.
    let error = client.client.connect(DESKTOP).await.unwrap_err();
    assert!(
        error.to_string().contains("stopped") || error.to_string().contains("shutting"),
        "a stopped client refuses to connect, got {error}"
    );
}

/// A new device pairs through an invitation: the claim is stored, resolved with
/// one refresh (the claim carries no TCP endpoint), and the host then serves it.
#[tokio::test]
async fn a_device_paired_from_an_invitation_is_served_by_the_host() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    // A book with nothing in it: this pairing is the invitation's, not a saved
    // credential's.
    host.book.lock().unwrap().peers.clear();
    *host.claimed.lock().unwrap() = Some(crate::host::Claimed {
        pair_id: PAIR.to_string(),
        user_jwt: "fixture.jwt".into(),
        refresh_token: "fixture.refresh".into(),
        nats_url: None,
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: crate::broker_fixture::now_secs() + 3600,
    });
    *host.refreshed_answer.lock().unwrap() = Some(crate::host::Refreshed {
        user_jwt: "fixture.jwt".into(),
        nats_url: fixture.broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".into(),
        jwt_expires_at: crate::broker_fixture::now_secs() + 3600,
    });
    // The invitation names this fixture's host key and one-time secret, so the
    // handshake that follows is authenticated by the invitation itself rather
    // than by a key the phone learned on the way.
    let invitation_identity = fixture
        .pairing
        .secure
        .clone()
        .expect("the fixture pairing carries an invitation identity");
    let code = URL_SAFE_NO_PAD.encode(
        json!({
            "nonce": "inv_nonce_fixture",
            "claim_url": "http://127.0.0.1:1/client/v1/remote/pair/claim",
            "exp": crate::broker_fixture::now_secs() + 600,
        })
        .to_string(),
    );
    let invitation = format!(
        "futureos://remote/pair?v=2&code={code}&desktopId={DESKTOP}&desktopKey={}&secureKey={}&secret={}",
        invitation_identity.public_key,
        invitation_identity.public_key,
        invitation_identity.secret.clone().expect("a one-time secret"),
    );
    let (emitter, _seen) = recorder();
    let summary = client
        .pair_with_emitter(&invitation, Some(emitter))
        .await
        .expect("the claim is stored and the host serves the new device");
    assert!(summary.connected);
    assert_eq!(summary.desktop_id, DESKTOP);
    assert_eq!(
        host.creds_of(DESKTOP).map(|creds| creds.nats_url),
        Some(fixture.broker.url().to_string()),
        "the endpoint the claim could not carry came from the refresh, and is on disk"
    );
    assert_eq!(
        host.creds_of(DESKTOP)
            .and_then(|creds| creds.secure)
            .and_then(|identity| identity.secret),
        None,
        "the handshake spent the invitation, so the one-time secret is off disk"
    );
    assert!(host.clears.load(Ordering::SeqCst) >= 1);
    client.disconnect(DESKTOP).await;
}

/// An invitation that cannot be parsed is refused with the support code the
/// user's "what went wrong" answer is built from, and nothing is stored.
#[tokio::test]
async fn an_unreadable_invitation_is_refused_before_anything_is_stored() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    let error = client
        .pair_with_emitter("futureos://remote/pair?v=1", None)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("pairing_link"),
        "the refusal carries the invitation's own support code, the same one the \
         phone client shows: {error}"
    );
    assert_eq!(
        host.upserted.load(Ordering::SeqCst),
        0,
        "nothing was stored"
    );

    // The empty link someone pastes: malformed rather than a version problem.
    let error = client.pair_with_emitter("not a link", None).await;
    assert!(error.is_err());
}

/// A platform that cannot answer the mint for an offline host is deferred on the
/// retry rung, not asked again on every tick.
#[tokio::test]
async fn an_offline_renewal_the_platform_refuses_waits_its_backoff() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer("desktop_offline", 1));
    // The platform is down for this mint: the pass must record the failure and
    // wait, not spend one request per tick on it.
    *host.refresh_error.lock().unwrap() = Some("the token endpoint is unavailable".into());
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");

    wait_until(
        Duration::from_secs(10),
        "the lapsed grant was never attempted",
        || host.refreshes.load(Ordering::SeqCst) >= 1,
    )
    .await;
    let after_failure = host.refreshes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.refreshes.load(Ordering::SeqCst),
        after_failure,
        "a refused mint is retried on its backoff, not once per tick"
    );
    assert_eq!(
        host.creds_of("desktop_offline").map(|creds| creds.user_jwt),
        Some("lapsed-token-fixture".to_string()),
        "a failed renewal leaves the stored grant exactly as it was"
    );
    client.disconnect(DESKTOP).await;
}

/// A store that cannot write the renewed grant keeps the old one and defers the
/// next attempt instead of presenting a grant the store does not describe.
#[tokio::test]
async fn an_offline_renewal_the_store_cannot_write_is_deferred() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer("desktop_offline", 1));
    host.fail_updates.store(true, Ordering::SeqCst);
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");

    wait_until(
        Duration::from_secs(10),
        "the lapsed grant was never renewed",
        || host.updates.load(Ordering::SeqCst) >= 1,
    )
    .await;
    let after_failure = host.refreshes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.creds_of("desktop_offline").map(|creds| creds.user_jwt),
        Some("lapsed-token-fixture".to_string()),
        "a grant the store refused is not the grant the book reports"
    );
    assert_eq!(
        host.refreshes.load(Ordering::SeqCst),
        after_failure,
        "the retry waits its window instead of minting on every tick"
    );
    client.disconnect(DESKTOP).await;
}

/// A book with a second, lapsed record for a host that is *connected* does not
/// get that host minted behind its own generation's back.
///
/// `PeerBook::peers` is a list, and two records for one desktop is what a race
/// on the file leaves behind. The live pass asks the first record and leaves the
/// host to its generation; the offline pass iterates every record and must reach
/// the same answer for the same reason — the generation owns the decision, and a
/// second grant for a live socket is a mint nobody asked for.
#[tokio::test]
async fn a_live_hosts_lapsed_record_is_left_to_its_own_generation() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    // The duplicate arrives after the connection: lapsed, while the live record
    // it shadows is not.
    host.book
        .lock()
        .unwrap()
        .peers
        .push(lapsed_peer(DESKTOP, 1));

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        host.refreshes.load(Ordering::SeqCst),
        0,
        "a host with a live socket is not renewed by the offline pass"
    );
    assert_eq!(
        host.updates.load(Ordering::SeqCst),
        0,
        "and nothing rewrote its stored grant"
    );
    assert_eq!(
        client.live_count().await,
        1,
        "the generation it owns is still serving"
    );
    client.disconnect(DESKTOP).await;
}
