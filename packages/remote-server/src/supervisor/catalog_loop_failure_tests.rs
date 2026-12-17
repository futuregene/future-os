//! The catalogue lanes when the packet does not leave the bridge.
//!
//! Two different failures, told apart by what the lane does afterwards:
//!
//! * the channel cannot seal (its key has not been activated yet, or a
//!   credential refresh cleared it) — the payload is dropped on the floor, the
//!   packet is retracted, and the lane keeps ticking. The recorded base must not
//!   advance: a signature recorded for a packet nobody received would make the
//!   next delta an empty diff against a catalogue this connection never got.
//! * the relay refuses the publish — the lane records `state_publish` and ends,
//!   leaving the rebuild to the one owner of that decision (the supervisor).
//!
//! Two more arms are about *control* rather than transport, and they are the
//! ones a well-timed fixture cannot reach: a read that was registered before the
//! machine changed hands (its result must be discarded, not published to a device
//! that no longer speaks for it), and a lane whose own epoch was already stale
//! when its first tick landed (it has nothing to publish and must not read).
//!
//! Every assertion is wire-side: what the relay did or did not carry, and
//! whether the lane is still there. The counters status reads are not used as
//! evidence here — they are the subject of their own checks.
use super::pairing_fixture::Phone;
use super::test_support::{BridgeExecutor, MemoryHost};
use super::*;
use crate::fake_broker::FakeBroker;
use crate::secure::{self, PairingIdentity};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn row(id: &str, at: i64, title: &str, workspace_name: &str) -> Value {
    json!({
        "sessionId": id,
        "title": title,
        "lastMessageAt": at,
        "streaming": false,
        "workspaceId": "w1",
        "workspaceName": workspace_name,
        "workspacePinned": false,
        "workspaceOrderedAt": 1,
    })
}

fn directory(rows: Value, workspace_name: &str) -> (Value, Value) {
    (
        json!({ "pairId": "", "sessions": rows, "version": "v1" }),
        json!({ "pairId": "", "workspaces": [{ "id": "w1", "name": workspace_name }], "version": "v1" }),
    )
}

fn sessions_subject(pair: &str) -> String {
    format!("p.{pair}.state.sessions")
}

fn activity_subject(pair: &str) -> String {
    format!("p.{pair}.state.activity")
}

fn workspaces_subject(pair: &str) -> String {
    format!("p.{pair}.state.workspaces")
}

/// The connection the lane publishes on, with the same single reconnect the
/// production client has: when the relay stays away the client gives up, and a
/// publish after that is refused instead of being buffered for a reconnect that
/// will never happen. The default client retries forever, so it can never reach
/// the state under test.
async fn bounded_client(broker: &FakeBroker) -> async_nats::Client {
    async_nats::ConnectOptions::new()
        .max_reconnects(Some(1))
        .reconnect_delay_callback(|_| Duration::from_millis(5))
        .connect(broker.url())
        .await
        .expect("connect to the fixture broker")
}

