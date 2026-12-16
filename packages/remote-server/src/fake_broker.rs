//! A minimal in-process NATS server for this crate's own end-to-end checks.
//!
//! The supervisor's start/transport/publisher/shutdown paths only execute
//! against a live broker: they subscribe, publish presence and answer commands.
//! Every other fixture in this crate stops at the control-plane layer, which is
//! why those files read as untested. This is the smallest server that makes the
//! real paths run — INFO handshake, CONNECT/PING, SUB (with queue groups),
//! UNSUB, PUB with wildcard matching, and a record of what was accepted — with
//! no external binary and no traffic beyond loopback, so it also runs in CI.
//!
//! The shape follows `host/src/remote/test_support.rs`'s fake server, which the
//! host lane uses to drive this same supervisor from above. The two should
//! converge into one implementation; this one deliberately holds no opinion of
//! its own and only speaks the protocol.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

/// One message the server accepted, whether published by a client or injected.
#[derive(Clone, Debug)]
pub struct Published {
    pub subject: String,
    pub reply: Option<String>,
    pub payload: Vec<u8>,
}

impl Published {
    /// The document a subscriber decodes, after any compression is undone.
    pub fn json(&self) -> Value {
        let plain = future_remote_protocol::json::plain_json_bytes(&self.payload)
            .expect("a published payload inflates");
        serde_json::from_slice(&plain).expect("a published payload is JSON")
    }
}

#[derive(Clone)]
struct Sub {
    pattern: String,
    queue: Option<String>,
    sid: String,
}

enum Out {
    Line(String),
    Message {
        subject: String,
        sid: String,
        reply: Option<String>,
        payload: Vec<u8>,
    },
}

struct Connection {
    subs: Vec<Sub>,
    tx: tokio::sync::mpsc::UnboundedSender<Out>,
    jwt: Option<String>,
}

#[derive(Default)]
struct BrokerState {
    connections: HashMap<u64, Connection>,
    next_id: u64,
    accepted: usize,
    /// JWTs presented in order, so a credential rotation is observable.
    presented: Vec<String>,
    /// Grants the relay refuses from now on, as a rotated away one is.
    revoked: HashSet<String>,
    /// Grants the relay answers with `User Authentication Expired`, both on a
    /// live socket and on any later handshake.
    expired: HashSet<String>,
    /// Handshakes the relay answered with an authentication error, as
    /// `(jwt, message)` in arrival order. A recovery that renews before the
    /// relay has to refuse anything leaves this empty.
    auth_refusals: Vec<(String, String)>,
}

/// How many accepted publishes the record keeps; the oldest go first.
const RECORDED: usize = 2_048;

/// What the server saw, shared with every connection reader.
struct Record {
    entries: Mutex<VecDeque<Published>>,
    /// Streaming view for a reader that wants to follow along.
    tap: tokio::sync::broadcast::Sender<Published>,
}

impl Record {
    fn push(&self, published: Published) {
        {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if entries.len() == RECORDED {
                entries.pop_front();
            }
            entries.push_back(published.clone());
        }
        let _ = self.tap.send(published);
    }
}

/// A minimal in-process NATS server.
pub struct FakeBroker {
    url: String,
    state: Arc<Mutex<BrokerState>>,
    record: Arc<Record>,
    /// The accept loop. Behind an `Arc` so [`FakeBroker::shutdown`] can abort it
    /// through `&self` — a test holds the broker by shared reference everywhere
    /// else, and taking the listener away is the only way to make a reconnect
    /// *fail* rather than land on a broker that is still there.
    accept: Arc<tokio::task::JoinHandle<()>>,
}

