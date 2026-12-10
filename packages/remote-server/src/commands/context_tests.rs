//! Independent endpoint-context checks; no application runtime or network.
use super::*;
use crate::{lifecycle::AccessEpoch, secure::HandshakeHost};

#[derive(Default)]
struct MemoryRuntime {
    access: AccessEpoch,
    coalesce: Arc<AtomicBool>,
    activity: Arc<AtomicBool>,
    lean: Arc<AtomicBool>,
    segmented: Arc<AtomicBool>,
    identity: Arc<Mutex<Option<crate::types::ClientIdentity>>>,
    link: Arc<crate::supervisor::ClientLink>,
    gzip: bool,
    /// How many times the unpair reached this runtime's book.
    unpairs: std::sync::atomic::AtomicUsize,
    /// Whether that book refuses the write, as a store that cannot be reached
    /// does.
    unpair_fails: bool,
}
impl HandshakeHost for MemoryRuntime {
    fn save_binding(&self, _: &crate::PairingCreds) -> Result<(), crate::Error> {
        Ok(())
    }
    fn presence(&self, pair: &str, bridge: &str) -> Value {
        json!({"pairId": pair, "bridgeInstanceId": bridge, "online": true})
    }
}
impl CommandRuntime for MemoryRuntime {
    fn access(&self) -> &AccessEpoch {
        &self.access
    }
    fn client_identity(&self, _: &str) -> Option<Arc<Mutex<Option<crate::types::ClientIdentity>>>> {
        Some(self.identity.clone())
    }
    fn client_link(&self, _: &str) -> Option<Arc<crate::supervisor::ClientLink>> {
        Some(self.link.clone())
    }
    fn client_left(&self, _: &str) {}
    fn coalesce_events(&self, _: &str) -> Arc<AtomicBool> {
        self.coalesce.clone()
    }
    fn catalog_activity(&self, _: &str) -> Arc<AtomicBool> {
        self.activity.clone()
    }
    fn lean_events(&self, _: &str) -> Arc<AtomicBool> {
        self.lean.clone()
    }
    fn segmented_content(&self, _: &str) -> Arc<AtomicBool> {
        self.segmented.clone()
    }
    fn in_control(&self, _: &str) -> bool {
        true
    }
    fn alone_and_unowned(&self, _: &str) -> bool {
        false
    }
    fn held_by_another(&self, _: &str) -> bool {
        false
    }
    fn claim_control_soon(&self, _: &str, _: Option<u64>) -> Option<String> {
        None
    }
    fn light_presence(&self, pair: &str, bridge: &str) -> Value {
        self.presence(pair, bridge)
    }
    fn publish_control(&self, _: &str, _: &str) {}
    fn unpair_slot<'a>(
        &'a self,
        _: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<(), crate::Error>> {
        Box::pin(async move {
            self.unpairs.fetch_add(1, Ordering::AcqRel);
            if self.unpair_fails {
                return Err(crate::Error::Message("the book is unreachable".into()));
            }
            Ok(())
        })
    }
    fn gzip_override(&self) -> bool {
        self.gzip
    }
    fn spawn(&self, future: futures::future::BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
}
struct NoBusiness;
impl BusinessHost for NoBusiness {
    fn execute<'a>(
        &'a self,
        _: IncomingCmd,
        reply: &'a dyn ReplySink,
    ) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            reply
                .send(false, Value::Null, Some("unused fixture business".into()))
                .await;
        })
    }
}
fn endpoint(runtime: Arc<MemoryRuntime>) -> HandshakeState {
    let creds = crate::PairingCreds {
        handshake_version: 2,
        secure: Some(crate::secure::PairingIdentity::new(i64::MAX).unwrap()),
        pair_id: "pair_fixture".into(),
        desktop_id: "desktop_fixture".into(),
        nkey_seed: "unused fixture".into(),
        user_jwt: "unused fixture".into(),
        nats_url: "tls://relay.invalid".into(),
        nats_ws_url: "wss://relay.invalid".into(),
        jwt_expires_at: i64::MAX,
        control_url: None,
    };
    let epoch = runtime.access.current();
    HandshakeState::new(
        creds,
        Arc::new(AtomicBool::new(true)),
        "bridge_fixture".into(),
        CommandServices {
            runtime,
            business: Arc::new(NoBusiness),
            reply_ttl: Duration::from_secs(600),
        },
    )
    .with_access(epoch)
}

