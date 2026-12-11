//! What the command lane does with a record it cannot serve.
//!
//! Four refusals, all decided *before* a business handler runs: a payload that
//! is not a command, a command that arrives before the sealed channel is ready,
//! a handshake sent inside the sealed lane, and a record the channel cannot open.
//! Each is asserted the way a device can observe it — silence on the request, or
//! an error reply with a name — and each test ends by sending one more command,
//! because "the lane is still serving" is part of the claim.
use super::pairing_fixture::{pairing, Phone};
use super::test_support::{BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// A bridge serving one phone's pairing, before the phone has declared itself.
async fn serving(
    broker: &FakeBroker,
    pair_id: &str,
) -> (
    Arc<MemoryHost>,
    Arc<Supervisor>,
    crate::secure::PairingIdentity,
) {
    let (creds, identity) = pairing(broker, pair_id, "desktop_refusal");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds);
    *host.active.lock().unwrap() = Some(pair_id.to_string());
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    server.start().await.expect("the bridge starts");
    broker
        .wait_for_sub(&format!("p.{pair_id}.cmd.>"), Duration::from_secs(10))
        .await;
    (host, server, identity)
}

fn cmd_subject(pair_id: &str) -> String {
    format!("p.{pair_id}.cmd.cmd")
}

async fn paired_phone(
    broker: &FakeBroker,
    pair_id: &str,
) -> (Arc<MemoryHost>, Arc<Supervisor>, Phone) {
    let (host, server, identity) = serving(broker, pair_id).await;
    let phone = Phone::paired_with_device(
        broker,
        pair_id,
        "desktop_refusal",
        &identity,
        json!([]),
        "dev_refusal",
    )
    .await;
    (host, server, phone)
}

