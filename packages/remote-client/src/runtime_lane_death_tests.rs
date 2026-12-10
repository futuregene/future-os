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

/// A command sent while the host is gone fails as "not connected" instead of
/// waiting out a request deadline on a socket that is already closed — the same
/// answer a phone that never connected gets.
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
