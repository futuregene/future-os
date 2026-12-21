//! Test-only mock servers shared across command/rpc tests.
//!
//! - [`MockAgent`] — a tonic `FutureAgent` gRPC server with per-command-type
//!   canned responses and configurable failure modes.
//! - [`spawn_http`] — a minimal HTTP/1.1 responder for the platform-API
//!   commands (account/auth), routing by request path.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;

use futures_util::{stream, StreamExt as _};
use tonic::transport::Server;

use future_rpc::proto::future_agent_server::{FutureAgent, FutureAgentServer};
use future_rpc::proto::{RpcCommand, RpcResponse, StreamEvent, StreamRequest};

/// Configurable mock agent: canned `data` payloads per command type,
/// failure injection, a canned event stream, and a record of every command
/// received (for asserting the client sent the right fields).
#[derive(Clone, Default)]
pub struct MockAgent {
    /// Command type → `data` JSON string returned with success=true.
    pub responses: HashMap<String, String>,
    /// Per (command type, session id) canned responses, consulted before
    /// [`Self::responses`] — for a command whose answer depends on the target
    /// session (a history page, a per-session acknowledgement).
    pub per_session: HashMap<(String, String), String>,
    /// Types answered with success=false and error="boom".
    pub fail_types: HashSet<String>,
    /// Types answered with success=false and a CUSTOM error message.
    pub fail_with: HashMap<String, String>,
    /// Types answered with success=false from their (1-based) Nth call onwards.
    ///
    /// A command that reads, writes, then reads again needs the *second* read
    /// to fail while the first one succeeded — which `fail_types` cannot say,
    /// because it refuses every call. The count is over the calls of that
    /// command type only, so unrelated traffic does not move it.
    pub fail_after: HashMap<String, usize>,
    /// Types answered with success=false and an EMPTY error message.
    pub fail_silent_types: HashSet<String>,
    /// Types that fail the unary call with a message-less tonic Status.
    pub status_empty_types: HashSet<String>,
    /// Types that fail the unary call with a message-bearing tonic Status.
    pub status_message_types: HashSet<String>,
    /// Per-command-type response sequence: consumed in order, the last entry
    /// repeating once exhausted. Lets a test make one command answer
    /// differently across calls (e.g. `get_state` before and after a
    /// concurrent user rename).
    pub sequences: HashMap<String, Vec<String>>,
    /// How far each [`Self::sequences`] entry has been consumed.
    pub sequence_index: Arc<Mutex<HashMap<String, usize>>>,
    /// Canned events for stream_events.
    pub events: Vec<StreamEvent>,
    /// Emit a stream-level error after the canned events.
    pub stream_error_after: bool,
    /// Leave the stream silent but open after canned events.
    pub stream_hang_after: bool,
    /// Fail the stream_events RPC itself with this Status.
    pub stream_status_error: Option<tonic::Status>,
    /// Every command received, in arrival order.
    pub seen: Arc<Mutex<Vec<RpcCommand>>>,
    /// Readiness version answered by this mock; `None` follows the client's
    /// expected version. A test pins an old version to simulate a stale Agent,
    /// then updates it to simulate the replacement Agent coming up.
    pub readiness_version: Option<Arc<Mutex<String>>>,
}

