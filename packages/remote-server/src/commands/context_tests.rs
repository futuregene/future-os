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
        Box::pin(async { Ok(()) })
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
