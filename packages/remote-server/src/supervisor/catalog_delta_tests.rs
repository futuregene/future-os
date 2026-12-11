//! The delta lane: what a device that declared it is told when this machine's
//! conversation list moves, and what it is told instead when the row it was
//! watching is not gone at all.
//!
//! A delta packet is the difference from what *this connection* was last told,
//! so the interesting cases are the ones a snapshot cannot express: a row that
//! moved (and no restatement of the rows that did not), a row that really left,
//! a workspace whose dictionary entry changed without any conversation moving,
//! and — with a window — a row pushed out of the newest page while the
//! conversation is still on the machine.
use super::pairing_fixture::Phone;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::PairingIdentity;
use crate::types::RemotePhase;
use serde_json::{json, Value};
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
        desktop_id: "desktop_delta".to_string(),
        nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
        user_jwt: "fixture.jwt".to_string(),
        nats_url: broker.url().to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: now_secs() + 3600,
        control_url: None,
    };
    (creds, identity)
}

fn row(id: &str, at: i64, workspace: &str, workspace_name: &str) -> Value {
    json!({
        "sessionId": id,
        "title": id,
        "lastMessageAt": at,
        "streaming": false,
        "workspaceId": workspace,
        "workspaceName": workspace_name,
        "workspacePinned": false,
        "workspaceOrderedAt": 1,
    })
}

fn directory(rows: Value) -> (Value, Value) {
    (
        json!({ "pairId": "", "sessions": rows, "version": "v1" }),
        json!({ "pairId": "", "workspaces": [{ "id": "w1", "name": "工作区" }], "version": "v1" }),
    )
}

fn session_subject(pair: &str) -> String {
    format!("p.{pair}.state.sessions")
}