#[test]
fn runtime_instances_isolate_access_identity_and_declared_capabilities() {
    let first = Arc::new(MemoryRuntime::default());
    let second = Arc::new(MemoryRuntime::default());
    let a = endpoint(first.clone());
    let b = endpoint(second.clone());
    apply_declared_features(
        &a,
        "pair_fixture",
        &[
            future_remote_protocol::EVENT_COALESCING_FEATURE.into(),
            future_remote_protocol::CATALOG_ACTIVITY_FEATURE.into(),
            future_remote_protocol::LEAN_EVENTS_FEATURE.into(),
            future_remote_protocol::SEGMENTED_CONTENT_FEATURE.into(),
            REPLY_GZIP_FEATURE.into(),
            "future_unknown_capability".into(),
        ],
    );
    assert!(first.coalesce.load(Ordering::Acquire));
    assert!(first.activity.load(Ordering::Acquire));
    assert!(first.lean.load(Ordering::Acquire));
    assert!(first.segmented.load(Ordering::Acquire));
    assert!(a.segmented_content.load(Ordering::Acquire));
    assert!(!second.segmented.load(Ordering::Acquire));
    assert!(!b.segmented_content.load(Ordering::Acquire));
    assert!(a.gzip_replies.load(Ordering::Acquire));
    assert!(!second.coalesce.load(Ordering::Acquire));
    assert!(!second.activity.load(Ordering::Acquire));
    assert!(!second.lean.load(Ordering::Acquire));
    assert!(!b.gzip_replies.load(Ordering::Acquire));
    record_client_identity(
        first.as_ref(),
        "pair_fixture",
        &IncomingCmd {
            device_name: " fixture controller ".into(),
            device_kind: "future_kind".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        first.identity.lock().unwrap().as_ref().unwrap().name,
        "fixture controller"
    );
    assert!(second.identity.lock().unwrap().is_none());
    apply_declared_features(&a, "pair_fixture", &[]);
    assert!(!first.coalesce.load(Ordering::Acquire));
    assert!(!first.activity.load(Ordering::Acquire));
    assert!(!first.lean.load(Ordering::Acquire));
    assert!(!first.segmented.load(Ordering::Acquire));
    assert!(!a.segmented_content.load(Ordering::Acquire));
    assert!(!a.gzip_replies.load(Ordering::Acquire));
    first.access.invalidate(|| {});
    assert!(!a.access_current());
    assert!(b.access_current());
}

/// The device list names a device by what it declared, and the page has wording
/// of its own for one that declared nothing. A declaration the wire mangled has
/// to leave that slot empty — otherwise the leftovers are rendered as the
/// device's name (`FutureOS Desktop (␦␦␦␦␦␦ļ␦)` was a real one), which names
/// the machine worse than "unknown" does.
///
/// Through the call site rather than the pure rule: what matters is the slot the
/// status page reads.
#[test]
fn a_mangled_declaration_leaves_the_device_unnamed() {
    let runtime = Arc::new(MemoryRuntime::default());
    record_client_identity(
        runtime.as_ref(),
        "pair_fixture",
        &IncomingCmd {
            device_name:
                "FutureOS Desktop (\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{13c}\u{fffd})"
                    .into(),
            device_kind: "desktop".into(),
            ..Default::default()
        },
    );
    assert!(runtime.identity.lock().unwrap().is_none());
}

#[test]
fn operator_gzip_is_scoped_to_the_runtime_serving_the_request() {
    let compress: Arc<dyn CommandRuntime> = Arc::new(MemoryRuntime {
        gzip: true,
        ..Default::default()
    });
    let plain: Arc<dyn CommandRuntime> = Arc::new(MemoryRuntime::default());
    let body = json!({"data": "fixture text ".repeat(10_000)});
    let expected = serde_json::to_vec(&body).unwrap();
    assert!(COMMAND_RUNTIME
        .sync_scope(compress, || encode_reply_payload(&body))
        .starts_with(&[0x1f, 0x8b]));
    assert_eq!(
        COMMAND_RUNTIME.sync_scope(plain, || encode_reply_payload(&body)),
        expected
    );
    assert_eq!(encode_reply_payload(&body), expected);
    assert!(!remote_json_gzip_enabled());
}

// Legacy connections must retain the same default and shared permission reset.
fn legacy_gzip_endpoint() -> HandshakeState {
    let runtime = Arc::new(MemoryRuntime::default());
    HandshakeState::new(
        crate::PairingCreds {
            handshake_version: 1,
            secure: None,
            pair_id: "pair_gzip_fixture".into(),
            desktop_id: "desktop_gzip_fixture".into(),
            nkey_seed: nkeys::KeyPair::new_user().seed().unwrap(),
            user_jwt: "unused fixture".into(),
            nats_url: "nats://127.0.0.1:1".into(),
            nats_ws_url: "ws://127.0.0.1:1".into(),
            jwt_expires_at: i64::MAX,
            control_url: None,
        },
        Arc::new(AtomicBool::new(true)),
        "bridge_test".into(),
        CommandServices {
            runtime,
            business: Arc::new(NoBusiness),
            reply_ttl: Duration::from_secs(600),
        },
    )
}

#[test]
fn gzip_follows_the_per_connection_capability() {
    let body = json!({ "entries": ["repeated history ".repeat(8_000)] });
    let plain = serde_json::to_vec(&body).unwrap();

    let handshake = legacy_gzip_endpoint();
    assert!(
        !handshake.gzip_replies.load(Ordering::Acquire),
        "a connection that never declares the capability is not gzipped"
    );

    // A command served on a connection that declared it is compressed.
    let declared = test_support::with_gzip(true, || encode_reply_payload(&body));
    assert!(declared.starts_with(&[0x1f, 0x8b]));
    assert!(declared.len() < plain.len() / 4);

    // A connection that did not declare it still gets plain JSON, even
    // while another connection on this process receives gzip.
    let silent = test_support::with_gzip(false, || encode_reply_payload(&body));
    assert_eq!(silent, plain);

    // Outside any command there is no permission: default to plain JSON.
    assert!(!reply_gzip_allowed());
    assert_eq!(encode_reply_payload(&body), plain);
}

#[test]
fn clearing_the_capability_reaches_the_loop_copy() {
    let handshake = legacy_gzip_endpoint();
    // A declaring client connects and turns gzip on.
    handshake.gzip_replies.store(true, Ordering::Release);
    // The loop receives a clone, exactly as `build_transport` hands it over.
    let loop_copy = handshake.clone();
    assert!(loop_copy.gzip_replies.load(Ordering::Acquire));
    // The next connection's own `secure_ready` overwrites it — an empty
    // declaration included — before it can send business commands.
    handshake.gzip_replies.store(false, Ordering::Release);
    assert!(
        !loop_copy.gzip_replies.load(Ordering::Acquire),
        "the reset must be visible to a loop holding a clone"
    );
    assert!(
        !test_support::with_gzip(loop_copy.gzip_replies.load(Ordering::Acquire), || {
            encode_reply_payload(&json!({ "entries": ["x".repeat(40_000)] }))
        })
        .starts_with(&[0x1f, 0x8b])
    );
}

/// The single-flight cache's "is this still executing?" question, in both of the
/// two states that mean yes.
///
/// A retried command id must not replace a slot whose first delivery is still
/// running (`prompt` can outlast a reply TTL), and the executing delivery holds
/// the response mutex across the command — so a *held* lock and an *unfilled*
/// slot are the same answer. Only a filled, released slot means done.
#[test]
fn an_in_flight_reply_is_held_until_its_execution_finishes() {
    let response = Arc::new(tokio::sync::Mutex::new(None));
    let slot = CachedReply {
        request: json!({ "type": "prompt" }),
        response: response.clone(),
        expires_at: std::time::Instant::now(),
    };
    // A slot that has not been filled yet belongs to a delivery that is running.
    assert!(slot.in_flight());

    // Once the executing delivery fills it and releases the mutex, it is done.
    *response.try_lock().expect("nobody holds the fresh slot") = Some(b"answer".to_vec());
    assert!(
        !slot.in_flight(),
        "a filled, released slot is not in flight"
    );

    // A delivery holds the mutex across the command: the slot is still running
    // even though a previous answer is already in it.
    let held = response.try_lock().expect("the slot is released");
    assert!(
        slot.in_flight(),
        "a held response mutex means an execution is still running"
    );
    drop(held);
}

/// The lanes a runtime may leave unimplemented keep the legacy answer, so a
/// fixture or a host that reports none is not silently given a different one.
#[test]
fn a_runtime_without_an_optional_lane_keeps_the_legacy_answer() {
    let runtime = MemoryRuntime::default();
    // The default is a no-op: recording a device on a runtime that keeps no such
    // record must not invent one.
    runtime.note_client_device("pair_fixture", "dev_fixture");
    // A runtime with no catalogue to offer answers a controller with the light
    // presence, not with a made-up directory.
    let presence = runtime.controller_presence("pair_fixture", "bridge_fixture");
    assert_eq!(presence["pairId"], json!("pair_fixture"));
    assert_eq!(presence["bridgeInstanceId"], json!("bridge_fixture"));
    assert_eq!(presence["online"], json!(true));

    let handshake = endpoint(Arc::new(runtime));
    assert_eq!(handshake.credentials().pair_id, "pair_fixture");
    assert_eq!(handshake.credentials().desktop_id, "desktop_fixture");
}

/// The phone's unpair request destroys something, so it runs detached from the
/// acknowledgement and has to decide *when* it may run.
///
/// Two states, both asserted on the receiving side of the book rather than on a
/// return value: an epoch that went away between the acknowledgement and this
/// task drops the request, and the epoch it was built with lets it through.
/// Racing a detached task against `stop()` cannot choose which side runs first.
#[tokio::test]
async fn an_unpair_finishing_after_its_epoch_went_away_never_reaches_the_book() {
    let runtime = Arc::new(MemoryRuntime::default());
    let handshake = endpoint(runtime.clone());
    // What `stop()` does to the generation while the reply is in flight.
    runtime.access.invalidate(|| ());
    super::finish_phone_unpair(handshake, "pair_fixture".into()).await;
    assert_eq!(
        runtime.unpairs.load(Ordering::Acquire),
        0,
        "a request from a torn-down generation must not unpair a device the user still holds"
    );

    // The control: the same call under the epoch it was built with does unpair,
    // so the assertion above is about the guard and not about a broken book.
    let live = Arc::new(MemoryRuntime::default());
    let handshake = endpoint(live.clone());
    super::finish_phone_unpair(handshake, "pair_fixture".into()).await;
    assert_eq!(live.unpairs.load(Ordering::Acquire), 1);
}

/// A book that refuses the write is answered on the phone, logged here, and not
/// retried: the device asked once, and the failure is the store's to report.
#[tokio::test]
async fn an_unpair_the_book_refuses_is_logged_once_and_not_retried() {
    let runtime = Arc::new(MemoryRuntime {
        unpair_fails: true,
        ..Default::default()
    });
    let epoch = runtime.access.current();
    let handshake = endpoint(runtime.clone());
    super::finish_phone_unpair(handshake, "pair_fixture".into()).await;
    assert_eq!(runtime.unpairs.load(Ordering::Acquire), 1);
    // The epoch is untouched: a refused write is not a torn-down generation, and
    // the next command from this device must still be admitted.
    assert_eq!(runtime.access.current(), epoch);
}

/// A pairing record whose NKey seed cannot be read is refused before anything is
/// minted, and the phone is told what failed.
///
/// This is the corrupted-store state: `InvitationKey::of` answers `None` for the
/// same record, so no invitation names a key this bridge could prove. The reply
/// is the seed refusal, not the field-by-field mismatch a client sees.
#[tokio::test]
async fn a_handshake_for_a_pairing_whose_seed_is_unreadable_is_refused_by_name() {
    let broker = crate::fake_broker::FakeBroker::start().await;
    let client = async_nats::connect(broker.url())
        .await
        .expect("the fixture broker accepts a client");
    let handshake = endpoint(Arc::new(MemoryRuntime::default()));
    let reply_subject = "reply.seed_refused";
    let msg = async_nats::Message {
        subject: "p.pair_fixture.cmd.handshake".into(),
        reply: Some(reply_subject.into()),
        payload: Vec::new().into(),
        headers: None,
        status: None,
        description: None,
        length: 0,
    };
    let cmd = IncomingCmd {
        cmd_type: "pair_handshake".into(),
        ..Default::default()
    };
    super::handle_pair_handshake(&client, &msg, &cmd, &handshake).await;

    let published = broker
        .await_publish(reply_subject, |_| true, std::time::Duration::from_secs(5))
        .await;
    let body: Value = serde_json::from_slice(&published.payload).expect("a JSON reply");
    assert_eq!(body["success"], json!(false), "got: {body}");
    let error = body["error"].as_str().unwrap_or_default();
    assert!(!error.is_empty(), "the refusal names its cause: {body}");
    assert_ne!(
        error, "pairing_identity_mismatch",
        "this is the seed check, not a field mismatch: {body}"
    );
    // Nothing was offered as a challenge: no desktop nonce was minted.
    assert_eq!(body["data"], Value::Null);
}

/// The two bounds a read page has to fit, measured at both edges.
///
/// A page carries its bytes outside the JSON as a frame, and the frame has its
/// own bound (`MAX_REMOTE_JSON_BYTES`, 8 MiB). Past it the sink keeps the
/// carrier "every client can decode" — the base64 envelope — which is why that
/// fallback exists at all. This test pins all three states on the wire:
///
/// * a frame-sized page travels as one frame;
/// * a page bigger than the frame bound is not sent as a frame (the fallback
///   runs) — and the reply is the carrier's own named refusal, because the
///   *reply* budget (`MAX_PLAINTEXT`, 1 MiB) is eight times tighter than the
///   frame bound, so a page that overflows the frame can never be delivered by
///   either carrier;
/// * the middle case proves that ordering rather than asserting it: a 2 MiB body
///   builds a frame fine and is still refused by name, so the frame bound is
///   never the binding one for a page that could be sent.
#[tokio::test]
async fn a_page_past_the_frame_bound_falls_back_to_the_named_refusal() {
    let broker = crate::fake_broker::FakeBroker::start().await;
    let client = async_nats::connect(broker.url())
        .await
        .expect("the fixture broker accepts a client");
    let reply_subject = "reply.large_page";
    let msg = async_nats::Message {
        subject: "p.pair_fixture.cmd.read".into(),
        reply: Some(reply_subject.into()),
        payload: Vec::new().into(),
        headers: None,
        status: None,
        description: None,
        length: 0,
    };
    let header = json!({
        "readChunk": { "id": "read_a", "offset": 0, "nextOffset": 5, "totalBytes": 9 },
    });
    let sink = super::NatsReply {
        client: &client,
        msg: &msg,
        binary_pages: true,
    };

    // 1. The control: a frame-sized page is published as a frame, so what follows
    //    is about the bounds and not about the sink's wiring.
    sink.send_binary(header.clone(), b"hello".to_vec()).await;
    let small = broker
        .await_publish(
            reply_subject,
            |published| future_remote_protocol::json::looks_like_binary_frame(&published.payload),
            std::time::Duration::from_secs(5),
        )
        .await;
    assert!(
        future_remote_protocol::json::looks_like_binary_frame(&small.payload),
        "a frame-sized page travels as a frame"
    );

    // 2. A body the frame carries but the reply budget does not: the frame is
    //    built, and the reply is refused by name.
    let middle = vec![0u8; 2 * 1024 * 1024];
    assert!(
        future_remote_protocol::json::encode_binary_frame(b"{}", &middle).is_ok(),
        "2 MiB is inside the frame bound, so the bound is not what refuses it"
    );
    sink.send_binary(header.clone(), middle).await;
    let refused = broker
        .await_publish(
            reply_subject,
            |published| !future_remote_protocol::json::looks_like_binary_frame(&published.payload),
            std::time::Duration::from_secs(5),
        )
        .await;
    let body: Value = serde_json::from_slice(&refused.payload).expect("a JSON envelope");
    assert_eq!(
        body["error"],
        json!("remote_reply_too_large"),
        "the reply budget refuses a page the frame could carry: {body}"
    );

    // 3. Past the frame bound the fallback runs instead of a frame the client
    //    could not read — and its carrier is answered by the same budget.
    let oversized = vec![0u8; future_remote_protocol::json::MAX_REMOTE_JSON_BYTES + 1];
    assert!(
        future_remote_protocol::json::encode_binary_frame(b"{}", &oversized).is_err(),
        "the body alone overflows the frame bound"
    );
    sink.send_binary(header, oversized).await;
    // The two refusals are byte-identical, so the arrival count is what
    // distinguishes them: the third page is the one the fallback answered.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while broker.published_on(reply_subject).len() < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "the oversized page is answered within the guard"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let fallback = broker
        .last_on(reply_subject)
        .expect("the oversized page is published too");
    assert!(
        !future_remote_protocol::json::looks_like_binary_frame(&fallback.payload),
        "a page past the frame bound must not be sent as a frame"
    );
    let body: Value = serde_json::from_slice(&fallback.payload).expect("a JSON envelope");
    assert_eq!(
        body["error"],
        json!("remote_reply_too_large"),
        "the base64 carrier is four thirds the body and cannot fit where the frame did not: {body}"
    );
}
