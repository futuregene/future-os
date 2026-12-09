//! The catalogue lane: what a connected, in-control device is actually told
//! when this machine's conversation list moves.
//!
//! The publisher is change-driven, and which packet a change produces depends on
//! what the *connection* declared: a whole snapshot for a client that asked for
//! nothing, recency rows for one that declared `catalog_activity_v1`. Both are
//! asserted here — through the sealed channel, because that is the only form a
//! device ever sees.
use super::pairing_fixture::Phone;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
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
        desktop_id: "desktop_catalog".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

fn directory(rows: Value, workspaces: Value) -> (Value, Value) {
    (
        json!({ "pairId": "", "sessions": rows, "version": "v1" }),
        json!({ "pairId": "", "workspaces": workspaces, "version": "v1" }),
    )
}

fn row(id: &str, at: i64) -> Value {
    json!({ "sessionId": id, "title": id, "lastMessageAt": at, "streaming": false })
}

/// Wait for one more packet on `subject` than `seen` already saw, and open it.
async fn next_packet(
    broker: &FakeBroker,
    phone: &mut Phone,
    subject: &str,
    seen: &mut usize,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let packets = broker.published_on(subject);
        if packets.len() > *seen {
            *seen = packets.len();
            return phone.open_published(subject, &packets[packets.len() - 1].payload);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no further packet on {subject} within the guard"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A control device is sent the whole list once, then only what moved — and the
/// workspaces travel on their own lane.
#[tokio::test]
async fn a_declaring_device_gets_the_snapshot_then_the_rows_that_moved() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_catalog");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    // The device that is already in control: the catalogue belongs to the
    // machine, and a standby is served liveness only.
    *host.active.lock().unwrap() = Some("pair_catalog".to_string());
    *host.directory.lock().unwrap() = Some(directory(
        json!([row("s1", 100), row("s2", 200)]),
        json!([{ "id": "w1", "name": "工作区" }]),
    ));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_catalog",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_ACTIVITY_FEATURE]),
    )
    .await;

    // The whole list first: this connection has been told nothing, so an empty
    // base means the first packet carries every row.
    let mut sessions_seen = 0;
    let first = next_packet(
        &broker,
        &mut phone,
        "p.pair_catalog.state.sessions",
        &mut sessions_seen,
    )
    .await;
    let listed: Vec<&str> = first["sessions"]
        .as_array()
        .expect("the snapshot lists rows")
        .iter()
        .filter_map(|row| row["sessionId"].as_str())
        .collect();
    assert_eq!(listed, vec!["s1", "s2"]);

    let mut workspaces_seen = 0;
    let spaces = next_packet(
        &broker,
        &mut phone,
        "p.pair_catalog.state.workspaces",
        &mut workspaces_seen,
    )
    .await;
    assert_eq!(spaces["workspaces"][0]["name"], "工作区");

    // A recency-only change: the activity lane names the row that moved.
    {
        let workspaces = host
            .directory
            .lock()
            .unwrap()
            .as_ref()
            .expect("a directory")
            .1["workspaces"]
            .clone();
        *host.directory.lock().unwrap() = Some(directory(
            json!([row("s1", 900), row("s2", 200)]),
            workspaces,
        ));
    }
    let mut activity_seen = 0;
    let activity = next_packet(
        &broker,
        &mut phone,
        "p.pair_catalog.state.activity",
        &mut activity_seen,
    )
    .await;
    let moved = activity["activity"]
        .as_array()
        .or_else(|| activity["rows"].as_array())
        .expect("the activity packet carries rows");
    assert!(
        moved
            .iter()
            .any(|row| row["sessionId"] == "s1" && row["lastMessageAt"] == 900),
        "the moved row is named with its absolute recency: {activity}"
    );
    assert!(
        !moved.iter().any(|row| row["sessionId"] == "s2"),
        "a row that did not move is not restated: {activity}"
    );
    assert_eq!(
        sessions_seen, 1,
        "a recency change must not resend the whole catalogue"
    );

    // A structural change (a new conversation) is content a recency packet
    // cannot patch, so the whole list is resent — with the new row.
    *host.directory.lock().unwrap() = Some(directory(
        json!([row("s1", 900), row("s2", 200), row("s3", 950)]),
        json!([{ "id": "w1", "name": "工作区" }]),
    ));
    let resent = next_packet(
        &broker,
        &mut phone,
        "p.pair_catalog.state.sessions",
        &mut sessions_seen,
    )
    .await;
    let listed: Vec<&str> = resent["sessions"]
        .as_array()
        .expect("a structural change resends the list")
        .iter()
        .filter_map(|row| row["sessionId"].as_str())
        .collect();
    assert_eq!(listed, vec!["s1", "s2", "s3"]);

    // A dirty host is a change the publisher cannot name, so it republishes the
    // workspaces it may have moved.
    host.dirty.store(true, Ordering::Release);
    let mut dirty_seen = workspaces_seen;
    let republished = next_packet(
        &broker,
        &mut phone,
        "p.pair_catalog.state.workspaces",
        &mut dirty_seen,
    )
    .await;
    assert!(republished["workspaces"].is_array());
    host.dirty.store(false, Ordering::Release);

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
