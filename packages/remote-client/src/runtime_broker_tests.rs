//! The controller runtime against a real desktop.
//!
//! `runtime_ownership_tests` proves the ownership bookkeeping with a host whose
//! addresses do not resolve; nothing in it can reach the code that actually
//! runs when a connection succeeds — the connect path's success half, the
//! presence beats, the event stream, the command lane. Those only execute
//! against a broker and a host that answers, which is what
//! [`crate::broker_fixture`] provides.
use crate::broker_fixture::{connected, Fixture, DESKTOP, PAIR};
use serde_json::json;
use std::time::Duration;

/// The connect path end to end: a book entry, a handshake, a live summary, and
/// the stream that makes pushes possible.
#[tokio::test]
async fn a_pairing_in_the_book_connects_and_is_reported_live() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    assert_eq!(client.summary.desktop_id, DESKTOP);
    assert_eq!(client.summary.pair_id, PAIR);
    assert!(client.summary.connected, "the handshake succeeded");
    assert_eq!(
        client.summary.bridge_instance_id.as_deref(),
        Some("bridge_fixture"),
        "the summary carries the generation the host reported"
    );
    assert!(
        client
            .summary
            .features
            .iter()
            .any(|f| f == "selective_events_v1"),
        "the confirmed capabilities reach the caller: {:?}",
        client.summary.features
    );
    assert!(
        client.summary.agent_available,
        "the host said its agent is reachable, and that is what the UI shows"
    );
    assert!(
        !client.summary.stopped,
        "nobody has asked for this host to stop"
    );
    assert!(client.summary.error.is_none());

    // The book's view agrees with the answer, and the live maps hold one of
    // each: a session, a stream, and no retry (a link that answered needs none).
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].connected);
    assert_eq!(client.client.live_count().await, 1);
    assert_eq!(client.client.stream_count().await, 1);
    assert_eq!(client.client.supervisor_count().await, 0);

    // The first pairing spends the invitation, so the store must have been told
    // to drop the secret — keeping it would leave a bearer credential on disk.
    assert_eq!(
        client.host.clears.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a consumed invitation is cleared from the book"
    );
    client.client.disconnect(DESKTOP).await;
}

/// `ensure_connected` answers a live host without a second handshake, and still
/// connects one that is not live.
#[tokio::test]
async fn a_live_host_is_not_reconnected_by_ensure_connected() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    let ready = fixture
        .desktop
        .commands()
        .iter()
        .filter(|(_, command)| command["type"] == "secure_ready")
        .count();

    let again = client
        .client
        .ensure_connected(DESKTOP)
        .await
        .expect("a live host answers from the live map");
    assert!(again.connected);
    assert_eq!(
        fixture
            .desktop
            .commands()
            .iter()
            .filter(|(_, command)| command["type"] == "secure_ready")
            .count(),
        ready,
        "the second call must not hand-shake again"
    );

    // A host the user stopped is not live, so the same call does connect it —
    // and connecting clears the stop, which is why the app's liveness pass can
    // use this and a deliberate stop still survives its own button.
    client.client.disconnect(DESKTOP).await;
    let back = client
        .client
        .ensure_connected(DESKTOP)
        .await
        .expect("a stopped host is brought back");
    assert!(back.connected);
    assert!(!back.stopped, "connecting clears the stop mark");
    client.client.disconnect(DESKTOP).await;
}

/// A connected client proves it is here on its own, and says goodbye when it
/// leaves.
#[tokio::test]
async fn a_live_client_beats_presence_and_says_goodbye() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    // The beat is a command on the host's own lane, so what the host recorded is
    // the evidence: a client that only *scheduled* a beat would have nothing
    // here.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !fixture
        .desktop
        .commands()
        .iter()
        .any(|(_, command)| command["type"] == "client_presence")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "no presence beat within the window; host saw {:?}",
            fixture
                .desktop
                .commands()
                .iter()
                .map(|(subject, _)| subject.clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    client.client.disconnect(DESKTOP).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !fixture
        .desktop
        .commands()
        .iter()
        .any(|(_, command)| command["type"] == "client_disconnect")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the user's stop is announced before the socket closes: {:?}",
            fixture
                .desktop
                .commands()
                .iter()
                .map(|(_, command)| command["type"].clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "client_disconnect"
                && command["reason"] == "disconnected"),
        "the goodbye names the reason the host needs to clear the row"
    );

    // The stop is recorded rather than merely forgotten, and the beat task stops
    // with the connection: no further beats reach the host.
    let listed = client.client.list().await.expect("the book reads");
    assert!(listed[0].stopped, "a deliberate stop is remembered");
    assert!(!listed[0].connected);
    let after = fixture.desktop.commands().len();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        fixture.desktop.commands().len(),
        after,
        "a stopped host is not still being told the client is here"
    );
}