/// Wait for the next packet that tells this reader something, in the order the
/// bridge published them.
///
/// The newest packet was the wrong thing to read. At connect the bridge publishes
/// the whole snapshot and then, on the following tick, a packet that names no
/// change at all — its window signature is re-read against the snapshot it has
/// just delivered. Idle, that second packet lands after the first assertion has
/// read the snapshot; on a loaded runner both are already there, and `full ==
/// true` was asserted against the empty delta. That is the flake that failed
/// `Rust {Linux,Windows,macOS} test / remote`.
///
/// Consuming in publication order, and stepping over a packet that names nothing
/// changed, takes publication timing out of which packet an assertion reads
/// without changing what any of them asserts: every wait in this file is for a
/// snapshot, a row, a removal, a workspace or a window edge. A wait that wants
/// the *absence* of a packet is `maybe_packet`, which is untouched.
async fn next_packet(
    broker: &FakeBroker,
    phone: &mut Phone,
    subject: &str,
    seen: &mut usize,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let packets = broker.published_on(subject);
        while *seen < packets.len() {
            let packet = phone.open_published(subject, &packets[*seen].payload);
            *seen += 1;
            if !says_nothing_changed(&packet) {
                return packet;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no further packet on {subject} within the guard"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A delta that carries no news: no row, no removal, no workspace, no cursor for
/// the reader to move.
fn says_nothing_changed(packet: &Value) -> bool {
    packet["full"] == serde_json::json!(false)
        && ids(packet, "rows").is_empty()
        && ids(packet, "removed").is_empty()
        && packet
            .get("workspaces")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
}

/// Wait for another packet, returning `None` if none arrives in the guard.
///
/// The delta lane's negative assertion — "a standby is told nothing" — is about
/// the absence of a packet, so it needs a bounded wait rather than a look.
async fn maybe_packet(
    broker: &FakeBroker,
    phone: &mut Phone,
    subject: &str,
    seen: &mut usize,
) -> Option<Value> {
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    loop {
        let packets = broker.published_on(subject);
        if packets.len() > *seen {
            *seen = packets.len();
            return Some(phone.open_published(subject, &packets[packets.len() - 1].payload));
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn ids(packet: &Value, key: &str) -> Vec<String> {
    packet[key]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row["sessionId"]
                        .as_str()
                        .or_else(|| row.as_str())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A declaring device's first packet is the whole list plus the workspace
/// dictionary; after that every packet is only what moved, and a conversation
/// that is really gone is named rather than implied by its absence.
#[tokio::test]
async fn a_delta_device_is_told_what_moved_and_what_left() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_delta");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_delta".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 200, "w1", "工作区"),
    ])));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_delta",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_DELTA_FEATURE]),
    )
    .await;

    let subject = session_subject("pair_delta");
    let mut seen = 0;
    // Nothing has been told to this connection yet, so its first packet is a
    // full one — and it carries the dictionary, because the rows name their
    // workspace by id alone.
    let first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(first["full"], json!(true), "{first}");
    assert_eq!(ids(&first, "rows"), vec!["s1", "s2"]);
    assert_eq!(first["workspaces"][0]["id"], "w1", "{first}");
    assert_eq!(first["workspaces"][0]["name"], "工作区");
    assert!(
        first["rows"][0].get("workspaceName").is_none(),
        "the dictionary holds the workspace's properties, not every row: {first}"
    );

    // Recency only: the row that moved is named, the row that did not is not.
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 300, "w1", "工作区"),
    ])));
    let moved = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(moved["full"], json!(false), "{moved}");
    assert_eq!(ids(&moved, "rows"), vec!["s2"]);
    assert!(ids(&moved, "removed").is_empty(), "{moved}");
    assert!(
        moved.get("workspaces").is_none(),
        "an unchanged dictionary is not resent: {moved}"
    );

    // The conversation is deleted on this machine: the packet names it, because
    // a delta reader that only ever added rows would keep it forever.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "w1", "工作区")])));
    let left = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(ids(&left, "removed"), vec!["s2"]);
    assert!(ids(&left, "rows").is_empty(), "{left}");

    // A renamed workspace moves the dictionary but no conversation, and the
    // dictionary alone is what that costs. The rows carry the same fields, so the
    // row signature does move with it here — what matters is that the rename is
    // expressible without a whole-list packet.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "w1", "新工作区"),])));
    let renamed = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(renamed["workspaces"][0]["name"], "新工作区", "{renamed}");

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// With a window, a row leaving the packet usually means a newer conversation
/// pushed it out — the reader still has it, so naming it as removed would delete
/// a conversation that is still there. Only a row the host no longer has is
/// named, and the window's own edges travel when they move.
#[tokio::test]
async fn a_windowed_delta_keeps_a_row_that_only_left_the_page() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_window");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_window".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 200, "w1", "工作区"),
        row("s3", 300, "w1", "工作区"),
    ])));
    // The newest page holds two of the three roots.
    *host.window_page.lock().unwrap() = Some((
        json!([
            row("s2", 200, "w1", "工作区"),
            row("s3", 300, "w1", "工作区")
        ]),
        Some("cursor_a".to_string()),
        3,
    ));
    *host.still_exists.lock().unwrap() = vec!["s1".to_string()];
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_window",
        &creds.desktop_id,
        &identity,
        json!([
            future_remote_protocol::CATALOG_DELTA_FEATURE,
            future_remote_protocol::CATALOG_WINDOW_FEATURE,
        ]),
    )
    .await;

    let subject = session_subject("pair_window");
    let mut seen = 0;
    // The catalogue can be published before the phone's declaration of the
    // window lands, so the first packet a phone receives is sometimes the
    // unwindowed snapshot; the windowed one follows. A slower runner loses that
    // race far more often, so wait for the windowed packet rather than reading
    // whichever arrived first as the answer.
    let window_deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    while first["nextCursor"] != json!("cursor_a") {
        assert!(
            std::time::Instant::now() < window_deadline,
            "the windowed catalogue never arrived: {first}"
        );
        first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    }
    assert_eq!(first["full"], json!(true), "{first}");
    assert_eq!(ids(&first, "rows"), vec!["s2", "s3"]);
    assert_eq!(first["nextCursor"], "cursor_a", "{first}");
    assert_eq!(first["totalRoots"], json!(3));

    // A newer conversation pushes `s2` out of the page, but this machine still
    // has it: the reader is told the page moved, not that the conversation died.
    *host.window_page.lock().unwrap() = Some((
        json!([
            row("s3", 300, "w1", "工作区"),
            row("s4", 400, "w1", "工作区")
        ]),
        Some("cursor_b".to_string()),
        4,
    ));
    *host.still_exists.lock().unwrap() = vec!["s1".to_string(), "s2".to_string()];
    let shift_deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut shifted = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    while shifted["nextCursor"] != json!("cursor_b") {
        // A packet published before the page moved is not the answer, but it
        // must never name a row that merely left the page either.
        assert!(
            ids(&shifted, "removed").is_empty(),
            "a row that only left the page is not deleted: {shifted}"
        );
        assert!(
            std::time::Instant::now() < shift_deadline,
            "the cursor_b packet never arrived: {shifted}"
        );
        shifted = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    }
    assert!(
        ids(&shifted, "removed").is_empty(),
        "a row that only left the page is not deleted: {shifted}"
    );
    assert_eq!(ids(&shifted, "rows"), vec!["s4"]);
    assert_eq!(shifted["nextCursor"], "cursor_b", "{shifted}");
    assert_eq!(shifted["totalRoots"], json!(4));

    // Now the conversation is really gone — and `s3` left the page at the same
    // time, which the host answers for honestly.
    *host.window_page.lock().unwrap() = Some((
        json!([row("s4", 400, "w1", "工作区")]),
        Some("cursor_c".to_string()),
        3,
    ));
    *host.still_exists.lock().unwrap() = vec!["s1".to_string(), "s3".to_string()];
    let gone_deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut gone = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    while ids(&gone, "removed").is_empty() {
        assert!(
            std::time::Instant::now() < gone_deadline,
            "the removal was never named: {gone}"
        );
        gone = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    }
    assert_eq!(
        ids(&gone, "removed"),
        vec!["s2"],
        "the conversation the machine no longer has is named: {gone}"
    );
    assert_eq!(gone["totalRoots"], json!(3));

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A device that is not in control is served liveness only. The next packet it
/// gets after regaining control is a whole one, because a diff against a
/// catalogue it never received would leave it with nothing.
#[tokio::test]
async fn a_standby_devices_delta_base_is_cleared_and_rebuilt_in_full() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_standby");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    // A second paired device, so "another device has the machine" is a state this
    // machine can actually be in: a pointer naming a device it has no credential
    // for is stale and does not take control away from anyone.
    host.slots.lock().unwrap().push(PairingCreds {
        pair_id: "pair_elsewhere".to_string(),
        ..creds.clone()
    });
    *host.active.lock().unwrap() = Some("pair_standby".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "w1", "工作区")])));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_standby",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_DELTA_FEATURE]),
    )
    .await;

    let subject = session_subject("pair_standby");
    let mut seen = 0;
    let first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(first["full"], json!(true), "{first}");

    // Another device takes control. This one keeps its connection — that is what
    // makes taking back over instant — but it is no longer watching the list.
    // The pointer has to name a device this machine knows, or it is the stale
    // pointer that must not lock the real controller out.
    server.remember_device("pair_elsewhere");
    *server.active.lock().unwrap() = Some("pair_elsewhere".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 200, "w1", "工作区"),
    ])));
    assert!(
        maybe_packet(&broker, &mut phone, &subject, &mut seen)
            .await
            .is_none(),
        "a standby is not told what the machine's catalogue did"
    );

    // Control comes back. Whatever moved meanwhile is not a diff against the
    // catalogue it was told before losing control — it never saw those rows — so
    // the first packet after the gap is the whole list.
    *server.active.lock().unwrap() = Some("pair_standby".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 250, "w1", "工作区"),
    ])));
    let resumed = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(resumed["full"], json!(true), "{resumed}");
    assert_eq!(ids(&resumed, "rows"), vec!["s1", "s2"]);

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The dictionary is what a delta reader keys workspaces by, so a machine whose
/// rows drop the workspace fields entirely still has to be readable: the rows are
/// untouched and no dictionary entry is invented.
#[tokio::test]
async fn a_row_without_a_workspace_travels_without_a_dictionary_entry() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_nospace");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_nospace".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([json!({
        "sessionId": "s1",
        "title": "no workspace",
        "lastMessageAt": 10,
        "streaming": false,
    })])));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_nospace",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_DELTA_FEATURE]),
    )
    .await;

    let subject = session_subject("pair_nospace");
    let mut seen = 0;
    let first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(ids(&first, "rows"), vec!["s1"]);
    assert_eq!(
        first["workspaces"],
        json!([]),
        "a row that names no workspace adds no dictionary entry: {first}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A delta packet the connection's channel cannot seal is offered and then
/// retracted, so a change nobody received is not recorded as sent.
///
/// The lane's rule is that what a connection "has been told" advances only for
/// packets that left the endpoint. A channel that went away mid-run is the case
/// that rule exists for: retrying the same change on the next tick is what makes
/// the lane lose nothing, and counting the attempt as traffic is what would.
#[tokio::test]
async fn a_delta_packet_the_channel_cannot_seal_is_retracted_not_recorded() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_unsealed");
    let host = Arc::new(super::test_support::MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_unsealed".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 200, "w1", "工作区"),
    ])));
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));

    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_unsealed",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_DELTA_FEATURE]),
    )
    .await;

    let subject = session_subject("pair_unsealed");
    let mut seen = 0;
    let first = next_packet(&broker, &mut phone, &subject, &mut seen).await;
    assert_eq!(first["full"], json!(true), "{first}");
    let delivered = server.catalogue_traffic("pair_unsealed").1;
    assert_eq!(delivered, 1, "the first packet was delivered");

    // The handshake is withdrawn: the key this connection's packets were sealed
    // with is gone, which is what a client that hung up mid-run leaves behind.
    server.disable_handshake();
    *host.directory.lock().unwrap() = Some(directory(json!([
        row("s1", 100, "w1", "工作区"),
        row("s2", 300, "w1", "工作区"),
    ])));
    // Several publisher ticks inside one window: each offers the same change
    // because none of them can be counted as delivered.
    tokio::time::sleep(Duration::from_millis(400)).await;

    assert!(
        broker.published_on(&subject).len() <= seen,
        "a packet the channel cannot seal never reaches the endpoint"
    );
    assert_eq!(
        server.catalogue_traffic("pair_unsealed").1,
        delivered,
        "and it is not counted as sent: offered, then retracted"
    );
    server.stop();
}