impl FakeBroker {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind the fake broker");
        Self::serve(listener)
    }

    /// Listen again on the address a previous broker at `url` was serving.
    ///
    /// A relay that comes back is a different fact from a client that retried:
    /// the credential names one address, so a recovered broker has to answer at
    /// the same one or the test is describing a re-pairing instead of a restart.
    pub async fn restart_at(url: &str) -> Self {
        let address = url.trim_start_matches("nats://");
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .unwrap_or_else(|error| panic!("rebind {address} for the fixture: {error}"));
        Self::serve(listener)
    }

    fn serve(listener: tokio::net::TcpListener) -> Self {
        let port = listener.local_addr().expect("fake broker address").port();
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let record = Arc::new(Record {
            entries: Mutex::new(VecDeque::new()),
            tap: tokio::sync::broadcast::channel(256).0,
        });
        let accept = Arc::new(tokio::spawn(serve_connections(
            listener,
            state.clone(),
            record.clone(),
        )));
        FakeBroker {
            url: format!("nats://127.0.0.1:{port}"),
            state,
            record,
            accept,
        }
    }

    /// The `nats://127.0.0.1:<port>` URL a pairing credential points at.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Every accepted publish on `subject`, oldest first.
    pub fn published_on(&self, subject: &str) -> Vec<Published> {
        self.record
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.subject == subject)
            .cloned()
            .collect()
    }

    /// The newest accepted publish on `subject`.
    pub fn last_on(&self, subject: &str) -> Option<Published> {
        self.record
            .entries
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry.subject == subject)
            .cloned()
    }

    /// Wait for an accepted publish on `subject` that `accepts` describes.
    ///
    /// The subject is not enough on its own: a bridge publishes presence every
    /// tick, so "the next packet" answers a different question than "a packet
    /// describing the change". `hang_guard` only stops a wedged fixture from
    /// hanging the suite; it is not the budget of the work.
    pub async fn await_publish<F>(
        &self,
        subject: &str,
        mut accepts: F,
        hang_guard: std::time::Duration,
    ) -> Published
    where
        F: FnMut(&Published) -> bool,
    {
        let deadline = std::time::Instant::now() + hang_guard;
        let mut changes = self.record.tap.subscribe();
        loop {
            let found = self
                .record
                .entries
                .lock()
                .unwrap()
                .iter()
                .find(|entry| entry.subject == subject && accepts(entry))
                .cloned();
            if let Some(found) = found {
                return found;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "no publish on {subject} matched within the {hang_guard:?} guard; \
                 the newest packet there was {:?}",
                self.last_on(subject).map(|entry| describe(&entry))
            );
            let poll = remaining.min(std::time::Duration::from_millis(5));
            let _ = tokio::time::timeout(poll, changes.recv()).await;
        }
    }

    /// How many connections the server accepted so far.
    pub fn connections(&self) -> usize {
        self.state.lock().unwrap().accepted
    }

    /// Every JWT presented in a `CONNECT`, in arrival order.
    pub fn presented_jwts(&self) -> Vec<String> {
        self.state.lock().unwrap().presented.clone()
    }

    /// Block until some connection subscribes to `pattern`.
    pub async fn wait_for_sub(&self, pattern: &str, budget: std::time::Duration) {
        let deadline = std::time::Instant::now() + budget;
        loop {
            let found = self
                .state
                .lock()
                .unwrap()
                .connections
                .values()
                .any(|connection| {
                    connection
                        .subs
                        .iter()
                        .any(|subscription| subscription.pattern == pattern)
                });
            if found {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for a subscription to {pattern}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Drop every open connection and keep listening.
    ///
    /// This is what a relay restart looks like from the client side: each socket
    /// ends because its writer half is dropped with the connection, and the
    /// reconnect that follows lands on a broker that is still there. Nothing
    /// outside the server can provoke it — the sockets are the server's — and both
    /// halves of Remote need it: the bridge's health watcher has to see a dead
    /// generation, and the phone's subscription has to end.
    pub fn close_connections(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .connections
            .clear();
    }

    /// Go away: stop listening and drop every connection.
    ///
    /// What a relay restart looks like to a client that is not being restarted
    /// with it. `max_reconnects` is one, so the library's own retry fails, the
    /// connection closes and every subscription ends — the state that makes the
    /// runtime take over, which a broker that is still listening can never
    /// produce.
    pub fn shutdown(&self) {
        self.accept.abort();
        self.close_connections();
    }

    /// Refuse a grant from now on, the way a relay treats an expired or rotated
    /// away one: every `CONNECT` presenting this JWT is answered with
    /// `-ERR 'Authorization Violation'` and its socket closed.
    ///
    /// The refusal is on the *credential*, not on the address: the broker keeps
    /// listening, so a client presenting anything else still connects. That is
    /// what makes `AU001` — a mint refused in the instant it was presented —
    /// reachable without a second relay.
    pub fn revoke(&self, jwt: &str) {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .revoked
            .insert(jwt.to_string());
    }

    /// Expire a grant from now on, the way the relay ends it at expiry: every
    /// live connection opened with this JWT is answered with
    /// `-ERR 'User Authentication Expired'` and closed, and any later handshake
    /// presenting it is refused with the same error.
    pub fn expire(&self, jwt: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.expired.insert(jwt.to_string());
        let ids: Vec<u64> = state
            .connections
            .iter()
            .filter(|(_, connection)| connection.jwt.as_deref() == Some(jwt))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(connection) = state.connections.remove(&id) {
                let _ = connection
                    .tx
                    .send(Out::Line("-ERR 'User Authentication Expired'\r\n".into()));
            }
        }
    }

    /// Every handshake refused with an authentication error, in arrival order.
    pub fn auth_refusals(&self) -> Vec<(String, String)> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .auth_refusals
            .clone()
    }

    /// The JWTs carried by the connections currently open on the broker.
    pub fn connection_jwts(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .connections
            .values()
            .filter_map(|connection| connection.jwt.clone())
            .collect()
    }

    /// How many live connections hold a subscription to `pattern`.
    pub fn subscriptions(&self, pattern: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .connections
            .values()
            .flat_map(|connection| &connection.subs)
            .filter(|subscription| subscription.pattern == pattern)
            .count()
    }
}