/// Removing a pairing removes it locally first, then revokes it.
#[tokio::test]
async fn unpairing_drops_the_book_entry_and_revokes_the_grant() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;

    let failure = client
        .client
        .unpair(DESKTOP)
        .await
        .expect("the revoke is attempted and succeeds");
    assert!(
        failure.is_none(),
        "a working platform reports no revoke error"
    );
    assert_eq!(
        client
            .host
            .removes
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        client
            .host
            .revokes
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(
        client
            .client
            .list()
            .await
            .expect("the book reads")
            .is_empty(),
        "the host is gone from the book"
    );
    assert_eq!(client.client.live_count().await, 0);

    // And it is not connectable any more: the pairing it would need is gone.
    let error = client.client.connect(DESKTOP).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "peer_not_paired",
        "connecting an unpaired host reports the missing pairing"
    );
}

/// A label the user set is carried in the summary, and reaches the store.
#[tokio::test]
async fn a_label_reaches_the_summary_and_the_store() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    client
        .client
        .set_label(DESKTOP, Some("Studio"), Some("monitor"))
        .expect("the host records the label");
    let listed = client.client.list().await.expect("the book reads");
    assert_eq!(listed[0].name.as_deref(), Some("Studio"));
    assert_eq!(listed[0].icon.as_deref(), Some("monitor"));
    assert_eq!(
        client.host.labels.lock().unwrap().as_slice(),
        &[(
            DESKTOP.to_string(),
            Some("Studio".into()),
            Some("monitor".into())
        )]
    );
    client.client.disconnect(DESKTOP).await;
}

/// A command's reply is stamped with the host it came from, so a merged list
/// can route a click back.
#[tokio::test]
async fn catalogue_reads_are_stamped_with_their_host() {
    let fixture = Fixture::with_handler(|_, _, command| match command["type"].as_str() {
        Some("list_sessions") => Some(json!({ "sessions": [], "totalRoots": 0 })),
        Some("list_workspaces") => Some(json!({ "workspaces": [] })),
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;

    let sessions = client
        .client
        .sessions(DESKTOP)
        .await
        .expect("the host answers the catalogue");
    assert_eq!(sessions["desktopId"], json!(DESKTOP));

    let page = client
        .client
        .sessions_page(DESKTOP, Some("cursor_2"))
        .await
        .expect("a later page is answered");
    assert_eq!(page["desktopId"], json!(DESKTOP));

    let workspaces = client
        .client
        .workspaces(DESKTOP)
        .await
        .expect("the host answers the workspace list");
    assert_eq!(workspaces["desktopId"], json!(DESKTOP));

    // What the client put on the wire: the window's own page size, the cursor a
    // caller passed, and `chunkedRead` on every page-producing command — the
    // client declares it, not the caller.
    let sent: Vec<_> = fixture
        .desktop
        .commands()
        .into_iter()
        .filter(|(_, command)| {
            matches!(
                command["type"].as_str(),
                Some("list_sessions") | Some("list_workspaces")
            )
        })
        .map(|(_, command)| command)
        .collect();
    assert_eq!(sent.len(), 3, "one command per read: {sent:?}");
    assert_eq!(sent[0]["chunkedRead"], json!(true));
    assert!(
        sent[1]["cursor"] == json!("cursor_2"),
        "the caller's cursor is passed through: {:?}",
        sent[1]
    );
    assert_eq!(
        sent[0]["limit"],
        json!(future_remote_protocol::CATALOG_WINDOW_ROOTS)
    );
    client.client.disconnect(DESKTOP).await;
}

/// Opening a conversation moves the events lane, and closing it moves it back.
#[tokio::test]
async fn the_visible_conversation_moves_the_events_lane() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    assert_eq!(
        fixture.broker.subscriptions(&format!("p.{PAIR}.evt.>")),
        1,
        "a fresh connection reads the wide lane"
    );

    client
        .client
        .set_visible_session(DESKTOP, Some("sess_7"))
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while fixture
        .broker
        .subscriptions(&format!("p.{PAIR}.evt.sess_7"))
        == 0
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the lane did not narrow; subscriptions: {:?}",
            fixture.broker.subscriptions(&format!("p.{PAIR}.evt.>"))
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The same call with the same value changes nothing at all: a re-rendering
    // view must not churn the subscription (pushes published between a drop and
    // re-open would be lost).
    let before = fixture
        .broker
        .subscriptions(&format!("p.{PAIR}.evt.sess_7"));
    client
        .client
        .set_visible_session(DESKTOP, Some("sess_7"))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        fixture
            .broker
            .subscriptions(&format!("p.{PAIR}.evt.sess_7")),
        before
    );

    client.client.set_visible_session(DESKTOP, None).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while fixture.broker.subscriptions(&format!("p.{PAIR}.evt.>")) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the lane did not widen again"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    client.client.disconnect(DESKTOP).await;
}