/// A payload that is not a command is answered by name, and the lane keeps
/// serving the next one. The reply is what a phone shows; silence here would
/// look like a relay that dropped the request.
#[tokio::test]
async fn an_unparseable_command_is_refused_by_name() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = paired_phone(&broker, "pair_refusal_json").await;

    let reply = phone
        .request_on(&cmd_subject("pair_refusal_json"), b"this is not a command")
        .await;
    assert_eq!(reply["success"], json!(false), "{reply}");
    let error = reply["error"].as_str().expect("a refusal names its reason");
    assert!(
        error.starts_with("Failed to parse command JSON:"),
        "the refusal names the parse, not the lane: {error}"
    );
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        0,
        "a payload that did not parse never reaches a handler"
    );

    let answered = phone
        .request("cmd", json!({ "type": "client_presence" }))
        .await;
    assert_eq!(answered["type"], json!("response"), "{answered}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A business command that arrives before `secure_ready` is dropped: the channel
/// exists, but this connection has not declared itself, and serving it would act
/// for a client the desktop has not admitted yet.
#[tokio::test]
async fn a_command_before_the_channel_is_ready_is_dropped() {
    let broker = FakeBroker::start().await;
    let (host, server, identity) = serving(&broker, "pair_refusal_early").await;
    let mut phone = Phone::open(&broker, "pair_refusal_early", "desktop_refusal", &identity).await;

    // Fire-and-forget: a request would wait for an answer the desktop will never
    // send, and the assertion is that no answer exists.
    phone
        .publish_on(
            &cmd_subject("pair_refusal_early"),
            br#"{"type":"prompt","id":"cmd_early"}"#,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        0,
        "a command before `secure_ready` must not reach the host"
    );

    // The declaration is what opens the lane; after it the same command runs.
    let declared = phone.declare(json!([]), "dev_early").await;
    assert_eq!(declared["success"], json!(true), "{declared}");
    let answered = phone
        .request("cmd", json!({ "type": "prompt", "id": "cmd_ready" }))
        .await;
    assert_eq!(answered["type"], json!("response"), "{answered}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A handshake sent *inside* the sealed lane is refused before it can re-run the
/// pairing state machine, and the lane keeps serving.
#[tokio::test]
async fn a_handshake_sent_sealed_is_never_executed() {
    let broker = FakeBroker::start().await;
    let (_, server, mut phone) = paired_phone(&broker, "pair_refusal_sealed").await;

    phone
        .publish_on(
            "p.pair_refusal_sealed.cmd.handshake",
            br#"{"type":"pair_handshake","pairId":"pair_refusal_sealed"}"#,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let answered = phone
        .request("cmd", json!({ "type": "client_presence" }))
        .await;
    assert_eq!(answered["type"], json!("response"), "{answered}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A record the pairing's key cannot open is dropped silently — it could have
/// been published by any relay — and the next sealed command is still served.
#[tokio::test]
async fn a_record_the_channel_cannot_open_is_dropped() {
    let broker = FakeBroker::start().await;
    let (host, server, mut phone) = paired_phone(&broker, "pair_refusal_open").await;

    phone
        .client
        .publish(
            cmd_subject("pair_refusal_open"),
            b"FRE2 this is not a sealed record".to_vec().into(),
        )
        .await
        .expect("the relay accepts whatever it is handed");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        0,
        "an unopenable record is not a command"
    );

    let answered = phone
        .request("cmd", json!({ "type": "prompt", "id": "cmd_open" }))
        .await;
    assert_eq!(answered["type"], json!("response"), "{answered}");

    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A reply slot is retired when its TTL expires, so the same command id runs
/// again instead of being answered from a reply the lane has already forgotten.
///
/// The lane caches one reply per command id while a delivery is in flight and
/// for `reply_ttl` after it lands — a duplicate delivery must not run the
/// business twice in that window. Past the window the slot is gone, and a
/// duplicate is a new command. Both halves are asserted through the business
/// call count, not by reading the slot map.
#[tokio::test]
async fn a_reply_slot_expires_so_a_duplicate_runs_again_after_the_ttl() {
    /// The fixture bridge with a reply TTL short enough to outlast in a test.
    struct ShortReplyTtl;
    impl TaskExecutor for ShortReplyTtl {
        fn spawn(&self, future: futures::future::BoxFuture<'static, ()>) {
            tokio::spawn(future);
        }
        fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
            std::thread::spawn(job);
        }
        fn options(&self) -> RuntimeOptions {
            let mut options = BridgeExecutor.options();
            options.reply_ttl = Duration::from_millis(150);
            options
        }
        fn connection_options(&self) -> crate::connection::ConnectionOptions {
            BridgeExecutor.connection_options()
        }
    }

    let broker = FakeBroker::start().await;
    let pair_id = "pair_ttl";
    let (creds, identity) = pairing(&broker, pair_id, "desktop_ttl");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds);
    *host.active.lock().unwrap() = Some(pair_id.to_string());
    let server = Supervisor::new(host.clone(), Arc::new(ShortReplyTtl));
    server.start().await.expect("the bridge starts");
    broker
        .wait_for_sub(&format!("p.{pair_id}.cmd.>"), Duration::from_secs(10))
        .await;
    let mut phone = Phone::paired_with_device(
        &broker,
        pair_id,
        "desktop_ttl",
        &identity,
        json!([]),
        "dev_ttl",
    )
    .await;

    let command = json!({ "id": "repeat_me", "type": "list_sessions" });
    phone.request("rpc", command.clone()).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        1,
        "the first delivery executes the command"
    );
    phone.request("rpc", command.clone()).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        1,
        "inside the TTL a duplicate is answered from the cached reply"
    );

    // Past the TTL the slot is removed; the same id is now a new command.
    tokio::time::sleep(Duration::from_millis(400)).await;
    phone.request("rpc", command).await;
    assert_eq!(
        host.business_calls.load(Ordering::Acquire),
        2,
        "after the TTL the duplicate executes again"
    );
    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}
