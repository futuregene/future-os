//! CDP transport — port of `cli/src/browser/chromium/cdp-transport.ts`.
//!
//! `WebSocketTransport` wraps a tokio-tungstenite WebSocket. A single
//! reader task fans inbound text frames and close events out to a broadcast
//! channel (multiple subscribers = the CdpConnection dispatch loop and any
//! test observers), and — because that channel is a bounded ring that drops
//! what it cannot hold — also to a lossless lane for the frames that a
//! dropped copy would turn into a timeout (see [`WebSocketTransport::take_reply_lane`]).
//! `close()` is bounded so a Chrome that never completes the close handshake
//! cannot hang the CLI.

use crate::browser::target::SocketSpec;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::WebSocketStream;

/// Transport event — an inbound text frame or a close notification.
#[derive(Debug, Clone)]
pub enum TransportEvent {
    /// Inbound CDP message (JSON text).
    Message(String),
    /// Connection closed (Some(reason) on close/error).
    Close(Option<String>),
}

/// `WebSocketTransport` — production transport over tokio-tungstenite.
pub struct WebSocketTransport {
    sink: mpsc::UnboundedSender<Message>,
    closed: Arc<AtomicBool>,
    events: broadcast::Sender<TransportEvent>,
    /// The lossless reply lane's receiving half, taken once by the connection
    /// that owns this transport. See [`Self::take_reply_lane`].
    replies: Mutex<Option<mpsc::UnboundedReceiver<TransportEvent>>>,
    /// Kept alive so the runtime keeps the reader/writer tasks running while
    /// the transport lives.
    _tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl WebSocketTransport {
    /// Connect to a `ws(s)://` CDP endpoint over TCP. Resolves once the
    /// WebSocket handshake completes; bounded by `timeout_ms`.
    pub async fn connect(url: &str, timeout_ms: u64) -> Result<Self, String> {
        let ws = tokio::time::timeout(
            std::time::Duration::from_millis(timeout_ms),
            tokio_tungstenite::connect_async(url),
        )
        .await
        .map_err(|_| format!("WebSocket connection timeout: {url}"))?
        .map_err(|e| format!("WebSocket connection failed: {e}"))?
        .0;
        Ok(Self::from_stream(ws))
    }

    /// Connect to a CDP endpoint that lives on a local socket.
    ///
    /// `path` is the URL **path** from `/json/version` (`/devtools/browser/<id>`),
    /// not a full URL: a socket endpoint has no host, so the request is built
    /// against a loopback authority purely so the handshake has a well-formed
    /// `Host` header. Chrome's DevTools server accepts `localhost` — and would
    /// reject a non-loopback host, which is its DNS-rebinding guard.
    #[cfg(unix)]
    pub async fn connect_over_socket(
        spec: &SocketSpec,
        path: &str,
        timeout_ms: u64,
    ) -> Result<Self, String> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let attempt = async {
            let stream = spec.connect().await?;
            let request = format!("ws://localhost{path}")
                .into_client_request()
                .map_err(|e| format!("WebSocket request over socket {spec} is invalid: {e}"))?;
            let (ws, _) = tokio_tungstenite::client_async(request, stream)
                .await
                .map_err(|e| format!("WebSocket connection over socket {spec} failed: {e}"))?;
            Ok::<_, String>(ws)
        };

        let ws = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), attempt)
            .await
            .map_err(|_| format!("WebSocket connection timeout over socket {spec}"))??;
        Ok(Self::from_stream(ws))
    }

    /// A socket endpoint on a platform without Unix sockets is a clear error,
    /// not a silent fallback to TCP (which would drive the wrong browser).
    #[cfg(not(unix))]
    pub async fn connect_over_socket(
        spec: &SocketSpec,
        _path: &str,
        _timeout_ms: u64,
    ) -> Result<Self, String> {
        Err(format!(
            "browser endpoint {spec} is a socket, which needs a Unix-like platform; this build cannot connect to it"
        ))
    }

    /// Wrap an already-connected WebSocket stream.
    ///
    /// Generic over the byte stream so the same transport serves a TCP socket
    /// and a Unix socket; only the handshake differs.
    pub fn from_stream<S>(ws: WebSocketStream<S>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sink, mut stream) = ws.split();
        let (sink_tx, mut sink_rx) = mpsc::unbounded_channel::<Message>();
        let (events_tx, _) = broadcast::channel::<TransportEvent>(1024);
        // Command replies and the close notice also travel this lane: the ring
        // above is bounded and drops the oldest frames when a receiver falls
        // behind, which is fine for events but turns an *answered* command into
        // a timeout once its reply is the frame that got dropped. A browser
        // that pushes a burst larger than the ring while a command is in flight
        // does exactly that (`dispatch_loop_survives_lagged_broadcast`).
        let (reply_tx, reply_rx) = mpsc::unbounded_channel::<TransportEvent>();
        let closed = Arc::new(AtomicBool::new(false));

        // Writer task: forwards queued frames to the socket.
        let writer = tokio::spawn(async move {
            while let Some(msg) = sink_rx.recv().await {
                if sink.send(msg).await.is_err() {
                    break;
                }
            }
        });

        // Reader task: forwards text frames, notifies close.
        let reader_closed = closed.clone();
        let reader_events = events_tx.clone();
        let reader_replies = reply_tx.clone();
        let reader = tokio::spawn(async move {
            loop {
                match stream.next().await {
                    Some(Ok(Message::Text(text))) => {
                        let text = text.to_string();
                        if answers_a_command(&text) {
                            let _ = reader_replies.send(TransportEvent::Message(text.clone()));
                        }
                        if reader_events.send(TransportEvent::Message(text)).is_err() {
                            break; // no subscribers left
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        let close = TransportEvent::Close(Some("closed".to_string()));
                        let _ = reader_replies.send(close.clone());
                        let _ = reader_events.send(close);
                        break;
                    }
                    Some(Ok(_)) => continue, // binary/ping/pong — ignore
                    Some(Err(e)) => {
                        let close = TransportEvent::Close(Some(format!("WebSocket error: {e}")));
                        let _ = reader_replies.send(close.clone());
                        let _ = reader_events.send(close);
                        break;
                    }
                }
            }
            reader_closed.store(true, Ordering::SeqCst);
        });

        WebSocketTransport {
            sink: sink_tx,
            closed,
            events: events_tx,
            replies: Mutex::new(Some(reply_rx)),
            _tasks: vec![writer, reader],
        }
    }

    /// Hand the owning connection its lossless lane: every frame that answers a
    /// command, plus the close notice.
    ///
    /// The event ring is bounded and drops what a lagging receiver cannot hold,
    /// so a reply that rode only that ring could be gone before the dispatch
    /// loop ever polled it — a command that Chrome answered would then wait out
    /// its whole timeout. Replies are therefore delivered here as well, where
    /// nothing is dropped and nothing has to be drained in time.
    pub fn take_reply_lane(&self) -> Option<mpsc::UnboundedReceiver<TransportEvent>> {
        self.replies.lock().expect("reply lane").take()
    }

    /// `send(message)` — fire-and-forget; no-op once closed.
    pub fn send(&self, message: &str) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.sink.send(Message::Text(message.to_string().into()));
    }

    /// Subscribe to inbound events. Dropping the receiver unsubscribes.
    pub fn subscribe(&self) -> broadcast::Receiver<TransportEvent> {
        self.events.subscribe()
    }

    /// `close()` — bounded: give a normal close a brief chance (500 ms),
    /// then return so the short-lived CLI can finish instead of hanging.
    /// Idempotent: a second call returns immediately.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // Subscribe BEFORE sending the close frame so a fast reply can never
        // be missed between the send and the subscription.
        let mut rx = self.events.subscribe();
        let _ = self.sink.send(Message::Close(None));
        // Wait for the peer's close frame (or the 500 ms bound). A lagged
        // or closed event channel also ends the wait (the `Err(_)`
        // pattern) — same behavior as a match arm, without an arm line a
        // test would have to force.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            loop {
                if matches!(rx.recv().await, Ok(TransportEvent::Close(_)) | Err(_)) {
                    break;
                }
            }
        })
        .await;
    }
}

