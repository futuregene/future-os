//! What a push turns into, per lane.
//!
//! `handle_push` is where every lane the host publishes on is decoded and routed:
//! a conversation's `evt.` subject, the presence tick, the host-wide `state.>`
//! mirror and snapshots, and the transfer chunks. None of it runs without a
//! connection carrying sealed frames, so these drive the real subscription
//! (`PeerSession::subscribe`) against the fixture desktop and publish what the
//! host publishes — sealed by the same transport the bridge seals with.
use crate::broker_fixture::{connected, wait_for, Fixture, DESKTOP, PAIR};
use serde_json::json;
use std::time::Duration;

const EVENT_BUDGET: Duration = Duration::from_secs(5);

fn evt(subject: &str) -> String {
    format!("p.{PAIR}.evt.{subject}")
}

fn state(lane: &str) -> String {
    format!("p.{PAIR}.state.{lane}")
}

/// A conversation's event names its session even when a lean host trims the
/// field out of the envelope.
#[tokio::test]
async fn an_event_on_a_conversations_lane_recovers_its_session() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    fixture
        .desktop
        .push(&evt("sess_3"), &json!({ "type": "text", "text": "hello" }))
        .await;
    let event = wait_for(
        &client.seen,
        |event| event.kind == "event" && event.payload["text"] == json!("hello"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(event.desktop_id, DESKTOP);
    assert_eq!(
        event.payload["sessionId"],
        json!("sess_3"),
        "the subject is the only place this event names its conversation"
    );

    // A payload that already names one is left exactly as it came: a client that
    // declared nothing sees the envelope it always saw.
    fixture
        .desktop
        .push(
            &evt("sess_3"),
            &json!({ "type": "text", "text": "again", "sessionId": "sess_from_payload" }),
        )
        .await;
    let event = wait_for(
        &client.seen,
        |event| event.payload["text"] == json!("again"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(event.payload["sessionId"], json!("sess_from_payload"));
    client.client.disconnect(DESKTOP).await;
}

/// A presence tick is applied to the connection's control state, and an agent
/// that comes back asks the UI to resync rather than replaying.
#[tokio::test]
async fn a_presence_tick_updates_control_and_a_recovered_agent_resumes() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    fixture
        .desktop
        .push(
            &format!("p.{PAIR}.presence"),
            &json!({
                "pairId": PAIR,
                "bridgeInstanceId": "bridge_fixture",
                "online": true,
                "control": "standby",
                "agentAvailable": false,
                "holder": { "pairId": "pair_other", "name": "Phone B", "kind": "phone" },
            }),
        )
        .await;
    let tick = wait_for(&client.seen, |event| event.kind == "presence", EVENT_BUDGET).await;
    assert_eq!(tick.payload["agentAvailable"], json!(false));

    // The connection now says what the tick said: standby, held by the other
    // device, with no usable agent.
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(
        listed[0].control,
        Some(crate::session::ControlState::Standby),
        "a tick is applied to the live session, not only forwarded"
    );
    assert_eq!(
        listed[0]
            .holder
            .as_ref()
            .and_then(|holder| holder.name.as_deref()),
        Some("Phone B")
    );
    assert!(
        !listed[0].agent_available,
        "an unavailable agent is part of the summary"
    );

    // The agent comes back: the tick is delivered *and* a resync is asked for,
    // because the bridge stayed authenticated while its agent restarted and
    // whatever ran in between is missing.
    fixture
        .desktop
        .push(
            &format!("p.{PAIR}.presence"),
            &json!({
                "pairId": PAIR,
                "bridgeInstanceId": "bridge_fixture",
                "online": true,
                "control": "active",
                "agentAvailable": true,
            }),
        )
        .await;
    let resumed = wait_for(&client.seen, |event| event.kind == "resumed", EVENT_BUDGET).await;
    assert_eq!(resumed.desktop_id, DESKTOP);
    assert_eq!(resumed.payload, json!({}), "a resync carries no payload");
    client.client.disconnect(DESKTOP).await;
}

/// A control packet moves the connection to standby without naming a holder.
#[tokio::test]
async fn a_control_packet_is_announced_and_applied() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    fixture
        .desktop
        .push(&state("control"), &json!({ "control": "standby" }))
        .await;
    let packet = wait_for(&client.seen, |event| event.kind == "control", EVENT_BUDGET).await;
    assert_eq!(packet.payload["control"], json!("standby"));
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(
        listed[0].control,
        Some(crate::session::ControlState::Standby)
    );
    assert!(
        listed[0].holder.is_none(),
        "a control packet names the state and not the holder"
    );

    // An unknown word is not a state: the machine stays as it was.
    fixture
        .desktop
        .push(
            &state("control"),
            &json!({ "control": "unknown-future-state" }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(
        listed[0].control,
        Some(crate::session::ControlState::Standby),
        "an unparsable state must not clear the one in force"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A takeover's own answer moves control, without waiting for a presence tick.
///
/// The answer is the host's word that the machine is this device's now. Waiting
/// for the next tick instead left a machine held for the rest of the session
/// whenever that tick did not arrive — the row went on offering "Take over" for
/// a takeover that had gone through, and its conversations stayed out of the
/// list, because a standby host is asked for no catalogue.
#[tokio::test]
async fn a_takeover_answer_moves_control_without_a_tick() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "takeover").then(|| {
            if command["probe"] == json!("no-control") {
                // A host that answers without naming control: silence is not a
                // state, so it must leave the one in force alone.
                json!({ "changed": true })
            } else {
                json!({ "control": "active", "changed": true, "previous": "pair_other" })
            }
        })
    })
    .await;
    let client = connected(&fixture).await;
    // Somebody else drives it, as the last tick that arrived said.
    fixture
        .desktop
        .push(
            &state("control"),
            &json!({ "control": "standby", "pairId": "pair_other" }),
        )
        .await;
    wait_for(
        &client.seen,
        |event| event.kind == "control" && event.payload["control"] == json!("standby"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(
        client.client.list().await.expect("the book reads")[0].control,
        Some(crate::session::ControlState::Standby)
    );

    // An answer that does not name control changes nothing.
    let answered = client
        .client
        .request(
            DESKTOP,
            json!({ "type": "takeover", "probe": "no-control" }),
            "list",
        )
        .await
        .expect("the host answers");
    assert_eq!(answered["changed"], json!(true));
    assert_eq!(
        client.client.list().await.expect("the book reads")[0].control,
        Some(crate::session::ControlState::Standby),
        "an answer without a control field must not be read as a state"
    );

    // The real answer, with nothing else published afterwards: no presence tick
    // and no control packet — the reply is all there is.
    let answered = client
        .client
        .request(DESKTOP, json!({ "type": "takeover" }), "list")
        .await
        .expect("the host answers");
    assert_eq!(answered["control"], json!("active"));
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(
        listed[0].control,
        Some(crate::session::ControlState::Active),
        "the host's answer moved control on this side"
    );
    assert!(
        listed[0].holder.is_none(),
        "the device that held it is gone with the standby"
    );
    let packet = wait_for(
        &client.seen,
        |event| event.kind == "control" && event.payload["control"] == json!("active"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(
        packet.desktop_id, DESKTOP,
        "the UI is told the same way a control packet tells it, so it re-reads \
         the catalogue it dropped while the machine was somebody else's"
    );
    client.client.disconnect(DESKTOP).await;
}

/// The host-wide mirror is read only while the event lane is narrowed; the
/// snapshots are forwarded as catalogue updates with their domain named.
#[tokio::test]
async fn host_wide_pushes_are_read_only_while_narrowed() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    // On the wide lane every host-wide event also arrives on its conversation's
    // `evt.` subject, so reading this one too would deliver it twice.
    fixture
        .desktop
        .push(
            &state("events"),
            &json!({ "type": "approval_request", "sessionId": "sess_3", "approvalId": "a1" }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !client
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.payload["approvalId"] == json!("a1")),
        "the wide lane must not read the mirror as well"
    );

    // Narrowed, the mirror is the only place another conversation's approval can
    // arrive, so it becomes an event.
    client
        .client
        .set_visible_session(DESKTOP, Some("sess_9"))
        .await;
    let deadline = std::time::Instant::now() + EVENT_BUDGET;
    while fixture.broker.subscriptions(&evt("sess_9")) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the lane did not narrow"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fixture
        .desktop
        .push(
            &state("events"),
            &json!({ "type": "approval_request", "sessionId": "sess_3", "approvalId": "a2" }),
        )
        .await;
    let event = wait_for(
        &client.seen,
        |event| event.payload["approvalId"] == json!("a2"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(event.kind, "event");
    assert_eq!(
        event.payload["sessionId"],
        json!("sess_3"),
        "the mirror names no conversation, so the payload's own id is what survives"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A snapshot, an activity packet and a delta are all catalogue updates, and
/// each says which domain it belongs to.
#[tokio::test]
async fn catalogue_pushes_name_their_domain_and_keep_their_shape() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    fixture
        .desktop
        .push(
            &state("sessions"),
            &json!({ "sessions": [{ "id": "sess_1" }] }),
        )
        .await;
    let snapshot = wait_for(
        &client.seen,
        |event| event.kind == "catalog" && event.payload.get("sessions").is_some(),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(snapshot.payload["domain"], json!("sessions"));

    fixture
        .desktop
        .push(
            &state("sessions"),
            &json!({ "rows": [{ "id": "sess_1", "activityAt": 7 }] }),
        )
        .await;
    let delta = wait_for(
        &client.seen,
        |event| event.payload.get("rows").is_some(),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(
        delta.payload["domain"],
        json!("sessions_delta"),
        "a row-level packet is not a snapshot, and a reader that confused them \
         would delete every row it did not mention"
    );

    fixture
        .desktop
        .push(&state("activity"), &json!({ "rows": [] }))
        .await;
    let activity = wait_for(
        &client.seen,
        |event| event.payload["domain"] == json!("sessions_activity"),
        EVENT_BUDGET,
    )
    .await;
    assert!(activity.payload.get("rows").is_some());

    fixture
        .desktop
        .push(&state("workspaces"), &json!({ "workspaces": [] }))
        .await;
    let workspaces = wait_for(
        &client.seen,
        |event| event.payload["domain"] == json!("workspaces"),
        EVENT_BUDGET,
    )
    .await;
    assert_eq!(workspaces.kind, "catalog");
    client.client.disconnect(DESKTOP).await;
}

/// A push on a lane this client does not read is ignored, and a push it cannot
/// open is dropped without disturbing the connection.
#[tokio::test]
async fn an_unknown_lane_and_a_forged_push_are_ignored() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "get_status").then(|| json!({ "ok": true }))
    })
    .await;
    let client = connected(&fixture).await;

    fixture
        .desktop
        .push(&state("something-new"), &json!({ "hello": "world" }))
        .await;
    // A relay can inject on the event lane at will: the socket accepts the frame
    // and the client must refuse it, because it cannot be authenticated.
    fixture
        .desktop
        .nats
        .publish(
            evt("sess_3"),
            br#"{"type":"text","text":"forged"}"#.to_vec().into(),
        )
        .await
        .expect("the broker accepts the frame");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        client.seen.lock().unwrap().is_empty(),
        "neither push may reach the UI: {:?}",
        client
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>()
    );

    // And the connection is unharmed: a push it dropped is not a reason to
    // retire a live link.
    let reply = client
        .client
        .request(DESKTOP, json!({ "type": "get_status" }), "list")
        .await
        .expect("the link still serves commands");
    assert_eq!(reply["ok"], json!(true));
    client.client.disconnect(DESKTOP).await;
}

/// A chunk with somebody waiting for it is handed over; one nobody waits for is
/// dropped rather than buffered.
#[tokio::test]
async fn a_pushed_chunk_reaches_the_pull_waiting_for_it() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    fixture.desktop.serve_chunk("xfer_1", 0, b"first chunk");
    let pulled = client
        .client
        .pull_chunk(DESKTOP, "xfer_1", 0)
        .await
        .expect("the host publishes the chunk before it acknowledges the pull");
    assert_eq!(pulled, b"first chunk".to_vec());

    // A second chunk arrives for nobody: it must not be buffered, and must not
    // disturb the stream (the next real push still arrives).
    fixture
        .desktop
        .chunk("xfer_1", 1, b"nobody is waiting")
        .await;
    fixture
        .desktop
        .push(&evt("sess_3"), &json!({ "type": "text", "text": "after" }))
        .await;
    wait_for(
        &client.seen,
        |event| event.payload["text"] == json!("after"),
        EVENT_BUDGET,
    )
    .await;

    // A chunk on a subject that is not a chunk is dropped before any decryption.
    fixture
        .desktop
        .push_bytes(
            &format!("p.{PAIR}.xfer.down.xfer_1.chunk.not-a-number"),
            b"x",
        )
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    client.client.disconnect(DESKTOP).await;
}

/// A pull whose chunk never arrives reports it, and gives its place back.
#[tokio::test]
async fn a_pull_whose_chunk_never_arrives_reports_it() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .pull_chunk_within(DESKTOP, "xfer_absent", 0, Duration::from_millis(200))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_download_chunk_missing");
    client.client.disconnect(DESKTOP).await;
}