impl Drop for FakeBroker {
    fn drop(&mut self) {
        self.accept.abort();
        // Dropping every queued sender closes the writers, so a finished test
        // leaves no socket behind.
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .connections
            .clear();
    }
}

fn describe(published: &Published) -> String {
    const LIMIT: usize = 240;
    let plain = future_remote_protocol::json::plain_json_bytes(&published.payload)
        .unwrap_or(std::borrow::Cow::Borrowed(published.payload.as_slice()));
    let text = String::from_utf8_lossy(&plain);
    let mut chars = text.chars();
    let mut described: String = chars.by_ref().take(LIMIT).collect();
    if chars.next().is_some() {
        described.push('…');
    }
    described
}

fn subject_matches(pattern: &str, subject: &str) -> bool {
    let mut subject_tokens = subject.split('.');
    for pattern_token in pattern.split('.') {
        if pattern_token == ">" {
            return true;
        }
        match subject_tokens.next() {
            Some(token) if pattern_token == "*" || pattern_token == token => {}
            _ => return false,
        }
    }
    subject_tokens.next().is_none()
}

fn deliver(
    state: &Arc<Mutex<BrokerState>>,
    record: &Record,
    subject: &str,
    reply: Option<String>,
    payload: Vec<u8>,
) {
    record.push(Published {
        subject: subject.to_string(),
        reply: reply.clone(),
        payload: payload.clone(),
    });
    let state = state.lock().unwrap();
    // Every ordinary subscriber gets a copy; a queue group gets exactly one.
    let mut served: Vec<(String, String)> = Vec::new();
    for connection in state.connections.values() {
        for subscription in &connection.subs {
            if !subject_matches(&subscription.pattern, subject) {
                continue;
            }
            if let Some(queue) = &subscription.queue {
                let group = (subscription.pattern.clone(), queue.clone());
                if served.contains(&group) {
                    continue;
                }
                served.push(group);
            }
            let _ = connection.tx.send(Out::Message {
                subject: subject.to_string(),
                sid: subscription.sid.clone(),
                reply: reply.clone(),
                payload: payload.clone(),
            });
        }
    }
}

async fn serve_connections(
    listener: tokio::net::TcpListener,
    state: Arc<Mutex<BrokerState>>,
    record: Arc<Record>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        // Small request/reply frames must leave immediately, as on a real
        // server: Nagle plus delayed ACKs otherwise adds a transport wait to
        // every handshake and command.
        let _ = stream.set_nodelay(true);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let id = {
            let mut state = state.lock().unwrap();
            state.next_id += 1;
            state.accepted += 1;
            let id = state.next_id;
            state.connections.insert(
                id,
                Connection {
                    subs: Vec::new(),
                    tx,
                    jwt: None,
                },
            );
            id
        };
        tokio::spawn(serve_connection(
            id,
            stream,
            rx,
            state.clone(),
            record.clone(),
        ));
    }
}

async fn write_out(
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    out: Out,
) -> Result<(), std::io::Error> {
    match out {
        Out::Line(line) => write_half.write_all(line.as_bytes()).await,
        Out::Message {
            subject,
            sid,
            reply,
            payload,
        } => {
            let header = match &reply {
                Some(reply) => format!("MSG {subject} {sid} {reply} {}\r\n", payload.len()),
                None => format!("MSG {subject} {sid} {}\r\n", payload.len()),
            };
            let mut frame = header.into_bytes();
            frame.extend_from_slice(&payload);
            frame.extend_from_slice(b"\r\n");
            write_half.write_all(&frame).await
        }
    }
}

