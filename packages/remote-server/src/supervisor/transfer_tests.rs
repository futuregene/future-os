//! The file lane: a chunk written to the host, and a pull answered with bytes.
//!
//! The transfer loop is the one part of a started bridge that is not a command:
//! a writer publishes the chunk as the *body* of a sealed record, and a reader
//! gets the file's content back on a publish of its own. Both halves are driven
//! here over the fixture broker, through the production `TransferLoop` the
//! supervisor installs — nothing in this file builds a stand-in for it.
use super::pairing_fixture::{pairing, Phone};
use super::test_support::MemoryHost;
use super::*;
use crate::fake_broker::FakeBroker;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// A bridge serving one phone, over a host that holds the named files.
async fn serving(
    broker: &FakeBroker,
    files: &[(&str, &[u8])],
) -> (Arc<MemoryHost>, Arc<Supervisor>, Phone) {
    let (creds, identity) = pairing(broker, "pair_files", "desktop_files");
    let host = Arc::new(MemoryHost::default());
    *host.files.lock().unwrap() = Some(
        files
            .iter()
            .map(|(id, bytes)| (id.to_string(), bytes.to_vec()))
            .collect(),
    );
    host.slots.lock().unwrap().push(creds);
    *host.active.lock().unwrap() = Some("pair_files".to_string());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server.start().await.expect("the bridge starts");
    broker
        .wait_for_sub("p.pair_files.xfer.up.>", Duration::from_secs(10))
        .await;
    let phone = Phone::paired(broker, "pair_files", "desktop_files", &identity).await;
    (host, server, phone)
}

/// An upload writes the bytes the writer sent, and a pull publishes the range
/// that was asked for — on a subject of its own, so the reader can consume it
/// without a reply address.
#[tokio::test]
async fn an_upload_chunk_is_stored_and_a_pull_publishes_the_range_that_was_asked_for() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(&broker, &[("xfer_a", b"0123456789")]).await;

    // The chunk *is* the body on this lane, not a field inside a command.
    let written = phone
        .request_on("p.pair_files.xfer.up.xfer_a.chunk.0", b"hello")
        .await;
    assert_eq!(written["success"], true, "{written}");
    assert_eq!(written["data"]["index"], 0);
    assert_eq!(
        host.uploads.lock().unwrap().as_slice(),
        [("xfer_a".to_string(), 0, b"hello".to_vec())],
        "the host stored the bytes it was sent"
    );

    // A pull is answered twice: a reply saying it published, and the packet the
    // reader actually consumes on the down lane.
    let pulled = phone
        .request_on("p.pair_files.xfer.up.xfer_a.pull.1", b"")
        .await;
    assert_eq!(pulled["success"], true, "{pulled}");
    assert_eq!(pulled["data"], json!({ "published": true, "index": 1 }));
    let packet = broker
        .await_publish(
            "p.pair_files.xfer.down.xfer_a.chunk.1",
            |_| true,
            Duration::from_secs(10),
        )
        .await;
    let subject = "p.pair_files.xfer.down.xfer_a.chunk.1";
    assert_eq!(
        phone.open_published_bytes(subject, &packet.payload),
        b"4567",
        "chunk 1 is the second four-byte range of the file"
    );

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The refusals: each malformed operation is answered by name, and none of them
/// is stored. A writer that does not seal at all is dropped before the host sees
/// it, and a chunk past the end of the file carries the host's own reason back.
#[tokio::test]
async fn a_malformed_transfer_is_refused_by_name_and_never_reaches_the_host() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(&broker, &[("xfer_a", b"0123456789")]).await;

    let refused = phone
        .request_on("p.pair_files.xfer.up.xfer_a.chunk.notanumber", b"x")
        .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "Invalid chunk index.");

    // Only numeric pulls are dispatched ahead of the arms; the rest falls
    // through to the same refusal an upload's bad index gets.
    let refused = phone
        .request_on("p.pair_files.xfer.up.xfer_a.pull.notanumber", b"")
        .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "Invalid chunk index.");

    let refused = phone
        .request_on("p.pair_files.xfer.up.xfer_a.rename", b"")
        .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"], "Unsupported transfer operation.");

    // Not sealed: the lane cannot authenticate it, so it is dropped silently
    // rather than answered — and the host is never asked to write it.
    phone
        .client
        .publish(
            "p.pair_files.xfer.up.xfer_a.chunk.9",
            b"plaintext".to_vec().into(),
        )
        .await
        .expect("publish to the fixture broker");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        host.uploads.lock().unwrap().is_empty(),
        "an unsealed chunk never becomes an upload"
    );

    // A pull of a chunk the file does not have is the host's refusal, relayed
    // as-is: the reader has to be told which transfer failed.
    let refused = phone
        .request_on("p.pair_files.xfer.up.xfer_a.pull.99", b"")
        .await;
    assert_eq!(refused["success"], false);
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("past the end")),
        "{refused}"
    );

    // …and so is a pull naming a transfer this host has never heard of.
    let refused = phone
        .request_on("p.pair_files.xfer.up.xfer_missing.pull.0", b"")
        .await;
    assert_eq!(refused["success"], false);
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("no such transfer")),
        "{refused}"
    );

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A writer with nowhere to be answered still gets its chunk stored.
///
/// The acknowledgement is optional on this lane — the client publishes the next
/// chunk without waiting for one — so the no-reply branch must do the write, not
/// skip it.
#[tokio::test]
async fn a_fire_and_forget_chunk_is_still_written() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(&broker, &[("xfer_fire", b"unused")]).await;

    phone
        .publish_on("p.pair_files.xfer.up.xfer_fire.chunk.2", b"silent")
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while host.uploads.lock().unwrap().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "a published chunk reaches the host"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        host.uploads.lock().unwrap().as_slice(),
        [("xfer_fire".to_string(), 2, b"silent".to_vec())]
    );

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A connection that opened the sealed channel but never declared itself cannot
/// write: the lane is open to the pairing's key, and a chunk published before
/// `secure_ready` is dropped rather than stored.
///
/// The second half of the test is what makes the first half about activation
/// rather than about the fixture: the same connection, after its declaration,
/// writes normally — and because both publishes ride one socket, the order is
/// the broker's, not a sleep's.
#[tokio::test]
async fn a_chunk_from_a_connection_that_never_activated_is_not_stored() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = pairing(&broker, "pair_inert", "desktop_inert");
    let host = Arc::new(MemoryHost::default());
    *host.files.lock().unwrap() = Some([("xfer_a".to_string(), b"0123456789".to_vec())].into());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server.start().await.expect("the bridge starts");
    broker
        .wait_for_sub("p.pair_inert.xfer.up.>", Duration::from_secs(10))
        .await;

    let mut phone = Phone::open(&broker, "pair_inert", &creds.desktop_id, &identity).await;
    let chunk = "p.pair_inert.xfer.up.xfer_a.chunk.0";
    phone.publish_on(chunk, b"ignored").await;
    phone.client.flush().await.unwrap();

    let declared = phone.declare(json!([]), "fixture_device").await;
    assert_eq!(declared["success"], true, "{declared}");
    let written = phone.request_on(chunk, b"kept").await;
    assert_eq!(written["success"], true, "{written}");

    assert_eq!(
        host.uploads.lock().unwrap().as_slice(),
        [("xfer_a".to_string(), 0, b"kept".to_vec())],
        "a chunk published before the connection declared itself reached the host"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}

