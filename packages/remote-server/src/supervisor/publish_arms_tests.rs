//! `publish_event`'s per-connection arms, on a live sealed lane.
//!
//! The function decides three things before anything is sent: whether this
//! device may see the body at all, whether it declared the lean feed, and
//! whether the controlling connection is up. None of that is observable from the
//! control plane — the packet only exists on `p.<pair>.evt.>` — so these drive a
//! paired phone and read what it would read.
use super::pairing_fixture::Phone;
use super::test_support::{BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use futures::StreamExt as _;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn saved_pairing(broker: &FakeBroker, pair_id: &str) -> (PairingCreds, PairingIdentity) {
    let identity = PairingIdentity::new(now_secs() + 600).expect("a pairing identity");
    let creds = PairingCreds {
        handshake_version: 2,
        secure: Some(identity.clone()),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{pair_id}"),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

/// Start a bridge whose only device is `pair_id`, and a phone watching its lane.
async fn live_pair(pair_id: &'static str) -> (FakeBroker, Arc<Supervisor>, Phone, PairingIdentity) {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, pair_id);
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let phone = Phone::paired(&broker, pair_id, &creds.desktop_id, &identity).await;
    (broker, server, phone, identity)
}

/// One packet on the device's event lane, or `None` if nothing arrives in `wait`.
async fn next_event(
    phone: &mut Phone,
    subscription: &mut async_nats::Subscriber,
    wait: Duration,
) -> Option<(String, serde_json::Value)> {
    let message = tokio::time::timeout(wait, subscription.next())
        .await
        .ok()??;
    let subject = message.subject.to_string();
    let body = phone.open_published(&subject, &message.payload);
    Some((subject, body))
}

/// A peer that never declared segmented content cannot be sent a canonical body:
/// it gets one explicit upgrade outcome for the run, and the frames after it are
/// suppressed rather than each carrying the same refusal.
#[tokio::test]
async fn a_legacy_peer_is_told_to_upgrade_instead_of_sent_a_canonical_body() {
    let (broker, server, mut phone, _identity) = live_pair("pair_legacy").await;
    let mut events = phone
        .client
        .subscribe("p.pair_legacy.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();

    let canonical = json!({ "content_format": 2, "text": "segmented" }).to_string();
    server.publish_event(
        "sess_1",
        "agent_message",
        &canonical,
        "run_1",
        1,
        0,
        "evt_1",
        "t1",
        0,
        0,
    );

    let (subject, body) = next_event(&mut phone, &mut events, Duration::from_secs(5))
        .await
        .expect("the refusal reaches the device");
    assert_eq!(subject, "p.pair_legacy.evt.sess_1");
    assert_eq!(body["type"], json!("agent_end"), "{body}");
    let reported = body["data"].to_string();
    assert!(
        reported.contains("client_upgrade_required"),
        "the refusal names the upgrade: {body}"
    );

    // The same run sends nothing more: the refusal is the whole message, and a
    // second copy would be the phone showing the same error twice.
    server.publish_event(
        "sess_1",
        "agent_message",
        &canonical,
        "run_1",
        2,
        0,
        "evt_2",
        "t2",
        0,
        0,
    );
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "a second canonical frame for the run was published after the refusal"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// An event published while nothing is in control reaches no wire at all.
///
/// A machine can have a paired device and no controller — the app publishes an
/// event for a phone that is not there. There is no lane to put it on and no
/// slot to queue it in, so the call has to be a no-op; a packet would either be
/// sealed for nobody or held for a device that never asked.
#[tokio::test]
async fn an_event_with_nothing_in_control_is_not_published() {
    let broker = FakeBroker::start().await;
    let (creds, _identity) = saved_pairing(&broker, "pair_unwatched");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds);
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    // No phone connects: the pairing exists, the device is not watching.
    server.publish_event(
        "sess_1",
        "agent_message",
        "{\"text\":\"hi\"}",
        "run_1",
        1,
        0,
        "evt_1",
        "t1",
        0,
        0,
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        broker
            .published_on("p.pair_unwatched.evt.sess_1")
            .is_empty(),
        "an event for a device that is not in control was published"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A machine that has stopped serving every device has nobody to publish an
/// event to, and the reason is the slot rather than the socket.
///
/// A machine-wide stop takes the installed generations away and drops the
/// controller with them (`reset_devices`), so the lookup that picks the
/// connection finds nothing and the event is dropped before any question about
/// connectivity is asked. Publishing into a slot that was just stopped is how a
/// stopped bridge would keep answering a device it no longer serves.
#[tokio::test]
async fn an_event_with_no_installed_device_is_not_published() {
    let (broker, server, mut phone, _identity) = live_pair("pair_removed").await;
    let mut events = phone
        .client
        .subscribe("p.pair_removed.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();
    // Everything this machine was serving is taken away with the controller.
    server.state.lock().unwrap().take();
    server.reset_devices();
    assert_eq!(
        server.controlling_pair(),
        None,
        "a machine with no installed device has no pair to publish to"
    );

    server.publish_event(
        "sess_1",
        "agent_message",
        "{\"text\":\"hi\"}",
        "run_1",
        1,
        0,
        "evt_1",
        "t1",
        0,
        0,
    );
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "an event for a device this machine no longer serves was published"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// The refusal ledger is bounded, and past its bound the oldest run is the one
/// that is forgotten.
///
/// The cache exists so a legacy peer is told to upgrade once per run rather than
/// on every frame. A bound that never evicts would grow for the process's
/// lifetime; one that evicts the newest would repeat the refusal that was just
/// sent. So the 65th refused run pushes out the first, and a frame for that run
/// is told again — the whole point of a run key is that it describes one run.
#[tokio::test]
async fn the_refusal_ledger_forgets_the_oldest_run_past_its_bound() {
    let (broker, server, mut phone, _identity) = live_pair("pair_ledger").await;
    let mut events = phone
        .client
        .subscribe("p.pair_ledger.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();
    let canonical = json!({ "content_format": 2, "text": "segmented" }).to_string();
    let publish = |run: &str, idx: i64, event: &str| {
        server.publish_event(
            "sess_ledger",
            "agent_message",
            &canonical,
            run,
            idx,
            0,
            event,
            "t1",
            0,
            0,
        );
    };
    // One more run than the ledger holds.
    for run in 0..65 {
        publish(&format!("run_{run}"), i64::from(run), &format!("evt_{run}"));
    }
    // Drain the lane first, so the two checks below read an empty one.
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(400), events.next()).await {}

    // The newest run is still held: another frame for it is suppressed.
    publish("run_64", 2, "evt_repeat");
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "a run the ledger still holds was refused twice"
    );
    // The first one was evicted with the 65th push, so it is told again.
    publish("run_0", 2, "evt_again");
    let (subject, body) = next_event(&mut phone, &mut events, Duration::from_secs(5))
        .await
        .expect("the evicted run is refused again rather than suppressed");
    assert_eq!(subject, "p.pair_ledger.evt.sess_ledger");
    assert_eq!(body["type"], json!("agent_end"), "{body}");
    assert!(
        body["data"].to_string().contains("client_upgrade_required"),
        "the repeated refusal names the upgrade: {body}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A cadence of zero is refused where it enters.
///
/// The publisher schedules both lanes with `tokio::time::interval`, which panics
/// on a zero period — a panic inside a spawned worker, not a diagnosis. The
/// constructor is the boundary that answers with an error instead.
#[test]
fn a_publishing_interval_of_zero_is_refused() {
    let Err(error) = PublisherTiming::new(Duration::ZERO, Duration::from_secs(1)) else {
        panic!("an empty presence cadence was accepted");
    };
    assert_eq!(error.to_string(), "remote_publisher_interval_zero");
    let Err(error) = PublisherTiming::new(Duration::from_secs(1), Duration::ZERO) else {
        panic!("an empty catalogue cadence was accepted");
    };
    assert_eq!(error.to_string(), "remote_publisher_interval_zero");
    let Ok(timing) = PublisherTiming::new(Duration::from_secs(2), Duration::from_secs(3)) else {
        panic!("a non-zero cadence was refused");
    };
    assert_eq!(timing.presence, Duration::from_secs(2));
    assert_eq!(timing.catalog, Duration::from_secs(3));
}

/// A lean peer loses the reasoning stream entirely and the envelope fields no
/// subscriber reads — but keeps the ones it renders, which is the whole risk of
/// trimming: a body that arrives missing its `sessionId` opens the wrong
/// conversation.
#[tokio::test]
async fn a_lean_peer_gets_a_trimmed_body_and_no_reasoning() {
    let (broker, server, mut phone, _identity) = live_pair("pair_lean").await;
    let mut events = phone
        .client
        .subscribe("p.pair_lean.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");
    phone.client.flush().await.unwrap();
    server
        .lean_events("pair_lean")
        .store(true, Ordering::Release);

    // Streamed reasoning is dropped before it reaches the queue at all.
    server.publish_event(
        "sess_1",
        "thinking_delta",
        r#"{"text":"a thought"}"#,
        "run_1",
        1,
        0,
        "evt_a",
        "t1",
        0,
        0,
    );
    assert!(
        next_event(&mut phone, &mut events, Duration::from_millis(400))
            .await
            .is_none(),
        "a lean peer was sent streamed reasoning"
    );

    // Everything else is delivered, minus the fields only the desktop reads.
    server.publish_event(
        "sess_1",
        "agent_message",
        r#"{"text":"hello"}"#,
        "run_1",
        2,
        0,
        "evt_b",
        "t2",
        0,
        0,
    );
    let (_, body) = next_event(&mut phone, &mut events, Duration::from_secs(5))
        .await
        .expect("the message reaches the device");
    assert_eq!(body["sessionId"], json!("sess_1"), "{body}");
    assert_eq!(body["type"], json!("agent_message"), "{body}");
    assert_eq!(body["runId"], json!("run_1"), "{body}");
    assert_eq!(body["idx"], json!(2), "{body}");
    assert!(
        body.get("epoch").is_none() && body.get("timestamp").is_none(),
        "a lean body still carries the full envelope: {body}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A full event queue refuses the event instead of waiting for room: the device
/// gets a gap it heals by backfill, not a desktop frozen behind one slow phone.
///
/// The queue holds 4096. A synchronous burst cannot be preempted on this
/// runtime, so the drain sees the queue exactly as the publisher left it and the
/// 4097th event is the one that finds it full.
#[tokio::test(flavor = "current_thread")]
async fn a_full_event_queue_drops_the_event_and_the_next_one_recovers() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_full");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let _phone = Phone::paired(&broker, "pair_full", &creds.desktop_id, &identity).await;

    const QUEUE: i64 = 4096;
    for idx in 1..=QUEUE {
        server.publish_event(
            "sess_full",
            "agent_message",
            r#"{"text":"x"}"#,
            "run_1",
            idx,
            0,
            "evt_full",
            "t",
            0,
            0,
        );
    }
    // Nothing has run in between, so this is the event that has no room.
    server.publish_event(
        "sess_dropped",
        "agent_message",
        r#"{"text":"dropped"}"#,
        "run_1",
        1,
        0,
        "evt_dropped",
        "t",
        0,
        0,
    );

    // The drain starts on the backlog, which is what frees the slot the event
    // below needs.
    broker
        .await_publish(
            "p.pair_full.evt.sess_full",
            |_| true,
            Duration::from_secs(30),
        )
        .await;

    // The next event enqueues normally — the drop episode is over, not a lane
    // that stays broken until the process restarts. It was published *after* the
    // refused event, so its arrival also proves the refused one never will.
    server.publish_event(
        "sess_after",
        "agent_message",
        r#"{"text":"after"}"#,
        "run_1",
        1,
        0,
        "evt_after",
        "t",
        0,
        0,
    );
    broker
        .await_publish(
            "p.pair_full.evt.sess_after",
            |_| true,
            Duration::from_secs(30),
        )
        .await;
    assert!(
        broker
            .published_on("p.pair_full.evt.sess_dropped")
            .is_empty(),
        "an event the full queue refused was published anyway"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// While the socket is down the event is dropped at the door, and that is
/// observable: `async-nats` buffers what it is handed on a disconnected client
/// and sends it after the reconnect, so an event that reached the drain during
/// the outage would appear *after* the relay came back. The one published during
/// the outage never appears at all — the client heals the gap from its cursor.
#[tokio::test]
async fn an_event_published_while_the_relay_is_down_is_dropped_not_queued() {
    let broker = FakeBroker::start().await;
    let url = broker.url().to_string();
    let (creds, identity) = saved_pairing(&broker, "pair_outage");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired(&broker, "pair_outage", &creds.desktop_id, &identity).await;
    let mut events = phone
        .client
        .subscribe("p.pair_outage.evt.>".to_string())
        .await
        .expect("subscribe to the event lane");

    broker.shutdown();
    // Wait for the bridge's own client to notice, rather than assuming it: the
    // guard under test reads that state.
    for _ in 0..200 {
        if server
            .state
            .lock()
            .unwrap()
            .get("pair_outage")
            .is_some_and(|state| {
                state.client.connection_state() != async_nats::connection::State::Connected
            })
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    server.publish_event(
        "sess_dark",
        "agent_message",
        r#"{"text":"during the outage"}"#,
        "run_1",
        1,
        0,
        "evt_dark",
        "t",
        0,
        0,
    );

    let broker = FakeBroker::restart_at(&url).await;
    // The bridge's client reconnects inside its budget — both halves have to be
    // back for the lane to be back: the phone's subscription, and the bridge's
    // own socket (a publish on a disconnected client is the arm above again).
    for _ in 0..500 {
        let connected = server
            .state
            .lock()
            .unwrap()
            .get("pair_outage")
            .is_some_and(|state| {
                state.client.connection_state() == async_nats::connection::State::Connected
            });
        if connected && broker.subscriptions("p.pair_outage.evt.>") > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        broker.subscriptions("p.pair_outage.evt.>") > 0,
        "the event lane never re-subscribed after the relay returned"
    );

    // The same call now enqueues, and that packet is the one the device reads.
    server.publish_event(
        "sess_live",
        "agent_message",
        r#"{"text":"after the outage"}"#,
        "run_1",
        2,
        0,
        "evt_live",
        "t",
        0,
        0,
    );
    let (_, body) = next_event(&mut phone, &mut events, Duration::from_secs(10))
        .await
        .expect("the event lane carries what was published after the relay returned");
    assert_eq!(body["sessionId"], json!("sess_live"), "{body}");
    assert!(
        broker
            .published_on("p.pair_outage.evt.sess_dark")
            .is_empty(),
        "an event published during the outage was buffered and published after it"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
