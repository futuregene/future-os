//! What the phone does when the host's socket goes away and nothing brings it
//! back: the generation ends, the runtime stops claiming to be connected, and its
//! own bounded retry takes over.
//!
//! The library's reconnect budget is one (`NATS_RECONNECT_BUDGET`), so a broker
//! that is still listening hides every one of these paths behind a transparent
//! library retry. They only run when the socket is really gone — which is what
//! `FakeBroker::shutdown` produces, and what a relay restart looks like.
use crate::broker_fixture::{recorder, Fixture, DESKTOP};
use serde_json::json;
use std::time::Duration;

const BUDGET: Duration = Duration::from_secs(20);

/// Wait until `check` holds, or fail saying what never happened.
async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + BUDGET;
    loop {
        if check() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never happened: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn settled(client: &crate::runtime::Client) {
    let deadline = std::time::Instant::now() + BUDGET;
    while client.live_count().await != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the runtime still reports a live connection to a host that is gone"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The socket dies with the relay. The runtime stops reporting a connection it no
/// longer has, records why, and installs its own retry loop instead of leaving the
/// host looking connected forever.
#[tokio::test]
async fn a_relay_that_never_comes_back_ends_the_generation_and_retries() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    assert_eq!(client.live_count().await, 1);

    // Gone, and not coming back at this address: the library's one retry fails,
    // the connection closes, and every subscription ends.
    fixture.broker.shutdown();
    settled(&client).await;
    // Dropping the dead session and installing its retry loop are one step: a
    // reader that sees the host disconnected must not find the retry slot empty
    // while the old socket is being closed.
    assert!(
        client.supervisor_count().await >= 1,
        "the retry loop is installed together with the drop, not after closing the socket"
    );

    // The generation is recorded as over, not silently forgotten: the host is
    // listed as not connected and carries the transport's own reason, which is
    // what the Remote page shows a user who asks why their computer went away.
    let listed = client.list().await.expect("the book reads");
    let host = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the paired host is listed whether or not it is connected");
    let reason = host
        .error
        .as_deref()
        .expect("a host that lost its socket says why");
    assert!(
        reason.contains("NATS") || reason.contains("nats"),
        "the recorded reason is the transport's, not a generic one: {reason}"
    );
    assert!(!host.connected, "{host:?}");

    // A retry loop owns the host now, and it is spending attempts — one owner,
    // not one loop per failure.
    wait_until("a retry is dispatched after the generation ended", || {
        futures::executor::block_on(client.retry_attempts(DESKTOP)) > 0
    })
    .await;
    assert!(
        client.supervisor_count().await >= 1,
        "the loop that is retrying is installed, not merely started"
    );
    assert_eq!(
        client.live_count().await,
        0,
        "a host with no socket is not live, whatever the retry loop is doing"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// The relay comes back at the address the credential names. The retry loop that
/// was already spending attempts reconnects on its own — no user action, no second
/// pairing.
#[tokio::test]
async fn a_relay_that_returns_is_picked_up_by_the_retry_the_runtime_already_ran() {
    let fixture = Fixture::start().await;
    let url = fixture.broker.url().to_string();
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");

    fixture.broker.shutdown();
    settled(&client).await;

    // The relay is back on the same address — the credential names one address,
    // so a recovered broker has to answer there or this is describing a re-pairing.
    let broker = future_remote_server::fake_broker::FakeBroker::restart_at(&url).await;
    let deadline = std::time::Instant::now() + BUDGET;
    while client.live_count().await == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the retry loop never reconnected to a relay that came back"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        client.retry_attempts(DESKTOP).await >= 1,
        "the recovery was the retry loop's, not a fresh connect"
    );
    let listed = client.list().await.expect("the book reads");
    let host = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the paired host is listed");
    assert!(host.connected, "{host:?}");
    assert_eq!(
        host.error, None,
        "a recovered host is not still carrying the failure that ended the last one"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    broker.shutdown();
}

/// A command to a departed host fails as "not connected" instead of waiting out
/// a request deadline on a socket that is already closed — the same answer a
/// phone that never connected gets.
#[tokio::test]
async fn a_command_to_a_departed_host_fails_at_once() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    fixture.broker.shutdown();
    settled(&client).await;

    let started = std::time::Instant::now();
    let refused = client
        .request(DESKTOP, json!({ "cmdType": "list_sessions" }), "session")
        .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("NATS")),
        "a command to a departed host names the transport, not a timeout: {refused:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a departed host answers immediately rather than after a request deadline"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A request that times out over a *live* socket is the command's own failure,
/// not evidence that the connection died.
///
/// The two are indistinguishable from the caller's seat — a slow host and a dead
/// one both return nothing — which is why the decision is made on the NATS
/// client's own state. Here the socket is up and the host takes the command and
/// never answers it: the connection and its supervisor must be left exactly as
/// they were, or one busy host would be reported as disconnected.
#[tokio::test]
async fn a_request_timeout_over_a_live_socket_keeps_the_connection() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    assert_eq!(client.live_count().await, 1);

    // The host receives this one and stays silent: a served command whose answer
    // is slow, which is not a socket that went away.
    fixture
        .desktop
        .silent
        .lock()
        .unwrap()
        .push("a_busy_command".to_string());
    let timed_out = client
        .request_at(
            DESKTOP,
            json!({ "type": "a_busy_command" }),
            "p.pair_1.cmd.busy",
            Duration::from_millis(250),
        )
        .await;
    assert!(
        timed_out
            .as_ref()
            .is_err_and(|error| error.to_string().contains("timed out")),
        "the request's own deadline is what failed: {timed_out:?}"
    );
    assert_eq!(
        client.live_count().await,
        1,
        "a slow answer must not be read as a dead socket"
    );
    assert_eq!(
        client.supervisor_count().await,
        0,
        "no retry loop may be installed for a host that is still connected"
    );
    let listed = client.list().await.expect("the book reads");
    let host = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the paired host is listed");
    assert!(host.connected, "{host:?}");
    assert_eq!(
        host.error, None,
        "a request timeout is not recorded against the host's connection"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// The NATS default timeout must not preempt a provider's longer budget.
#[tokio::test]
async fn a_provider_command_can_outwait_the_default_request_timeout() {
    let fixture = Fixture::start().await;
    let client = crate::broker_fixture::connected(&fixture).await.client;
    fixture
        .desktop
        .silent
        .lock()
        .unwrap()
        .push("codex_adapter".into());

    // Only the deadline needs a virtual clock; connect over the real broker first.
    tokio::time::pause();
    let budget = crate::session::COMMAND_TIMEOUT + Duration::from_secs(5);
    let started = tokio::time::Instant::now();
    let error = client
        .request_within(
            DESKTOP,
            json!({ "type": "codex_adapter", "action": "recheck" }),
            "list",
            budget,
        )
        .await
        .expect_err("the host deliberately never answers");
    let elapsed = started.elapsed();
    tokio::time::resume();
    assert!(crate::runtime::is_request_timeout(&error), "{error}");
    assert!(
        elapsed >= budget,
        "the request stopped early at {elapsed:?}"
    );
    assert_eq!(client.live_count().await, 1);
    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A fault the transport reports that is not the command's own deadline is
/// evidence about the socket, so the runtime acts on it at once: the session is
/// dropped and the retry loop installed, instead of the caller learning now and
/// the event stream learning a reconnect later.
///
/// The fault here is the relay's payload limit: the command is refused *before*
/// it is written, on a socket that is otherwise healthy. That makes the arm's
/// decision observable without racing a dying socket — the same arm, reached by
/// the other of the two ways an `Err(RemoteTransport)` can arrive.
#[tokio::test]
async fn a_transport_fault_that_is_not_a_deadline_drops_the_session_at_once() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    assert_eq!(client.live_count().await, 1);

    // An address the transport refuses to put on the wire: the publish fails
    // before a byte is written, on a socket that is healthy — the other way a
    // transport fault reaches this arm, and the one that needs no dying socket.
    let failed = client
        .request_at(
            DESKTOP,
            json!({ "type": "list_sessions" }),
            "p.pair_1.cmd.bad subject",
            Duration::from_secs(5),
        )
        .await;
    let error = failed.expect_err("a command the transport refuses fails");
    assert!(
        !crate::runtime::is_request_timeout(&error),
        "the deadline is not what failed: {error}"
    );

    assert_eq!(
        client.live_count().await,
        0,
        "the session the failure condemned is dropped"
    );
    assert_eq!(
        client.supervisor_count().await,
        1,
        "and the one thing that can repair it is installed"
    );
    let listed = client.list().await.expect("the book reads");
    let host = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the paired host is listed");
    assert_eq!(
        host.error.as_deref(),
        Some(error.to_string().as_str()),
        "the host carries the failure's own reason"
    );
    assert!(!host.connected, "{host:?}");

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A chunk a relay injects without the pairing's key is dropped before it can be
/// stored, and the lane keeps serving the sealed ones.
///
/// Any relay can publish on the transfer prefix, so the only thing separating a
/// chunk from a forgery is that it opens. A malformed subject is rejected before
/// even that; a well-formed one with bytes nobody can open must cost nothing and
/// must not end the stream.
#[tokio::test]
async fn a_forged_transfer_chunk_is_dropped_and_the_lane_keeps_serving() {
    let fixture = Fixture::start().await;
    let client = crate::broker_fixture::connected(&fixture).await;

    // Plaintext on the transfer lane: a relay can do this, and it is not sealed
    // with the pairing's key.
    fixture
        .desktop
        .nats
        .publish(
            "p.pair_1.xfer.down.transfer_forged.chunk.0".to_string(),
            b"not a sealed chunk".to_vec().into(),
        )
        .await
        .expect("the relay accepts a forged payload");

    // The lane survives: a sealed push after the forgery still reaches the UI.
    fixture
        .desktop
        .push(
            "p.pair_1.evt.sess_1",
            &json!({ "type": "text", "text": "after the forgery" }),
        )
        .await;
    let event = crate::broker_fixture::wait_for(
        &client.seen,
        |event| event.payload["text"] == json!("after the forgery"),
        BUDGET,
    )
    .await;
    assert_eq!(event.payload["sessionId"], json!("sess_1"));
    assert_eq!(
        client.client.live_count().await,
        1,
        "a forgery is not the connection's fault"
    );

    client.client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A chunk that never reaches the wire condemns the session it was sent on, and
/// the socket that session was using is closed with it.
///
/// An upload is a write with no reply lane of its own: if the transport refuses
/// the subject, the caller learns it from the error and the connection is the
/// thing that failed. Dropping the session is what makes the next call report
/// `peer_not_connected` instead of retrying into a socket nobody will read, and
/// closing the socket is what keeps a host from seeing this phone as present on
/// a connection that has no reader left.
#[tokio::test]
async fn an_upload_chunk_the_transport_refuses_drops_the_session() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    assert_eq!(client.live_count().await, 1);

    // A transfer id the transport will not put on the wire: the publish fails
    // before a byte is written, on a socket that is otherwise healthy.
    let error = client
        .put_chunk_within(DESKTOP, "bad subject", 0, b"chunk", Duration::from_secs(5))
        .await
        .expect_err("a chunk the transport refuses fails");
    assert!(
        !crate::runtime::is_request_timeout(&error),
        "the deadline is not what failed: {error}"
    );
    assert_eq!(
        client.live_count().await,
        0,
        "the session the failed upload condemned is dropped"
    );
    assert_eq!(
        client.supervisor_count().await,
        1,
        "and the one thing that can repair it is installed"
    );

    // The socket the failure condemned is closed by its own task, not left for
    // the reader to notice: give that task its turn, then read the state it
    // leaves. A refused subject carries no bytes, so the host has nothing —
    // which is also what tells this apart from a chunk that was sent and then
    // failed to be acknowledged.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        fixture.desktop.uploaded.lock().unwrap().is_empty(),
        "a chunk the transport refused reached the host anyway"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A command the transport refuses *before* it is written condemns the session it
/// was built for — through the ordinary request lane, not the transfer one.
///
/// `request_at` has its own copy of the decision because it takes the subject
/// from the caller; this is the same arm on the lane whose subject the session
/// builds (a conversation id). The refusal is the relay's: a subject it will not
/// put on the wire, on a socket that is otherwise healthy, so nothing here races
/// a dying connection.
#[tokio::test]
async fn a_request_whose_subject_the_transport_refuses_drops_the_session() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let (emitter, _seen) = recorder();
    client
        .connect_with_emitter(DESKTOP, Some(emitter))
        .await
        .expect("the fixture host serves the phone");
    assert_eq!(client.live_count().await, 1);

    let failed = client
        .request(DESKTOP, json!({ "type": "list_sessions" }), "bad subject")
        .await;
    let error = failed.expect_err("a command the transport refuses fails");
    assert!(
        !crate::runtime::is_request_timeout(&error),
        "the deadline is not what failed: {error}"
    );
    assert_eq!(
        client.live_count().await,
        0,
        "the session the refused write condemned is dropped"
    );
    assert_eq!(
        client.supervisor_count().await,
        1,
        "and the one thing that can repair it is installed"
    );
    let listed = client.list().await.expect("the book reads");
    let host = listed
        .iter()
        .find(|peer| peer.desktop_id == DESKTOP)
        .expect("the paired host is listed");
    assert_eq!(
        host.error.as_deref(),
        Some(error.to_string().as_str()),
        "the host carries the failure's own reason"
    );
    assert!(!host.connected, "{host:?}");

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}