/// A connection that has already lost its relay: connected, the broker shut
/// down, the library's single reconnect spent (the client reports itself
/// disconnected). Every publish is then refused once the handler is gone, which
/// is the state `client.publish(...)` answering `Err` describes.
async fn relay_gone(broker: &FakeBroker, client: &async_nats::Client) {
    broker.shutdown();
    let deadline = Instant::now() + Duration::from_secs(30);
    while client.connection_state() != async_nats::connection::State::Disconnected {
        assert!(
            Instant::now() < deadline,
            "the client never noticed the relay going away"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The library reports the loss before it gives up its one reconnect, and a
    // publish handed over in that window is buffered rather than refused. A
    // change-driven lane would record that packet as delivered and have no later
    // publish on which to observe the final failure. Wait for the terminal
    // condition itself: the handler has exited and its command queue refuses a
    // send. A fixed delay cannot establish that on every platform.
    while client
        .publish("p.fixture.relay_gone", Vec::new().into())
        .await
        .is_ok()
    {
        assert!(
            Instant::now() < deadline,
            "the client kept accepting publishes after the relay went away"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Wait until the lane has ended, which is what every `Err` arm of a publish in
/// it does.
async fn ended(lane: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(30), lane)
        .await
        .expect("the lane kept publishing to a relay that refuses it")
        .expect("the lane did not panic");
}

/// Wait until at least one packet is on `subject`.
async fn carried(broker: &FakeBroker, subject: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while broker.published_on(subject).is_empty() {
        assert!(
            Instant::now() < deadline,
            "nothing was ever published on {subject}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Nothing further arrives on `subject` for a moment: the guard for an absence.
async fn stays_quiet(broker: &FakeBroker, subject: &str, count: usize) {
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        broker.published_on(subject).len(),
        count,
        "a packet the channel could not seal reached the relay anyway"
    );
}

fn spawn_lane(
    server: &Arc<Supervisor>,
    client: async_nats::Client,
    pair: &str,
    security: secure::Transport,
) -> tokio::task::JoinHandle<()> {
    let epoch = server.access.current();
    spawn_lane_at(server, client, pair, security, epoch)
}

/// [`spawn_lane`] with the epoch the generation captured, which is what a
/// takeover landing between the capture and the first tick leaves behind.
fn spawn_lane_at(
    server: &Arc<Supervisor>,
    client: async_nats::Client,
    pair: &str,
    security: secure::Transport,
    epoch: u64,
) -> tokio::task::JoinHandle<()> {
    let server = server.clone();
    let pair = pair.to_string();
    tokio::spawn(async move {
        server
            .catalog_loop(epoch, Duration::from_millis(10), client, pair, security)
            .await
    })
}

/// A relay that refuses the delta packet ends the lane instead of retrying into
/// it forever, and no part of the packet reaches the wire.
#[tokio::test]
async fn a_delta_packet_the_relay_refuses_ends_the_lane() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_delta_gone");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    server
        .catalog_delta("pair_delta_gone")
        .store(true, Ordering::Release);
    let client = bounded_client(&broker).await;
    // Anything this transport can seal is accepted; the failure under test is
    // the relay's, not the cryptography's.
    let security = secure::Transport::legacy_fixture();
    let lane = spawn_lane(&server, client.clone(), "pair_delta_gone", security);
    // The first packet goes out while the relay is up, so the connection's base
    // is the whole list and the packet under test is a real change.
    carried(&broker, &sessions_subject("pair_delta_gone")).await;
    relay_gone(&broker, &client).await;
    let before = broker
        .published_on(&sessions_subject("pair_delta_gone"))
        .len();
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 200, "s1", "w")]), "w"));
    ended(lane).await;

    assert_eq!(
        broker
            .published_on(&sessions_subject("pair_delta_gone"))
            .len(),
        before,
        "the refused packet is on the wire"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// The same refusal on the snapshot lane: a client that did not declare deltas
/// is served the whole list, and that is the packet the relay refuses.
#[tokio::test]
async fn a_snapshot_packet_the_relay_refuses_ends_the_lane() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_snapshot_gone");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    let client = bounded_client(&broker).await;
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_snapshot_gone",
        secure::Transport::legacy_fixture(),
    );
    carried(&broker, &sessions_subject("pair_snapshot_gone")).await;
    relay_gone(&broker, &client).await;
    let before = broker
        .published_on(&sessions_subject("pair_snapshot_gone"))
        .len();
    // A structural change is the one thing a non-declaring client is resent on;
    // recency alone is not it.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "renamed", "w")]), "w"));
    ended(lane).await;
    assert_eq!(
        broker
            .published_on(&sessions_subject("pair_snapshot_gone"))
            .len(),
        before,
        "the refused packet is on the wire"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A workspace rename is the only thing that moved, and its packet is refused:
/// the lane ends on that publish rather than on a session packet it shares the
/// loop with (which has nothing to say).
#[tokio::test]
async fn a_workspace_packet_the_relay_refuses_ends_the_lane() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_workspaces_gone");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    let client = bounded_client(&broker).await;
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_workspaces_gone",
        secure::Transport::legacy_fixture(),
    );
    // The snapshot and the workspace list both go out while the relay is up, so
    // the packet under test is a rename rather than a first send.
    carried(&broker, &workspaces_subject("pair_workspaces_gone")).await;
    relay_gone(&broker, &client).await;
    *host.directory.lock().unwrap() =
        Some(directory(json!([row("s1", 100, "s1", "w")]), "改过的名字"));
    ended(lane).await;
    assert!(
        broker
            .published_on(&workspaces_subject("pair_workspaces_gone"))
            .len()
            <= 1,
        "the refused rename is on the wire"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A recency-only change whose activity packet the relay refuses ends the lane,
/// like every other refused publish.
#[tokio::test]
async fn an_activity_packet_the_relay_refuses_ends_the_lane() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_activity_gone");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    server
        .catalog_activity("pair_activity_gone")
        .store(true, Ordering::Release);
    let client = bounded_client(&broker).await;
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_activity_gone",
        secure::Transport::legacy_fixture(),
    );
    carried(&broker, &sessions_subject("pair_activity_gone")).await;
    relay_gone(&broker, &client).await;
    // Only recency moves: the structural signature is untouched, so the activity
    // lane is the one with something to send.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 900, "s1", "w")]), "w"));
    ended(lane).await;
    assert!(
        broker
            .published_on(&activity_subject("pair_activity_gone"))
            .is_empty(),
        "the refused activity packet is on the wire"
    );
    server.shutdown(Duration::from_secs(2)).await.unwrap();
}

