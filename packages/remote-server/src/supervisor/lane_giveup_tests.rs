//! The command lane's other ending: a relay that does not come back.
//!
//! `lane_heal_tests` asserts the loop putting its own subscription back when the
//! relay returns. This is the half that only runs when it does not: the loop
//! spends its bounded resubscribe budget and ends the generation, which is what
//! lets the supervisor rebuild from a fresh credential instead of a loop that
//! presents a dead grant forever (the state `NATS_RECONNECT_BUDGET` exists to
//! make reachable).
use super::pairing_fixture::{pairing, Phone};
use super::test_support::MemoryHost;
use super::*;
use crate::fake_broker::FakeBroker;
use crate::types::RemoteFailureReason;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// The relay goes away and stays away: the socket's one reconnect fails, the
/// subscription ends, every resubscribe after it is refused — and the loop gives
/// the generation up instead of retrying until the process ends.
#[tokio::test]
async fn a_relay_that_stays_down_ends_the_command_generation() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = pairing(&broker, "pair_gone", "desktop_gone");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    let server = Supervisor::new(host.clone(), Arc::new(super::test_support::BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, crate::types::RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired(&broker, "pair_gone", &creds.desktop_id, &identity).await;
    // One command, so the lane has really served: the stream then ends with a
    // live subscription rather than with a loop that never got one.
    let reply = tokio::time::timeout(
        Duration::from_secs(10),
        phone.request("session", json!({ "type": "fixture_ping" })),
    )
    .await
    .expect("the lane answers while the relay is up");
    // The fixture host refuses business commands; a refusal is still an answer,
    // and what this test needs is that the lane served a delivery.
    assert!(reply.get("success").is_some(), "the lane answers: {reply}");

    let cmd_task = server
        .state
        .lock()
        .unwrap()
        .get("pair_gone")
        .map(|state| state.cmd_task.clone())
        .expect("the generation is installed");
    assert!(!cmd_task.is_finished(), "the lane is serving");

    broker.shutdown();

    tokio::time::timeout(Duration::from_secs(60), cmd_task.completed())
        .await
        .expect("the command lane ends its generation instead of retrying forever");

    // Ending the lane is not unloading the device: the generation stays installed
    // and now names what happened, which is the state the supervisor's rebuild
    // budget is spent from.
    assert!(
        server.state.lock().unwrap().get("pair_gone").is_some(),
        "the device was unloaded instead of its lane being ended"
    );
    let status = server.status_focused(Some("pair_gone"));
    assert_eq!(
        status.reason,
        Some(RemoteFailureReason::GenerationUnhealthy),
        "{status:?}"
    );

    server.stop();
    server.shutdown(Duration::from_secs(5)).await.unwrap();
}