async fn serve_connection(
    id: u64,
    stream: tokio::net::TcpStream,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Out>,
    state: Arc<Mutex<BrokerState>>,
    record: Arc<Record>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let writer = tokio::spawn(async move {
        let mut alive = true;
        while alive {
            match rx.recv().await {
                Some(out) => alive = write_out(&mut write_half, out).await.is_ok(),
                None => alive = false,
            }
        }
    });

    let info = concat!(
        "INFO {\"server_id\":\"FIXTURE\",\"server_name\":\"fixture-broker\",\"version\":\"2.10.2\",",
        "\"host\":\"127.0.0.1\",\"port\":0,\"max_payload\":8388608,\"client_id\":1,",
        "\"proto\":1,\"headers\":true,\"auth_required\":false,\"nonce\":\"Zml4dHVyZQ==\"}\r\n"
    );
    let greeted = state
        .lock()
        .unwrap()
        .connections
        .get(&id)
        .is_some_and(|connection| connection.tx.send(Out::Line(info.to_string())).is_ok());
    if !greeted {
        writer.abort();
        return;
    }

    let mut reader = tokio::io::BufReader::new(read_half);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let tokens: Vec<&str> = text.split_whitespace().collect();
        match tokens.first().copied() {
            Some("PING") => {
                if let Some(tx) = state
                    .lock()
                    .unwrap()
                    .connections
                    .get(&id)
                    .map(|connection| connection.tx.clone())
                {
                    let _ = tx.send(Out::Line("PONG\r\n".to_string()));
                }
            }
            Some("CONNECT") => {
                let payload = text
                    .trim_start()
                    .strip_prefix("CONNECT ")
                    .unwrap_or_default()
                    .trim();
                let jwt = serde_json::from_str::<Value>(payload)
                    .ok()
                    .and_then(|value| value.get("jwt").and_then(Value::as_str).map(str::to_string));
                let refusal = {
                    let mut state = state.lock().unwrap();
                    let refusal = jwt.as_ref().and_then(|jwt| {
                        if state.revoked.contains(jwt) {
                            Some("Authorization Violation")
                        } else if state.expired.contains(jwt) {
                            Some("User Authentication Expired")
                        } else {
                            None
                        }
                    });
                    if let Some(jwt) = &jwt {
                        state.presented.push(jwt.clone());
                        if let Some(message) = refusal {
                            state.auth_refusals.push((jwt.clone(), message.to_string()));
                        }
                    }
                    if let Some(connection) = state.connections.get_mut(&id) {
                        connection.jwt = jwt;
                    }
                    refusal
                };
                if let Some(message) = refusal {
                    // The relay's refusal of the handshake, verbatim.
                    if let Some(tx) = state
                        .lock()
                        .unwrap()
                        .connections
                        .get(&id)
                        .map(|connection| connection.tx.clone())
                    {
                        let _ = tx.send(Out::Line(format!("-ERR '{message}'\r\n")));
                    }
                    break;
                }
            }
            Some("PONG") => {}
            Some("SUB") => {
                // SUB <subject> [queue] <sid>
                let subscription = match tokens.as_slice() {
                    [_, subject, sid] => Sub {
                        pattern: subject.to_string(),
                        queue: None,
                        sid: sid.to_string(),
                    },
                    [_, subject, queue, sid] => Sub {
                        pattern: subject.to_string(),
                        queue: Some(queue.to_string()),
                        sid: sid.to_string(),
                    },
                    _ => continue,
                };
                state
                    .lock()
                    .unwrap()
                    .connections
                    .entry(id)
                    .and_modify(|connection| connection.subs.push(subscription));
            }
            Some("UNSUB") => {
                if let Some(sid) = tokens.get(1) {
                    state
                        .lock()
                        .unwrap()
                        .connections
                        .entry(id)
                        .and_modify(|connection| {
                            connection.subs.retain(|sub| sub.sid != *sid);
                        });
                }
            }
            Some("PUB") => {
                // PUB <subject> [reply] <size>
                let (subject, reply, size) = match tokens.as_slice() {
                    [_, subject, size] => (*subject, None, size.parse::<usize>().unwrap_or(0)),
                    [_, subject, reply, size] => {
                        (*subject, Some(reply.to_string()), size.parse().unwrap_or(0))
                    }
                    _ => continue,
                };
                let mut payload = vec![0_u8; size];
                if reader.read_exact(&mut payload).await.is_err() {
                    break;
                }
                let mut crlf = [0_u8; 2];
                if reader.read_exact(&mut crlf).await.is_err() {
                    break;
                }
                deliver(&state, &record, subject, reply, payload);
            }
            _ => {}
        }
    }
    state.lock().unwrap().connections.remove(&id);
    // The entry's sender is gone, so the writer flushes what is already queued
    // (a refusal's `-ERR`) and then closes the socket.
    drop(writer);
}
