//! The two carriers a command reply can arrive on, and the command with none.
//!
//! A read page's chunk bytes may travel inside the JSON reply as base64 or
//! outside it in a binary frame, and which one a device gets is *its own*
//! declaration — so the same command is sent twice here, by a device that
//! declared the frame and by one that did not. What is asserted is what arrives
//! on the wire, not which branch a function took.
use super::pairing_fixture::{pairing, Phone};
use super::test_support::MemoryHost;
use super::*;
use crate::fake_broker::FakeBroker;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// A bridge serving one phone that declared `features`.
async fn serving(
    broker: &FakeBroker,
    features: Value,
) -> (Arc<MemoryHost>, Arc<Supervisor>, Phone) {
    let (creds, identity) = pairing(broker, "pair_page", "desktop_page");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds);
    *host.active.lock().unwrap() = Some("pair_page".to_string());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    server.start().await.expect("the bridge starts");
    broker
        .wait_for_sub("p.pair_page.cmd.>", Duration::from_secs(10))
        .await;
    let phone = Phone::paired_with_device(
        broker,
        "pair_page",
        "desktop_page",
        &identity,
        features,
        "dev_page",
    )
    .await;
    (host, server, phone)
}

fn page_request() -> Value {
    json!({ "type": "get_read_chunk", "id": "read_a", "replyId": "r1", "offset": 0 })
}

/// A device that declared the frame gets the bytes outside the JSON; one that
/// did not gets the base64 page it has always decoded.
#[tokio::test]
async fn a_page_travels_as_the_carrier_the_connection_declared() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(
        &broker,
        json!([future_remote_protocol::READ_BINARY_FEATURE]),
    )
    .await;
    let plain = phone
        .request_bytes(
            "p.pair_page.cmd.page",
            &serde_json::to_vec(&page_request()).unwrap(),
        )
        .await;
    let frame = future_remote_protocol::json::split_binary_frame(&plain)
        .expect("the frame parses")
        .expect("a declared page arrives as a frame");
    let header: Value = serde_json::from_slice(frame.header).expect("the header is JSON");
    assert_eq!(header["success"], true, "{header}");
    assert_eq!(header["data"]["readChunk"]["id"], "read_a");
    assert_eq!(header["data"]["readChunk"]["nextOffset"], 5);
    assert_eq!(
        frame.body, b"hello",
        "the chunk's bytes are the frame's tail"
    );
    assert!(
        header["data"]["readChunk"].get("data").is_none(),
        "the bytes do not also travel base64 inside the JSON: {header}"
    );
    // A chunk read is idempotent, so it deliberately bypasses the reply cache.
    assert_eq!(host.business_calls.load(Ordering::Acquire), 1);
    server.shutdown(Duration::from_secs(2)).await.unwrap();

    // The same command from a device that never declared it.
    let broker = FakeBroker::start().await;
    let (_host, server, mut phone) = serving(&broker, json!([])).await;
    let plain = phone
        .request_bytes(
            "p.pair_page.cmd.page",
            &serde_json::to_vec(&page_request()).unwrap(),
        )
        .await;
    assert!(
        !future_remote_protocol::json::looks_like_binary_frame(&plain),
        "an undeclared client must never be sent a frame it cannot read"
    );
    let reply: Value = serde_json::from_slice(&plain).expect("a JSON reply");
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(
        reply["data"]["readChunk"]["data"], "aGVsbG8",
        "the legacy carrier is the same base64url field"
    );
    assert_eq!(reply["data"]["readChunk"]["totalBytes"], 9);
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A command nobody is waiting on is still executed, and its answer is simply
/// not sent: the reply path must not fail on a missing reply subject.
#[tokio::test]
async fn a_command_without_a_reply_address_is_executed_and_not_answered() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = serving(&broker, json!([])).await;

    phone
        .publish_on(
            "p.pair_page.cmd.prompt",
            &serde_json::to_vec(&json!({ "type": "prompt", "id": "cmd_silent" })).unwrap(),
        )
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while host.business_calls.load(Ordering::Acquire) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "a fire-and-forget command reaches the host"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The lane survived an unanswered command: the next request is answered.
    let answered = phone
        .request("cmd", json!({ "type": "prompt", "id": "cmd_after" }))
        .await;
    assert_eq!(answered["success"], false, "{answered}");
    assert_eq!(host.business_calls.load(Ordering::Acquire), 2);

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