/// A channel a credential refresh cleared cannot seal anything, and the lanes
/// say so by retracting every packet they build: the reader is told nothing
/// (nothing reaches the relay), and nothing is recorded as told either — the
/// next tick rebuilds the same snapshot and the same recency rows.
///
/// This is the state between a refresh clearing the key and the re-handshake
/// that installs a new one, driven through the same `clear()` the refresh path
/// calls.
#[tokio::test]
async fn a_channel_a_refresh_cleared_retracts_every_catalogue_packet() {
    let broker = FakeBroker::start().await;
    let (creds, identity) = saved_pairing(&broker, "pair_unsealed");
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds.clone());
    *host.active.lock().unwrap() = Some("pair_unsealed".to_string());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    let status = server.start().await.expect("the bridge starts");
    assert_eq!(status.phase, crate::types::RemotePhase::Ready, "{status:?}");
    let mut phone = Phone::paired_with(
        &broker,
        "pair_unsealed",
        &creds.desktop_id,
        &identity,
        json!([future_remote_protocol::CATALOG_ACTIVITY_FEATURE]),
    )
    .await;
    // The first snapshot is what tells this connection's base where to start.
    carried(&broker, &sessions_subject("pair_unsealed")).await;
    let sessions_seen = broker
        .published_on(&sessions_subject("pair_unsealed"))
        .len();
    let activity_seen = broker
        .published_on(&activity_subject("pair_unsealed"))
        .len();

    server
        .state
        .lock()
        .unwrap()
        .get("pair_unsealed")
        .expect("the generation is installed")
        .security
        .clear();

    // Recency only: the activity lane builds a packet the cleared channel drops.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 900, "s1", "w")]), "w"));
    stays_quiet(&broker, &activity_subject("pair_unsealed"), activity_seen).await;
    assert!(
        server.state.lock().unwrap().get("pair_unsealed").is_some(),
        "a packet the channel could not seal ended the generation"
    );

    // Then a structural change: the snapshot lane builds one too, and the
    // signature stays unrecorded so the next tick rebuilds it.
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 900, "renamed", "w")]), "w"));
    stays_quiet(&broker, &sessions_subject("pair_unsealed"), sessions_seen).await;
    assert!(
        server.state.lock().unwrap().get("pair_unsealed").is_some(),
        "a dropped snapshot ended the generation"
    );
    // The lane is still ticking: nothing about a cleared channel is fatal.
    assert!(
        !server
            .state
            .lock()
            .unwrap()
            .get("pair_unsealed")
            .expect("still installed")
            .heartbeat_task
            .is_finished(),
        "the catalogue lane gave up on a channel it could not seal"
    );

    server.stop();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
    let _ = &mut phone;
}

/// A catalogue read that finishes after this machine changed hands is thrown
/// away, and the lane keeps ticking.
///
/// A native read cannot be cancelled once it is running, so the tick that
/// started it can outlive the device it was reading for. What the packet would
/// have disclosed is the catalogue — and a device that lost control must not
/// receive one. The lane skips the tick rather than ending: the next one
/// re-reads for whatever the machine's state is by then.
#[tokio::test]
async fn a_snapshot_that_finishes_after_control_moved_is_not_published() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_taken_over");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    // Where the read is held, and what releases it: the tick under test is
    // inside the store read, which is the only window a takeover can land in.
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    *host.catalog_pause.lock().unwrap() = Some((entered, released));
    let client = async_nats::connect(broker.url())
        .await
        .expect("connect to the fixture broker");
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_taken_over",
        secure::Transport::legacy_fixture(),
    );
    entered_rx.await.expect("the lane reached the store read");

    // The machine is now one that has devices and has given itself to nobody:
    // the device this lane was reading for is no longer in control.
    assert!(
        server.in_control("pair_taken_over"),
        "the fixture starts with nobody claiming an unpaired machine"
    );
    server.remember_device("pair_someone_else");
    assert!(
        !server.in_control("pair_taken_over"),
        "the machine now has a device and no controller"
    );
    release.send(()).expect("the read is still waiting");

    // The result is discarded and the lane survives: a takeover is not a failure
    // of the lane, so nothing may reach the wire and nothing may end.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        broker
            .published_on(&sessions_subject("pair_taken_over"))
            .is_empty(),
        "a catalogue read for a device that lost control was published"
    );
    assert!(
        !lane.is_finished(),
        "the lane ended instead of skipping a tick it cannot use"
    );

    lane.abort();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
    broker.shutdown();
}

