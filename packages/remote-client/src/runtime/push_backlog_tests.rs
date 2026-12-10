//! What the push loop does with more work than its backlog can hold, and what a
//! command does when the session under it has gone.
//!
//! Both are properties of the shipping loop, not of a fixture: the ceiling is a
//! parameter so a burst of a handful of pushes can cross it instead of 4096, and
//! the connection-loss hook is one-shot so it can name the exact command whose
//! session vanished.
use super::*;
use crate::broker_fixture::{connected, wait_for, Fixture, DESKTOP, PAIR};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn recorder() -> (Emitter, Arc<Mutex<Vec<PeerEvent>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let emitter: Emitter = Arc::new(move |event: PeerEvent| {
        sink.lock().unwrap().push(event);
    });
    (emitter, seen)
}

/// A burst the backlog cannot hold is not silently truncated: the loop emits one
/// `resumed` so the UI re-reads what it missed.
///
/// The capacity is the loop's only knob here; everything below it — the drain,
/// the per-push hand-over and the drop accounting — is the shipping loop.
#[tokio::test]
async fn a_push_burst_the_backlog_cannot_hold_asks_the_ui_to_resync() {
    let fixture = Fixture::start().await;
    let connect = connected(&fixture).await;
    let client = connect.client.clone();
    let session = client
        .session_handle(DESKTOP)
        .await
        .expect("the runtime holds the session it just connected");
    let subscriptions = session
        .subscribe(None)
        .await
        .expect("the fixture host answers the SUB");
    let (emitter, seen) = recorder();
    let (_task, _visible) = client
        .spawn_fixture_stream(session, subscriptions, DESKTOP, emitter, 1)
        .await;
    fixture
        .broker
        .wait_for_sub(&format!("p.{PAIR}.evt.>"), Duration::from_secs(5))
        .await;

    // One push fits the ceiling; everything already buffered behind it does not,
    // and no later push can repair what was dropped.
    for index in 0..8 {
        fixture
            .desktop
            .push(
                &format!("p.{PAIR}.evt.sess_{index}"),
                &json!({ "type": "text", "text": index.to_string() }),
            )
            .await;
    }
    let resumed = wait_for(
        &seen,
        |event| event.kind == "resumed",
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(resumed.desktop_id, DESKTOP);
    assert_eq!(
        resumed.payload,
        json!({}),
        "a resync carries no payload: the reader's answer is to re-read, not to patch"
    );

    client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// A session that vanished between the check and the send answers
/// `peer_not_connected` at once, not a request deadline later.
///
/// This is the race a phone loses when the host drops the socket as it is being
/// asked something: the runtime map still says connected, and only the handle
/// taken for this command knows better.
#[tokio::test]
async fn a_session_that_vanishes_under_a_command_is_reported_not_connected() {
    let fixture = Fixture::start().await;
    let connect = connected(&fixture).await;
    connect.client.inject_connection_loss_for_test();

    let started = std::time::Instant::now();
    let refused = connect
        .client
        .request(DESKTOP, json!({ "cmdType": "list_sessions" }), "session")
        .await;
    let error = refused.expect_err("a command needs a session");
    assert_eq!(error.to_string(), "peer_not_connected");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the answer is local, not a deadline on a dead socket"
    );

    connect.client.shutdown(Duration::from_secs(2)).await.ok();
    fixture.broker.shutdown();
}

/// The drain asks every lane, not only the conversation one.
///
/// A presence beat and a control transition share the loop with `evt.` events;
/// if the drain only polled the event lane, a host whose transcript was quiet
/// would never deliver either. Two packets per lane make the drain's
/// non-blocking poll take the presence branch and then the state branch, in the
/// order the loop is written, instead of whichever lane won a network race.
#[tokio::test]
async fn the_drain_reads_presence_and_control_channels_too() {
    let broker = future_remote_server::fake_broker::FakeBroker::start().await;
    let nats = async_nats::connect(broker.url())
        .await
        .expect("connect to the fixture broker");
    let mut events = nats
        .subscribe("p.pair_drain.evt.>".to_string())
        .await
        .expect("event lane");
    let mut presence = nats
        .subscribe("p.pair_drain.presence".to_string())
        .await
        .expect("presence lane");
    let mut state = nats
        .subscribe("p.pair_drain.state.>".to_string())
        .await
        .expect("state lane");
    let mut transfers = nats
        .subscribe("p.pair_drain.xfer.down.*.chunk.*".to_string())
        .await
        .expect("transfer lane");
    for pattern in [
        "p.pair_drain.evt.>",
        "p.pair_drain.presence",
        "p.pair_drain.state.>",
        "p.pair_drain.xfer.down.*.chunk.*",
    ] {
        broker.wait_for_sub(pattern, Duration::from_secs(5)).await;
    }

    // Two per lane: one for the parked read's counterpart and one that is still
    // buffered when the drain polls. The payload is never opened here — this is
    // the drain's lane choice, not the decryption path.
    for _ in 0..2 {
        nats.publish("p.pair_drain.presence".to_string(), b"{}".to_vec().into())
            .await
            .expect("publish a presence beat");
        nats.publish(
            "p.pair_drain.state.control".to_string(),
            b"{}".to_vec().into(),
        )
        .await
        .expect("publish a control transition");
    }

    let mut kinds = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while kinds.len() < 4 && std::time::Instant::now() < deadline {
        match super::ready_push(&mut events, &mut presence, &mut state, &mut transfers).await {
            Some(push) => kinds.push(push.kind),
            None => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    assert!(
        kinds.iter().any(|kind| *kind == super::PRESENCE_LANE),
        "the drain never took the presence lane: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| *kind == super::STATE_LANE),
        "the drain never took the state lane: {kinds:?}"
    );
    broker.shutdown();
}