/// Whether the frame answers a command: a top-level numeric `id` and no
/// `method` — the same rule `CdpConnection::handle_message` uses to tell a
/// reply from an event. The `"id"` scan is a sound prefilter (a reply always
/// carries that key, so a frame without it is never parsed), which keeps the
/// flood path — thousands of events per burst — off the JSON parser here.
fn answers_a_command(text: &str) -> bool {
    if !text.contains("\"id\"") {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("id").and_then(Value::as_u64).is_some() && !object.contains_key("method")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    type ServerWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    // ── Socket transport ──────────────────────────────────────────────

    /// The handshake works over a Unix socket, and the request targets the
    /// URL **path** with a loopback `Host`.
    ///
    /// Both halves matter: a socket endpoint has no host, so the request is
    /// built from the path alone, and Chrome's DNS-rebinding guard rejects any
    /// `Host` that is not loopback.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_over_socket_handshakes_with_the_path_and_a_loopback_host() {
        use futures_util::SinkExt;

        let dir = std::env::temp_dir().join(format!("cdp-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket_path = dir.join("chrome.sock");
        let _ = std::fs::remove_file(&socket_path);
        let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            // `accept_async` parses the HTTP upgrade request itself.
            let mut ws = accept_async(stream).await.expect("handshake");
            while let Some(frame) = ws.next().await {
                match frame {
                    Ok(Message::Text(text)) if text == "ping" => {
                        ws.send(Message::Text("pong".to_string().into()))
                            .await
                            .unwrap();
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => continue,
                }
            }
        });

        let spec = SocketSpec::Path(socket_path.display().to_string());
        let transport =
            WebSocketTransport::connect_over_socket(&spec, "/devtools/browser/abc-123", 5_000)
                .await
                .expect("connect over socket");

        let mut events = transport.subscribe();
        // A frame that is neither a close nor `ping` is skipped: the mock
        // ignores it and waits for the next frame. Sending it first makes the
        // reply below identify *which* frame was answered — a mock that replied
        // to anything would hand back that reply as the first event.
        transport.send("not-a-ping");
        transport.send("ping");
        let reply = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(TransportEvent::Message(text)) = events.recv().await {
                    break text;
                }
            }
        })
        .await
        .expect("reply arrives");
        assert_eq!(reply, "pong");

        transport.close().await;
        drop(transport);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
        let _ = std::fs::remove_file(&socket_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_over_socket_reports_a_missing_socket() {
        let spec = SocketSpec::Path("/tmp/definitely-not-there-ws.sock".to_string());
        let result =
            WebSocketTransport::connect_over_socket(&spec, "/devtools/browser/x", 1_000).await;
        assert!(result.is_err(), "a missing socket must not connect");
        let err = result.err().unwrap_or_default();
        assert!(err.contains("definitely-not-there-ws.sock"), "{err}");
    }

    /// Read frames until the client's Close frame arrives (answers it and
    /// returns true) or the peer goes away (false). Shared so the stream-end
    /// exit is covered once by `peer_drop_without_close_ends_reader` instead
    /// of needing a drop-early variant per server.
    async fn next_close_frame(ws: &mut ServerWs) -> bool {
        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_))) {
                return true;
            }
        }
        false
    }

    /// `next_close_frame` + an immediate Close reply.
    async fn answer_close_frame(ws: &mut ServerWs) {
        if next_close_frame(ws).await {
            let _ = ws.send(Message::Close(None)).await;
        }
    }

    /// Extract the text of a Message event (panic arm covered below).
    #[track_caller]
    fn expect_message(event: TransportEvent) -> String {
        match event {
            TransportEvent::Message(text) => text,
            other => panic!("expected message, got {other:?}"),
        }
    }

    #[test]
    fn expect_message_panics_on_close() {
        assert!(std::panic::catch_unwind(|| expect_message(TransportEvent::Close(None))).is_err());
    }

    /// A client that connects and drops WITHOUT a close frame: the shared
    /// close-reader returns false and the server task ends. Uses a raw WS
    /// client (dropping it closes the socket outright — the transport's
    /// background tasks would keep the connection alive).
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_drop_without_close_ends_reader() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let saw_close = next_close_frame(&mut ws).await;
            assert!(!saw_close);
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
            .await
            .unwrap();
        drop(ws);
        tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .expect("server finishes")
            .unwrap();
    }

    /// A server that accepts the handshake and then deliberately NEVER sends
    /// a close frame — matching the Windows CDP hang the TS test simulates
    /// with `WebSocketWithoutCloseFrame`.
    #[tokio::test(flavor = "multi_thread")]
    async fn close_is_bounded_when_peer_never_sends_close_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let mut close_frames = 0u32;
            if next_close_frame(&mut ws).await {
                close_frames += 1;
            }
            // HOLD the socket without answering (and without reading — that
            // would flush tungstenite's automatic Close reply).
            let _keep = ws;
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            close_frames
        });

        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5000)
            .await
            .expect("connect");

        let started = std::time::Instant::now();
        transport.close().await;
        let first_close_ms = started.elapsed().as_millis();

        let started2 = std::time::Instant::now();
        transport.close().await;
        let second_close_ms = started2.elapsed().as_millis();

        drop(transport);
        let close_frames = tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .expect("server task completes")
            .unwrap();
        assert_eq!(close_frames, 1);
        assert!(first_close_ms >= 400, "first close {first_close_ms}ms");
        assert!(first_close_ms < 1_500, "first close {first_close_ms}ms");
        assert!(second_close_ms < 50, "second close {second_close_ms}ms");
    }

    /// A server performing the NORMAL close handshake (replies to the
    /// client's close frame after a short delay).
    #[tokio::test(flavor = "multi_thread")]
    async fn close_returns_fast_on_normal_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            // Send one text frame on a schedule (BEFORE any close frame
            // arrives — tungstenite refuses data frames after that). It
            // lands while the client's close() is waiting → continue arm.
            let tickler = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                let _ = ws.send(Message::Text("late".to_string().into())).await;
                ws
            });
            let mut ws = tickler.await.unwrap();
            answer_close_frame(&mut ws).await;
            // Bounded hold: keeps the socket through the client assertions,
            // then closes so this task (and its closing lines) complete.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        // A spare subscriber keeps the reader task alive even if the text
        // arrives before close() subscribes.
        let _keep = transport.subscribe();
        transport.close().await;

        // send() after close is a no-op (closed flag set).
        transport.send("{\"id\":1}");
        drop(transport);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
    }

    /// A flood server whose client vanishes immediately: a queued send
    /// fails (peer gone) and the bounded flood loop breaks. Uses a raw WS
    /// client — dropping it closes the socket outright, while a transport's
    /// background tasks would keep the connection alive.
    #[tokio::test(flavor = "multi_thread")]
    async fn flood_breaks_when_client_vanishes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            // Bounded flood: ends either when the client vanishes (send
            // error) or when the count is reached — the task always
            // completes inside the test.
            for _ in 0..60_000 {
                if ws
                    .send(Message::Text("x".to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
            .await
            .unwrap();
        drop(ws);
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("flood task finishes")
            .unwrap();
    }

    /// `answer_close_frame` against a peer that vanishes WITHOUT a Close
    /// frame: `next_close_frame` returns false and no reply is sent (the
    /// if's false path).
    #[tokio::test(flavor = "multi_thread")]
    async fn answer_close_frame_skips_reply_when_peer_vanishes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            answer_close_frame(&mut ws).await;
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
            .await
            .unwrap();
        drop(ws);
        tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .expect("server finishes")
            .unwrap();
    }

    /// Server-initiated close and abrupt TCP drop both notify subscribers.
    #[tokio::test(flavor = "multi_thread")]
    async fn inbound_close_frame_and_tcp_drop_notify_close() {
        // Variant A: server sends a Close frame.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            // Let the client subscribe() first: the broadcast channel keeps
            // no history, so a Close emitted before the receiver exists is
            // lost and the test times out (flaked on fast Linux CI runners).
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let _ = ws.send(Message::Close(None)).await;
            // Bounded hold: keeps the socket through the client assertions,
            // then closes so this task (and its closing lines) complete.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });
        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        let mut rx = transport.subscribe();
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, TransportEvent::Close(Some(_))));
        drop(transport);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server).await;

        // Variant B: server drops the TCP socket without a close frame.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ws = accept_async(stream).await.unwrap();
            // Same subscribe-before-drop window as variant A.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            drop(_ws); // abrupt drop
        });
        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        let mut rx = transport.subscribe();
        // TCP-drop detection latency varies widely on loaded CI runners.
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, TransportEvent::Close(_)));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server).await;
    }

    /// After the peer vanishes, queued writes start failing and the writer
    /// task exits (the `sink.send(...) .is_err() → break` arm). The burst is
    /// one tight loop so many sends reach the writer before the reader's
    /// close flag makes `send()` a no-op.
    #[tokio::test(flavor = "multi_thread")]
    async fn writer_breaks_when_peer_vanishes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            drop(ws);
        });
        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        for _ in 0..20_000 {
            transport.send("{\"id\":1}");
        }
        transport.close().await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
    }

    /// The lane's admission rule: a reply is a top-level numeric `id` with no
    /// `method`. An event whose params mention an id must not be mistaken for
    /// one, and a frame without the key is never parsed at all.
    #[test]
    fn only_a_frame_that_answers_a_command_takes_the_reply_lane() {
        assert!(answers_a_command(r#"{"id":7,"result":{}}"#));
        assert!(!answers_a_command(
            r#"{"method":"Test.flood","params":{"id":7}}"#
        ));
        assert!(!answers_a_command(r#"{"method":"Page.loadEventFired"}"#));
        assert!(!answers_a_command(r#"["id"]"#));
        assert!(!answers_a_command(r#"{"id":"7"}"#));
        assert!(!answers_a_command("not json"));
    }

    /// A burst larger than the event ring must not cost a command its reply.
    ///
    /// The ring's only receiver here never drains, so it is guaranteed to wrap
    /// and drop the reply — the state a loaded runner put the live flood test
    /// in. The reply still arrives, on the lossless lane, while the idle ring
    /// receiver reports the gap it skipped: `Page.enable`'s reply is the first
    /// of 4 097 frames, so a reply that rode only the ring would be gone. This
    /// is the deterministic form of that race, which is why the live test does
    /// not have to win a scheduling race to prove it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_reaches_the_lossless_lane_when_the_event_ring_overflows() {
        use crate::test_cdp::MockCdp;
        use serde_json::json;

        let mock = MockCdp::start().await;
        let flood: Vec<serde_json::Value> = (0..4_096)
            .map(|i| json!({"method": "Test.flood", "params": {"i": i}}))
            .collect();
        mock.state
            .lock()
            .unwrap()
            .events_after_response
            .insert("Page.enable".to_string(), flood);
        let transport = WebSocketTransport::connect(&mock.ws_url, 5_000)
            .await
            .unwrap();
        // A subscriber that never reads: the 1 024-slot ring wraps and drops
        // frames, the reply among them.
        let mut idle = transport.subscribe();
        let mut lane = transport
            .take_reply_lane()
            .expect("a transport hands out its reply lane once");
        transport.send(r#"{"id":1,"method":"Page.enable"}"#);
        // The follow-up command is read by the peer only after it has written
        // the whole burst, so its reply proves the reader is past every flood
        // frame — and the ring, still unread, has necessarily wrapped.
        transport.send(r#"{"id":2,"method":"Page.getFrameTree"}"#);

        let replies = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut replies = Vec::new();
            while replies.len() < 2 {
                if let Some(TransportEvent::Message(text)) = lane.recv().await {
                    replies.push(text);
                }
            }
            replies
        })
        .await
        .expect("both replies arrive on the lossless lane");
        assert!(replies[0].contains(r#""id":1"#), "{}", replies[0]);
        assert!(replies[1].contains(r#""id":2"#), "{}", replies[1]);

        // The ring really did overflow — the replies above were not merely
        // waiting there for whoever read first.
        assert!(
            matches!(
                idle.recv().await,
                Err(broadcast::error::RecvError::Lagged(_))
            ),
            "the unread ring must report the frames it dropped"
        );
        transport.close().await;
    }

    /// Binary and ping frames are ignored; text keeps flowing.
    #[tokio::test(flavor = "multi_thread")]
    async fn binary_and_ping_frames_are_ignored() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            // Wait for the client's trigger frame: a broadcast receiver only
            // sees frames sent AFTER subscribe, so sending blind races the
            // client's subscribe (flaked on fast Linux CI runners).
            let _ = ws.next().await;
            let _ = ws.send(Message::Binary(vec![1, 2, 3].into())).await;
            let _ = ws.send(Message::Ping(vec![9].into())).await;
            let _ = ws
                .send(Message::Text("{\"hello\":true}".to_string().into()))
                .await;
            // Bounded hold: keeps the socket through the client assertions,
            // then closes so this task (and its closing lines) complete.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });
        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        let mut rx = transport.subscribe();
        transport.send("{\"ready\":true}");
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(expect_message(event).contains("hello"));
        drop(transport);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
    }

    /// With no subscribers left the reader task exits and flags closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn reader_breaks_when_no_subscribers_remain() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let _ = ws.send(Message::Text("first".to_string().into())).await;
            // Just hold the socket; the assertions are client-side.
            // Bounded hold: keeps the socket through the client assertions,
            // then closes so this task (and its closing lines) complete.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });
        let transport = WebSocketTransport::connect(&format!("ws://{addr}"), 5_000)
            .await
            .unwrap();
        {
            // Take a receiver and drop it immediately: after that the
            // broadcast channel has no receivers, so the next inbound text
            // makes events.send fail → reader breaks → closed flag set.
            let _rx = transport.subscribe();
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // close() must not hang regardless of the reader state.
        transport.close().await;
        drop(transport);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
    }

    /// Connect error paths.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_failures() {
        // Refused → "connection failed". The budget has to tolerate hosts
        // where a refused loopback connect reports back slowly (Windows can
        // take ~2 s); the handshake-timeout branch is the second half below.
        let err = WebSocketTransport::connect("ws://127.0.0.1:1", 5_000)
            .await
            .err()
            .map(|e| e.to_string());
        assert!(err.unwrap().contains("WebSocket connection failed"));

        // TCP open but handshake never completes → timeout.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hold = tokio::spawn(async move {
            let s = listener.accept().await;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            drop(s);
        });
        let err = WebSocketTransport::connect(&format!("ws://{addr}"), 120)
            .await
            .err()
            .map(|e| e.to_string());
        assert!(err.unwrap().contains("WebSocket connection timeout"));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), hold).await;
    }
}