/// A catalogue read that finishes after the reader declared a window is thrown
/// away, and the next tick is the connection's first packet.
///
/// `secure_ready` writes the declarations and then makes the channel
/// publishable, so a tick that read the flags *before* it can finish *after* it
/// and seal its packet with the key the new declaration installed. What that
/// delivers is the rows the previous declaration selected: the whole list, as a
/// windowed client's first packet. The rows are read with the declaration they
/// were selected under, and a packet is only sealed for a declaration that still
/// holds.
#[tokio::test]
async fn a_snapshot_that_finishes_after_the_declaration_moved_is_not_published() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_declared_late");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(
        json!([
            row("s1", 100, "s1", "w"),
            row("s2", 200, "s2", "w"),
            row("s3", 300, "s3", "w"),
        ]),
        "w",
    ));
    // The newest page of three roots holds two of them.
    *host.window_page.lock().unwrap() = Some((
        json!([row("s2", 200, "s2", "w"), row("s3", 300, "s3", "w")]),
        Some("cursor_a".to_string()),
        3,
    ));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    server
        .catalog_delta("pair_declared_late")
        .store(true, Ordering::Release);
    // The tick under test is inside the store read, which is the window the
    // declaration can land in.
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    *host.catalog_pause.lock().unwrap() = Some((entered, released));
    let client = async_nats::connect(broker.url())
        .await
        .expect("connect to the fixture broker");
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_declared_late",
        secure::Transport::legacy_fixture(),
    );
    entered_rx.await.expect("the lane reached the store read");

    // The client's `secure_ready` lands now: the rows it will not be sent are
    // already being read.
    server
        .catalog_window("pair_declared_late")
        .store(true, Ordering::Release);
    release.send(()).expect("the read is still waiting");

    // Whatever this connection is sent first is read under the window it
    // declared — not under the empty declaration the in-flight tick started
    // with.
    carried(&broker, &sessions_subject("pair_declared_late")).await;
    let published = broker.published_on(&sessions_subject("pair_declared_late"));
    let plain = future_remote_protocol::json::plain_json_bytes(&published[0].payload)
        .expect("the packet is JSON");
    let first: Value = serde_json::from_slice(&plain).expect("the packet is JSON");
    let rows: Vec<&str> = first["rows"]
        .as_array()
        .expect("a delta packet has rows")
        .iter()
        .filter_map(|row| row["sessionId"].as_str())
        .collect();
    assert_eq!(
        rows,
        ["s2", "s3"],
        "the first packet carries the rows the previous declaration selected: {first}"
    );
    assert_eq!(first["nextCursor"], "cursor_a", "{first}");
    assert_eq!(first["totalRoots"], json!(3), "{first}");
    assert!(
        !lane.is_finished(),
        "skipping a tick the declaration outran ended the lane"
    );

    lane.abort();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
    broker.shutdown();
}