impl MockAgent {
    /// Convenience builder: one canned response.
    pub fn respond(r#type: &str, data: &str) -> Self {
        let mut agent = MockAgent::default();
        agent.responses.insert(r#type.to_string(), data.to_string());
        agent
    }

    /// Recorded commands of the given type.
    pub fn seen_of(&self, r#type: &str) -> Vec<RpcCommand> {
        self.seen
            .lock()
            .expect("seen")
            .iter()
            .filter(|c| c.r#type == r#type)
            .cloned()
            .collect()
    }

    /// Pin the readiness version this mock reports and return the shared slot a
    /// recovery hook can update to simulate restarting into a compatible Agent.
    pub fn pin_readiness_version(&mut self, version: &str) -> Arc<Mutex<String>> {
        let slot = Arc::new(Mutex::new(version.to_string()));
        self.readiness_version = Some(slot.clone());
        slot
    }
}

#[tonic::async_trait]
impl FutureAgent for MockAgent {
    async fn execute_command(
        &self,
        request: tonic::Request<RpcCommand>,
    ) -> Result<tonic::Response<RpcResponse>, tonic::Status> {
        let cmd = request.into_inner();
        if cmd.r#type == "get_agent_readiness" {
            let version = self
                .readiness_version
                .as_ref()
                .map(|slot| slot.lock().expect("readiness version").clone())
                .unwrap_or_else(|| future_rpc::connection::EXPECTED_AGENT_VERSION.to_string());
            return Ok(tonic::Response::new(future_rpc::proto::RpcResponse {
                id: cmd.id, r#type: "response".into(), command: "get_agent_readiness".into(), success: true,
                data: serde_json::json!({"version": version, "agentInstanceId":"mock-agent", "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION, "dataRootId":"0".repeat(64), "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION}).to_string(),
                ..Default::default()
            }));
        }
        self.seen.lock().expect("seen").push(cmd.clone());
        let call = self
            .seen
            .lock()
            .expect("seen")
            .iter()
            .filter(|seen| seen.r#type == cmd.r#type)
            .count();
        let refused_late = self
            .fail_after
            .get(&cmd.r#type)
            .is_some_and(|after| call > *after);
        if self.status_empty_types.contains(&cmd.r#type) {
            return Err(tonic::Status::new(tonic::Code::Unknown, ""));
        }
        if self.status_message_types.contains(&cmd.r#type) {
            return Err(tonic::Status::unavailable("transport down"));
        }
        if let Some(sequence) = self.sequences.get(&cmd.r#type) {
            if !sequence.is_empty() {
                let mut index = self.sequence_index.lock().expect("sequence index");
                let position = index.entry(cmd.r#type.clone()).or_insert(0);
                let data = sequence[(*position).min(sequence.len() - 1)].clone();
                *position += 1;
                return Ok(tonic::Response::new(RpcResponse {
                    id: cmd.id,
                    r#type: "response".into(),
                    command: cmd.r#type.clone(),
                    success: true,
                    data,
                    error: String::new(),
                    error_code: String::new(),
                    error_data: String::new(),
                    payload: None,
                }));
            }
        }
        let data = self
            .per_session
            .get(&(cmd.r#type.clone(), cmd.session_id.clone()))
            .or_else(|| self.responses.get(&cmd.r#type))
            .cloned()
            .unwrap_or_else(|| "{}".to_string());
        let success = !self.fail_types.contains(&cmd.r#type)
            && !self.fail_silent_types.contains(&cmd.r#type)
            && !self.fail_with.contains_key(&cmd.r#type)
            && !refused_late;
        Ok(tonic::Response::new(RpcResponse {
            id: cmd.id,
            r#type: "response".into(),
            command: cmd.r#type.clone(),
            success,
            data,
            error: if success || self.fail_silent_types.contains(&cmd.r#type) {
                String::new()
            } else if let Some(custom) = self.fail_with.get(&cmd.r#type) {
                custom.clone()
            } else {
                "boom".into()
            },
            error_code: String::new(),
            error_data: String::new(),
            payload: None,
        }))
    }

    type StreamEventsStream =
        Pin<Box<dyn futures_util::Stream<Item = Result<StreamEvent, tonic::Status>> + Send>>;

    async fn stream_events(
        &self,
        _request: tonic::Request<StreamRequest>,
    ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
        if let Some(status) = &self.stream_status_error {
            return Err(status.clone());
        }
        let canned = stream::iter(self.events.clone().into_iter().map(Ok));
        if self.stream_error_after {
            let err = stream::once(async { Err(tonic::Status::internal("mid-stream boom")) });
            return Ok(tonic::Response::new(Box::pin(canned.chain(err))));
        }
        if self.stream_hang_after {
            return Ok(tonic::Response::new(Box::pin(
                canned.chain(stream::pending()),
            )));
        }
        Ok(tonic::Response::new(Box::pin(canned)))
    }
}

/// Spawn the mock on a reserved port; returns "127.0.0.1:<port>".
///
/// The socket stays bound and listening across the handover to the tonic
/// server (`serve_with_incoming`), so there is no drop/re-bind window in
/// which a parallel test can steal the port, and clients can connect the
/// moment this returns (the OS backlog holds the handshake until the server
/// task first polls accept) — no fixed startup sleep to race under load.
pub async fn spawn_mock(agent: MockAgent) -> String {
    // The mock is the first socket most tests open: lift the descriptor ceiling
    // here so a whole-suite run is not decided by the caller's `ulimit -n`.
    crate::test_env::ensure_fd_headroom();
    let listener = crate::test_env::reserved_listener();
    let addr = listener.local_addr().expect("local_addr");
    listener.set_nonblocking(true).expect("nonblocking");
    let listener = TcpListener::from_std(listener).expect("tokio listener from std");
    tokio::spawn(
        Server::builder()
            .add_service(FutureAgentServer::new(agent))
            .serve_with_incoming(
                tonic::transport::server::TcpIncoming::from_listener(listener, true, None)
                    .expect("mock Agent TCP incoming"),
            ),
    );
    format!("127.0.0.1:{}", addr.port())
}

/// Build a StreamEvent with a type and JSON data payload.
pub fn stream_event(r#type: &str, data: &str) -> StreamEvent {
    StreamEvent {
        r#type: r#type.into(),
        data: data.into(),
        ..Default::default()
    }
}

/// Build a StreamEvent scoped to a specific run (for steering/follow-up
/// filtering tests where the CLI must skip other runs' events).
pub fn stream_event_with_run(r#type: &str, data: &str, run_id: &str) -> StreamEvent {
    StreamEvent {
        r#type: r#type.into(),
        data: data.into(),
        run_id: run_id.into(),
        ..Default::default()
    }
}

// ── HTTP mock ───────────────────────────────────────────────────────────────

/// One canned HTTP response.
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub extra_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Sleep this long BEFORE responding (timeout tests).
    pub delay: Duration,
}

/// One canned HTTP route: exact path → one or more responses. With multiple
/// responses they are consumed in order (device-code polling tests); the
/// last one repeats once exhausted.
pub struct HttpRoute {
    pub path: String,
    pub responses: Vec<HttpResponse>,
    pub index: std::sync::atomic::AtomicUsize,
}

impl HttpRoute {
    fn single(path: &str, response: HttpResponse) -> Self {
        HttpRoute {
            path: path.to_string(),
            responses: vec![response],
            index: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn json(path: &str, status: u16, body: &str) -> Self {
        HttpRoute::single(
            path,
            HttpResponse {
                status,
                content_type: "application/json".to_string(),
                extra_headers: vec![],
                body: body.as_bytes().to_vec(),
                delay: Duration::ZERO,
            },
        )
    }

    /// Binary body variant (zip downloads).
    pub fn binary(path: &str, status: u16, body: Vec<u8>) -> Self {
        HttpRoute::single(
            path,
            HttpResponse {
                status,
                content_type: "application/octet-stream".to_string(),
                extra_headers: vec![],
                body,
                delay: Duration::ZERO,
            },
        )
    }

    /// SSE variant (MCP): `data: ...` body with an optional session header.
    pub fn sse(path: &str, body: &str, session_id: Option<&str>) -> Self {
        let extra_headers = session_id
            .map(|sid| vec![("mcp-session-id".to_string(), sid.to_string())])
            .unwrap_or_default();
        HttpRoute::single(
            path,
            HttpResponse {
                status: 200,
                content_type: "text/event-stream".to_string(),
                extra_headers,
                body: body.as_bytes().to_vec(),
                delay: Duration::ZERO,
            },
        )
    }

    /// Hang for `delay` before answering (client-timeout tests).
    pub fn slow(path: &str, delay: Duration) -> Self {
        let mut response = HttpRoute::json(path, 200, "{}").responses.remove(0);
        response.delay = delay;
        HttpRoute::single(path, response)
    }

    /// Stateful route: successive calls return successive responses.
    pub fn sequence(path: &str, responses: Vec<(u16, &str)>) -> Self {
        HttpRoute {
            path: path.to_string(),
            responses: responses
                .into_iter()
                .map(|(s, b)| HttpResponse {
                    status: s,
                    content_type: "application/json".to_string(),
                    extra_headers: vec![],
                    body: b.as_bytes().to_vec(),
                    delay: Duration::ZERO,
                })
                .collect(),
            index: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Stateful SSE route: (body, session_id) pairs consumed in order —
    /// the MCP initialize → notify → call request chain hits one path.
    pub fn sse_sequence(path: &str, responses: Vec<(&str, Option<&str>)>) -> Self {
        HttpRoute {
            path: path.to_string(),
            responses: responses
                .into_iter()
                .map(|(b, sid)| HttpResponse {
                    status: 200,
                    content_type: "text/event-stream".to_string(),
                    extra_headers: sid
                        .map(|s| vec![("mcp-session-id".to_string(), s.to_string())])
                        .unwrap_or_default(),
                    body: b.as_bytes().to_vec(),
                    delay: Duration::ZERO,
                })
                .collect(),
            index: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

/// The message an accept failure panics with: the error, plus the descriptor
/// budget, which is the only OS-level cause a mock listener has to expect.
///
/// Unix reports the soft `RLIMIT_NOFILE`, the number a runaway test raises and
/// then runs out of.
#[cfg(unix)]
fn accept_failure(error: &std::io::Error) -> String {
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: the call fills a `rlimit` this function owns for its lifetime.
    let soft = unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) == 0 {
            Some(limits.rlim_cur)
        } else {
            None
        }
    };
    match soft {
        Some(soft) => format!("mock listener accept: {error} (soft limit now {soft})"),
        // Nothing to claim about a budget that could not be read: say so rather
        // than report the zero the struct was initialised with as the limit.
        None => format!(
            "mock listener accept: {error} (getrlimit(RLIMIT_NOFILE) failed: {})",
            std::io::Error::last_os_error()
        ),
    }
}

/// Windows has no `RLIMIT_NOFILE`: a process is capped by its handle table, not
/// by a number a test could raise, so the error itself is the whole diagnostic.
#[cfg(not(unix))]
fn accept_failure(error: &std::io::Error) -> String {
    format!("mock listener accept: {error} (handle pressure; no RLIMIT_NOFILE on this platform)")
}

/// Windows `accept()` reports a connection reset by the peer as an error on the
/// listener instead of handing back a socket, so an aborted pending connection
/// must not end the accept loop.
fn accept_retriable(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::Interrupted
    )
}

/// Whether `buf` holds a complete request (header block plus, for a request
/// that declares one, its `Content-Length` body).
///
/// The mock closes the connection after answering, and on Windows closing a
/// socket while request bytes are still unread sends an RST instead of a clean
/// FIN — which the client can observe as a failed request. Reading the whole
/// body keeps the close clean; small bodies are the only kind these fixtures
/// see, and an oversized one is bounded by the caller's read count.
fn request_complete(buf: &[u8]) -> bool {
    let Some(head) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let mut content_length = 0usize;
    let headers = String::from_utf8_lossy(&buf[..head]);
    for line in headers.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    buf.len() >= head + 4 + content_length
}

/// Spawn a minimal HTTP/1.1 server answering `routes` (exact path match;
/// unmatched paths get 404 with an empty JSON object). Returns the base URL
/// "http://127.0.0.1:<port>". Each connection gets one response (reqwest
/// opens a fresh connection per request here).
pub async fn spawn_http(routes: Vec<HttpRoute>) -> String {
    spawn_http_recording(routes, None).await
}

/// [`spawn_http`] plus a shared sink receiving the raw request text of every
/// connection (for asserting on Authorization headers / bodies).
pub async fn spawn_http_recording(
    routes: Vec<HttpRoute>,
    requests: Option<Arc<Mutex<Vec<String>>>>,
) -> String {
    spawn_http_impl(routes, requests).await.0
}

/// Handle that stops a [`spawn_http`] server's accept loop, letting the
/// server task run to completion in-test (spawned-task end lines only
/// count when the task finishes).
pub struct HttpShutdown {
    notify: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl HttpShutdown {
    /// Stop accepting new connections and wait for the server task to
    /// finish. In-flight connections are unaffected.
    pub async fn stop(self) {
        self.notify.notify_one();
        self.task.await.expect("accept task completes");
    }
}

/// [`spawn_http`] plus an [`HttpShutdown`] handle for the accept loop.
pub async fn spawn_http_shutdownable(routes: Vec<HttpRoute>) -> (String, HttpShutdown) {
    spawn_http_impl(routes, None).await
}

async fn spawn_http_impl(
    routes: Vec<HttpRoute>,
    requests: Option<Arc<Mutex<Vec<String>>>>,
) -> (String, HttpShutdown) {
    // Every HTTP mock comes through here, so the descriptor ceiling is lifted
    // once, before the first listener, whichever spawner the caller used.
    crate::test_env::ensure_fd_headroom();
    let listener = crate::test_env::reserved_listener();
    listener.set_nonblocking(true).expect("nonblocking");
    let listener = TcpListener::from_std(listener).expect("tokio listener");
    let addr = listener.local_addr().expect("local_addr");
    let routes = Arc::new(routes);
    let notify = Arc::new(tokio::sync::Notify::new());
    let accept_notify = notify.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = accept_notify.notified() => break,
                accepted = listener.accept() => {
                    // On a live mock listener an aborted pending connection is
                    // transient: skip it and keep accepting. Any other error is
                    // OS-level resource exhaustion (reported by the panic; a
                    // shutdownable server's task handle carries it to stop()).
                    let (mut socket, _) = match accepted {
                        Ok(pair) => pair,
                        Err(error) if accept_retriable(&error) => continue,
                        Err(error) => panic!("{}", accept_failure(&error)),
                    };
                    let routes = routes.clone();
                    let requests = requests.clone();
                    tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                // Read through the header block; keep going when the request
                // declares a body so the server never closes over unread bytes.
                let mut chunk = [0u8; 4096];
                for _ in 0..16 {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if request_complete(&buf) {
                                break;
                            }
                        }
                    }
                }
                let request = String::from_utf8_lossy(&buf).into_owned();
                if let Some(sink) = &requests {
                    sink.lock().expect("requests").push(request.clone());
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let route = routes.iter().find(|r| r.path == path);
                let response_data = match route {
                    Some(r) => {
                        let i = r
                            .index
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                            .min(r.responses.len() - 1);
                        let (status, content_type, extra_headers, body, delay) = {
                            let r = &r.responses[i];
                            (
                                r.status,
                                r.content_type.clone(),
                                r.extra_headers.clone(),
                                r.body.clone(),
                                r.delay,
                            )
                        };
                        (status, content_type, extra_headers, body, delay)
                    }
                    None => (
                        404,
                        "application/json".to_string(),
                        vec![],
                        b"{}".to_vec(),
                        Duration::ZERO,
                    ),
                };
                let (status, content_type, extra_headers, body, delay) = response_data;
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let reason = match status {
                    200 => "OK",
                    201 => "Created",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                        let mut head = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            body.len()
                        );
                        for (name, value) in &extra_headers {
                            head.push_str(&format!("{name}: {value}\r\n"));
                        }
                        head.push_str("\r\n");
                        let mut response = head.into_bytes();
                        response.extend_from_slice(&body);
                        let _ = socket.write_all(&response).await;
                        let _ = socket.shutdown().await;
                    });
                }
            }
        }
    });
    (
        format!("http://127.0.0.1:{}", addr.port()),
        HttpShutdown { notify, task },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `HttpShutdown::stop` ends the accept loop: the server task observes
    /// the notify, breaks, and runs to completion (its end lines count).
    #[tokio::test(flavor = "multi_thread")]
    async fn http_binary_and_sse_routes_serve_their_content_types() {
        // `HttpRoute::binary` is the ZIP-download route: octet-stream, exact
        // bytes, no text interpretation.
        let payload: Vec<u8> = (0u8..=255).collect();
        let base = spawn_http(vec![HttpRoute::binary("/pkg.zip", 200, payload.clone())]).await;
        let response = future_agent::http::get(format!("{base}/pkg.zip"))
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/octet-stream")
        );
        assert_eq!(response.bytes().await.unwrap().as_ref(), payload.as_slice());

        // `HttpRoute::sse` is the MCP stream: text/event-stream plus the
        // session header the client has to echo back.
        let base = spawn_http(vec![HttpRoute::sse(
            "/mcp",
            "data: {}\n\n",
            Some("session-1"),
        )])
        .await;
        let response = future_agent::http::get(format!("{base}/mcp"))
            .await
            .unwrap();
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
        assert_eq!(
            response
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok()),
            Some("session-1")
        );
        assert_eq!(response.text().await.unwrap(), "data: {}\n\n");

        // An SSE route without a session id omits the header entirely.
        let base = spawn_http(vec![HttpRoute::sse("/mcp", "data: x\n\n", None)]).await;
        let response = future_agent::http::get(format!("{base}/mcp"))
            .await
            .unwrap();
        assert!(response.headers().get("mcp-session-id").is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_shutdown_stops_accept_loop() {
        let (base, shutdown) =
            spawn_http_shutdownable(vec![HttpRoute::json("/s", 200, "{}")]).await;
        let resp = future_agent::http::get(format!("{base}/s")).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        shutdown.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_201_reason_and_aborted_connections() {
        // A 201 route (reason-phrase arm).
        let base = spawn_http(vec![HttpRoute::json("/made", 201, r#"{"ok":true}"#)]).await;
        let body = future_agent::http::get(format!("{base}/made"))
            .await
            .unwrap();
        assert_eq!(body.status().as_u16(), 201);

        // A client that connects and closes without writing → Ok(0) read →
        // the handler breaks out cleanly; the mock stays responsive.
        let socket = tokio::net::TcpStream::connect(&base[7..]).await.unwrap();
        drop(socket);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let body = future_agent::http::get(format!("{base}/made"))
            .await
            .unwrap();
        assert_eq!(body.status().as_u16(), 201);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_header_read_loop_exhaustion() {
        let base = spawn_http(vec![HttpRoute::json("/x", 200, "{}")]).await;
        // Trickling many tiny writes without the header terminator exhausts
        // the 16-iteration read loop.
        let mut socket = tokio::net::TcpStream::connect(&base[7..]).await.unwrap();
        use tokio::io::AsyncWriteExt;
        for b in std::iter::repeat_n(b'x', 20) {
            // The server may answer/close mid-write → broken pipe is fine.
            let _ = socket.write_all(&[b]).await;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        drop(socket);
    }

    /// The mock's listening port comes from the band reserved below every
    /// platform's ephemeral range — on Windows the same range outbound
    /// connections draw their source ports from.
    #[tokio::test]
    async fn http_mock_listens_in_the_reserved_port_band() {
        let (low, high) = crate::test_env::RESERVED_PORT_BAND;
        let base = spawn_http(vec![HttpRoute::json("/x", 200, "{}")]).await;
        let port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
        assert!(
            (low..high).contains(&port),
            "mock port {port} is outside the reserved band {low}..{high}"
        );
    }

    /// A request that declares a body is not answered until the body arrives:
    /// answering earlier would close the socket over unread bytes, which on
    /// Windows sends an RST the client can see as a failed request.
    #[tokio::test(flavor = "multi_thread")]
    async fn http_mock_drains_a_request_body_before_responding() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_http_recording(
            vec![HttpRoute::json("/p", 200, r#"{"ok":true}"#)],
            Some(requests.clone()),
        )
        .await;
        let mut socket = tokio::net::TcpStream::connect(base.strip_prefix("http://").unwrap())
            .await
            .unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        socket
            .write_all(b"POST /p HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 5\r\n\r\n")
            .await
            .unwrap();
        let mut probe = [0u8; 1];
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.read(&mut probe))
                .await
                .is_err(),
            "mock answered before the request body arrived"
        );
        socket.write_all(b"hello").await.unwrap();
        let mut response = Vec::new();
        socket.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(response.contains("200 OK"), "{response}");
        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(recorded[0].ends_with("\r\n\r\nhello"), "{:?}", recorded[0]);
    }

    /// Windows reports an aborted pending connection as an accept error; the
    /// accept loop skips exactly those and still reports real failures.
    #[test]
    fn accept_retriable_covers_aborted_connections() {
        for kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::ConnectionAborted,
            std::io::ErrorKind::Interrupted,
        ] {
            assert!(accept_retriable(&std::io::Error::from(kind)));
        }
        assert!(!accept_retriable(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }
}