/// A request on a live connection is answered, and its transport lane stamp
/// names the conversation it belongs to.
#[tokio::test]
async fn a_request_is_answered_on_the_live_connection() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "get_status").then(|| json!({ "ok": true }))
    })
    .await;
    let client = connected(&fixture).await;
    let reply = client
        .client
        .request(
            DESKTOP,
            json!({ "type": "get_status", "sessionId": "sess_9" }),
            "sess_9",
        )
        .await
        .expect("the host answers");
    assert_eq!(reply["ok"], json!(true));
    let sent = fixture
        .desktop
        .commands()
        .into_iter()
        .find(|(_, command)| command["type"] == "get_status")
        .expect("the command reached the host");
    assert_eq!(
        sent.0, "p.pair_1.cmd.sess_9",
        "a command with a sessionId is routed on that conversation's lane"
    );
    assert_eq!(
        sent.1["id"],
        json!("cmd_fixture"),
        "the caller's id is attached"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A transfer request on a connection that has been replaced is refused
/// instead of applied to the wrong generation.
#[tokio::test]
async fn a_transfer_request_on_a_replaced_connection_is_refused() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request_for_transfer(
            DESKTOP,
            u64::MAX,
            json!({ "type": "download_prepare" }),
            "list",
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "peer_not_connected");
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .all(|(_, command)| command["type"] != "download_prepare"),
        "a stale transfer must not reach the host"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A second connect replaces the generation, and the one it replaced is closed.
///
/// Connecting is not refused while the host is live — the UI's button and the
/// app's own liveness pass both reach it — so the swap has to retire what it
/// displaces: the old socket belongs to a grant this handshake supersedes, and a
/// socket nothing closes sits half-open until the process ends. Both halves are
/// observable from the host's side: one subscription on the lane, one delivery
/// per push.
#[tokio::test]
async fn a_second_connect_retires_the_generation_it_replaced() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    let evt_lane = format!("p.{PAIR}.evt.>");

    let summary = client
        .client
        .connect(DESKTOP)
        .await
        .expect("the host serves the phone a second time");
    assert!(summary.connected);
    fixture
        .broker
        .wait_for_sub(&evt_lane, Duration::from_secs(5))
        .await;
    assert_eq!(
        fixture.broker.subscriptions(&evt_lane),
        1,
        "the retired socket must not hold a subscription of its own"
    );

    fixture
        .desktop
        .push(
            &format!("p.{PAIR}.evt.sess_1"),
            &json!({ "type": "text", "text": "once" }),
        )
        .await;
    let event = crate::broker_fixture::wait_for(
        &client.seen,
        |event| event.payload["text"] == json!("once"),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(event.desktop_id, DESKTOP);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let deliveries = client
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.payload["text"] == json!("once"))
        .count();
    assert_eq!(deliveries, 1, "one push, one generation: {deliveries}");
    client.client.disconnect(DESKTOP).await;
}

/// A connection made without an emitter answers commands and installs no push
/// stream.
///
/// The internal entries (`ensure_connected`, a supervisor's resume) hand no
/// emitter: nothing on this side is listening for pushes, and a lane nobody
/// reads is a subscription the host pays for on every generation. The command
/// lane is unaffected — that is what makes such a connection useful at all.
#[tokio::test]
async fn a_connection_without_an_emitter_installs_no_push_stream() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let summary = client
        .connect(DESKTOP)
        .await
        .expect("the fixture host serves the phone");
    assert!(summary.connected);

    let evt_lane = format!("p.{PAIR}.evt.>");
    let state_lane = format!("p.{PAIR}.state.>");
    assert_eq!(
        fixture.broker.subscriptions(&evt_lane),
        0,
        "no emitter, no event lane"
    );
    assert_eq!(
        fixture.broker.subscriptions(&state_lane),
        0,
        "no emitter, no state lane"
    );

    let reply = client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .expect("commands are answered on a connection with no emitter");
    assert_eq!(reply["served"], json!(true));
    client.disconnect(DESKTOP).await;
}

/// A store whose device seed cannot be read is refused by name, before a socket
/// is opened.
///
/// The seed is the device's identity: an unreadable one cannot sign a nonce, so
/// the failure has to be the store's (and name what is wrong with it) rather than
/// a generic handshake refusal the user would read as "the desktop said no".
#[tokio::test]
async fn an_unreadable_device_seed_is_refused_before_the_handshake() {
    let fixture = Fixture::start().await;
    let (client, host) = fixture.client();
    for record in &mut host.book.lock().unwrap().peers {
        record.creds.nkey_seed = "not-a-seed".to_string();
    }
    let error = client
        .connect(DESKTOP)
        .await
        .expect_err("a seed that cannot be read cannot connect");
    assert!(
        error.to_string().contains("Invalid stored device NKey"),
        "the store's own words: {error}"
    );
    assert!(
        fixture.broker.presented_jwts().is_empty(),
        "no socket is opened for a device that cannot sign"
    );
}