/// A lane whose epoch had already moved when its first tick landed reads
/// nothing and ends.
///
/// This is the other half of a takeover: the generation that lost the machine
/// still holds a lane, and its registration must be refused rather than served
/// a catalogue the new controller is about to change. Refused means the lane has
/// no read at all, so it ends without publishing — the rebuild belongs to
/// whoever owns the new epoch.
#[tokio::test]
async fn a_lane_whose_epoch_already_moved_ends_before_reading() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_stale_epoch");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(json!([row("s1", 100, "s1", "w")]), "w"));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    let client = async_nats::connect(broker.url())
        .await
        .expect("connect to the fixture broker");
    // The generation captured this epoch, and the takeover landed before the
    // lane's first tick.
    let stale = server.access.current();
    server.access.invalidate(|| ());
    let lane = spawn_lane_at(
        &server,
        client.clone(),
        "pair_stale_epoch",
        secure::Transport::legacy_fixture(),
        stale,
    );
    ended(lane).await;
    assert!(
        broker
            .published_on(&sessions_subject("pair_stale_epoch"))
            .is_empty(),
        "a lane with a stale epoch published a catalogue anyway"
    );
    assert!(
        host.catalog_reads.lock().unwrap().is_empty(),
        "the stale lane read the store for a device that no longer controls it"
    );

    server.shutdown(Duration::from_secs(2)).await.unwrap();
    broker.shutdown();
}

/// A store that hands back a row which is not an object costs that row its
/// workspace dictionary entry and nothing else.///
/// The compactor skips it because there is nothing in it to rewrite, and the
/// packet still leaves with the rows that did make sense. The catalogue lane is
/// the boundary of whatever the store wrote; a malformed entry must not take the
/// lane down with it.
#[tokio::test]
async fn a_row_that_is_not_an_object_does_not_take_the_lane_down() {
    let broker = FakeBroker::start().await;
    let (_creds, _identity) = saved_pairing(&broker, "pair_odd_row");
    let host = Arc::new(MemoryHost::default());
    *host.directory.lock().unwrap() = Some(directory(
        json!([row("s1", 100, "s1", "w"), "not a row at all"]),
        "w",
    ));
    let server = Arc::new(Supervisor::new(host.clone(), Arc::new(BridgeExecutor)));
    server
        .catalog_delta("pair_odd_row")
        .store(true, Ordering::Release);
    let client = async_nats::connect(broker.url())
        .await
        .expect("connect to the fixture broker");
    let lane = spawn_lane(
        &server,
        client.clone(),
        "pair_odd_row",
        secure::Transport::legacy_fixture(),
    );
    carried(&broker, &sessions_subject("pair_odd_row")).await;
    assert!(
        !lane.is_finished(),
        "a store row that is not an object ended the catalogue lane"
    );

    lane.abort();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
    broker.shutdown();
}

/// A presence beat that lands after an earlier one failed reports the recovery,
/// and is not the end of the lane.
///
/// The beat that cannot be published ends its generation: one failed presence
/// publish means this connection's liveness is gone, and a retry on the same
/// socket would only report the same failure again. The recovery therefore
/// belongs to the *next* generation, whose first successful beat is the one
/// that can say the failure is over — which is exactly the line under test, and
/// the reason it cannot be reached from a single beat.
#[tokio::test]
async fn a_presence_beat_after_a_failed_one_reports_the_recovery() {
    let broker = FakeBroker::start().await;
    let host = Arc::new(MemoryHost::default());
    let server = Arc::new(Supervisor::new(host, Arc::new(BridgeExecutor)));
    let security = secure::Transport::legacy_fixture();

    // A beat on a connection whose relay is already gone: the publish is
    // refused, the episode is recorded, and the generation's beat ends there.
    let gone = bounded_client(&broker).await;
    relay_gone(&broker, &gone).await;
    let failed = tokio::spawn({
        let server = server.clone();
        let security = security.clone();
        async move {
            server
                .heartbeat_loop(
                    gone,
                    "pair_beat",
                    "bridge_beat",
                    security,
                    Duration::from_millis(10),
                )
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(30), failed)
        .await
        .expect("a beat that cannot be published kept retrying into a dead relay")
        .expect("the beat did not panic");

    // The next generation's beat, on a relay that answers: the first packet it
    // lands is the recovery, and the beats after it are ordinary liveness.
    let listening = FakeBroker::start().await;
    let live = async_nats::connect(listening.url())
        .await
        .expect("connect to the fixture broker");
    let beat = tokio::spawn({
        let server = server.clone();
        let security = security.clone();
        async move {
            server
                .heartbeat_loop(
                    live,
                    "pair_beat",
                    "bridge_beat",
                    security,
                    Duration::from_millis(10),
                )
                .await
        }
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while listening.published_on("p.pair_beat.presence").len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the beat after the failure never landed twice"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !beat.is_finished(),
        "a recovered beat ended the lane it belongs to"
    );

    beat.abort();
    server.shutdown(Duration::from_secs(2)).await.unwrap();
    listening.shutdown();
}
