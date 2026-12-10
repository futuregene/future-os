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