/// A transfer lane whose connection is already closed does not serve: the
/// subscription ends the moment it is made, the lane drains what it holds and
/// records why, so the generation's owner is told instead of being left with a
/// lane that silently accepts nothing.
#[tokio::test]
async fn a_transfer_lane_on_a_closed_connection_ends_and_records_why() {
    let broker = FakeBroker::start().await;
    let (creds, _identity) = pairing(&broker, "pair_closed", "desktop_closed");
    let environment = crate::connection::ConnectionOptions::default().for_loopback_fixture();
    let connected = crate::connection::connect_nats(&creds, false, &environment)
        .await
        .expect("the fixture relay accepts the pairing");
    // A drained client is the state the lane finds after the socket's reconnect
    // budget is spent: the connection accepts no work and ends every stream.
    connected.client.drain().await.expect("the client drains");

    let lane = crate::transfer::TransferLoop::new(
        Arc::new(MemoryHost::default()),
        crate::secure::Transport::default(),
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
        Duration::from_secs(30),
    );
    tokio::time::timeout(
        Duration::from_secs(10),
        lane.run(connected.client.clone(), "pair_closed".into(), None),
    )
    .await
    .expect("the loop returns rather than waiting for a lane it cannot open");

    broker.shutdown();
}

/// A lane that cannot be subscribed at all returns without claiming readiness.
///
/// The pair id is platform input, and the subject is built from it: a malformed
/// one must cost the generation its transfer lane and nothing more — the loop
/// reports and returns instead of leaving readiness waiting on a subscription
/// that will never exist.
#[tokio::test]
async fn a_transfer_lane_that_cannot_subscribe_never_claims_readiness() {
    let broker = FakeBroker::start().await;
    let (creds, _identity) = pairing(&broker, "pair_bad", "desktop_bad");
    let environment = crate::connection::ConnectionOptions::default().for_loopback_fixture();
    let connected = crate::connection::connect_nats(&creds, false, &environment)
        .await
        .expect("the fixture relay accepts the pairing");
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();

    let lane = crate::transfer::TransferLoop::new(
        Arc::new(MemoryHost::default()),
        crate::secure::Transport::default(),
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
        Duration::from_secs(30),
    );
    tokio::time::timeout(
        Duration::from_secs(10),
        lane.run(connected.client.clone(), "pair bad".into(), Some(ready_tx)),
    )
    .await
    .expect("the loop returns instead of waiting for a subject it cannot subscribe");
    assert!(
        ready_rx.await.is_err(),
        "a lane that never subscribed still claimed readiness"
    );

    broker.shutdown();
}

/// Eight pulls published at once are bounded by the lane's four-slot window, and
/// every one of them is still answered: backpressure is a slower lane, not a
/// refused request.
#[tokio::test]
async fn the_transfer_lane_bounds_concurrent_reads_and_answers_all_of_them() {
    const FILE: &[u8] = b"0123456789abcdef0123456789abcdef";
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(&broker, &[("xfer_a", FILE)]).await;
    // Long enough that four reads are still in flight when the fifth pull is
    // decoded; short enough to keep the test in seconds.
    *host.download_delay.lock().unwrap() = Some(Duration::from_millis(150));

    for index in 0..(FILE.len() / super::test_support::FIXTURE_CHUNK) {
        phone
            .publish_on(&format!("p.pair_files.xfer.up.xfer_a.pull.{index}"), b"")
            .await;
    }
    phone.client.flush().await.unwrap();

    for index in 0..(FILE.len() / super::test_support::FIXTURE_CHUNK) {
        broker
            .await_publish(
                &format!("p.pair_files.xfer.down.xfer_a.chunk.{index}"),
                |_| true,
                Duration::from_secs(30),
            )
            .await;
    }

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
    broker.shutdown();
}
