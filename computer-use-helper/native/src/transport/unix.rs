use crate::app::{parse_deadline_ms, request_deadline_instant, App};
use crate::backend::Backend;
use crate::transport::{EnqueueOutcome, QueuedRequest, RequestScheduler, TransportError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Matches the Agent/CLI contract and the macOS Swift helper:
/// explicit override, then FUTURE_HOME/run/computer-use.sock, then
/// HOME/.future/run/computer-use.sock.
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_SOCKET") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if let Ok(home) = std::env::var("FUTURE_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("run").join("computer-use.sock");
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".future").join("run").join("computer-use.sock")
}

fn existing_helper_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

fn is_strict_read_only_command(command: &str) -> bool {
    matches!(
        command,
        "status"
            | "list_apps"
            | "list_windows"
            | "find_apps"
            | "state"
            | "get_state"
            | "capabilities"
            | "receipt"
            | "frontmost"
    )
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                out.push_str(&canonical_json(&map[key]));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        _ => value.to_string(),
    }
}

/// Strictly read-only observations with identical target/parameters share one
/// queued entry. `requestId` and `deadlineMs` are per-client metadata and are
/// excluded from the key.
fn request_coalesce_key(req: &Value) -> Option<String> {
    let command = req.get("command")?.as_str()?.trim().to_lowercase();
    if !is_strict_read_only_command(&command) {
        return None;
    }
    let mut clone = req.clone();
    if let Some(object) = clone.as_object_mut() {
        object.remove("requestId");
        object.remove("deadlineMs");
    }
    Some(format!("{command}:{}", canonical_json(&clone)))
}

struct Waiter {
    request_id: Option<String>,
    deadline_ms: Option<Value>,
    reply: Sender<String>,
}

enum ServerEvent {
    Request { line: String, reply: Sender<String> },
    Disconnected(Value),
}

fn error_response(
    request_id: Option<&str>,
    deadline_ms: Option<&Value>,
    code: &str,
    message: &str,
) -> String {
    let mut response = json!({"ok": false, "code": code, "error": message});
    if let Some(request_id) = request_id {
        response["requestId"] = json!(request_id);
    }
    if let Some(deadline) = deadline_ms {
        response["deadlineMs"] = deadline.clone();
    }
    response.to_string()
}

fn response_for_waiter(response: &Value, waiter: &Waiter) -> String {
    let mut value = response.clone();
    if let Some(object) = value.as_object_mut() {
        if let Some(request_id) = waiter.request_id.as_deref() {
            object.insert("requestId".into(), json!(request_id));
        }
        if let Some(deadline) = waiter.deadline_ms.as_ref() {
            object.insert("deadlineMs".into(), deadline.clone());
        }
    }
    value.to_string()
}

#[derive(Default)]
struct ServerState {
    scheduler: RequestScheduler,
    groups: HashMap<String, Vec<Waiter>>,
    lines: HashMap<String, String>,
    next_seq: u64,
}

impl ServerState {
    fn handle_event<B: Backend>(&mut self, event: ServerEvent, app: &mut App<B>, now: Instant) {
        match event {
            ServerEvent::Request { line, reply } => self.admit(line, reply, now),
            ServerEvent::Disconnected(request) => app.release_held_for_request(&request),
        }
    }

    fn admit(&mut self, line: String, reply: Sender<String>, now: Instant) {
        let parsed = serde_json::from_str::<Value>(line.trim()).ok();
        let request_id = parsed
            .as_ref()
            .and_then(|value| value.get("requestId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let deadline_ms = parsed
            .as_ref()
            .and_then(|value| value.get("deadlineMs"))
            .filter(|value| !value.is_null())
            .cloned();
        let deadline = match parsed.as_ref() {
            Some(request) if deadline_ms.is_some() => parse_deadline_ms(request)
                .map(|ms| request_deadline_instant(ms, now, SystemTime::now())),
            _ => None,
        };
        let coalesce_key = parsed.as_ref().and_then(request_coalesce_key);
        let session_id = parsed
            .as_ref()
            .and_then(|value| value.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let internal_id = format!("#{}", self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        let queued = QueuedRequest {
            request_id: internal_id.clone(),
            session_id,
            mutating: coalesce_key.is_none(),
            coalesce_key,
            deadline,
        };
        let waiter = Waiter {
            request_id,
            deadline_ms,
            reply,
        };
        match self.scheduler.enqueue(queued, now) {
            EnqueueOutcome::Queued => {
                self.lines.insert(internal_id.clone(), line);
                self.groups.insert(internal_id, vec![waiter]);
            }
            EnqueueOutcome::Coalesced { into_request_id } => {
                self.groups.entry(into_request_id).or_default().push(waiter);
            }
            EnqueueOutcome::Full { .. } => {
                let text = error_response(
                    waiter.request_id.as_deref(),
                    waiter.deadline_ms.as_ref(),
                    "busy",
                    "Computer Use helper request queue is full; retry after the in-flight request finishes",
                );
                let _ = waiter.reply.send(text);
            }
            EnqueueOutcome::Expired { .. } => {
                let text = error_response(
                    waiter.request_id.as_deref(),
                    waiter.deadline_ms.as_ref(),
                    "deadline_exceeded",
                    "Request deadline expired while queued; no input was executed",
                );
                let _ = waiter.reply.send(text);
            }
        }
    }

    fn drain_expired(&mut self, now: Instant) {
        for expired in self.scheduler.drain_expired(now) {
            self.lines.remove(&expired.request_id);
            if let Some(waiters) = self.groups.remove(&expired.request_id) {
                for waiter in waiters {
                    let text = error_response(
                        waiter.request_id.as_deref(),
                        waiter.deadline_ms.as_ref(),
                        "deadline_exceeded",
                        "Request deadline expired while queued; no input was executed",
                    );
                    let _ = waiter.reply.send(text);
                }
            }
        }
    }

    fn dispatch_next<B: Backend>(&mut self, app: &mut App<B>, now: Instant) -> bool {
        let Some(queued) = self.scheduler.next_to_dispatch(now) else {
            return false;
        };
        let line = self.lines.remove(&queued.request_id).unwrap_or_default();
        let response = app.handle_line(&line);
        if let Some(waiters) = self.groups.remove(&queued.request_id) {
            for waiter in waiters {
                let text = response_for_waiter(&response, &waiter);
                let _ = waiter.reply.send(text);
            }
        }
        self.scheduler.complete_in_flight();
        true
    }
}

pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    let path = socket_path();
    if existing_helper_running(&path) {
        // A helper already serves this FutureOS home; never steal its socket.
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create socket directory {}: {e}", parent.display()))?;
        }
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener =
        UnixListener::bind(&path).map_err(|e| format!("bind {}: {e}", path.display()))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking {}: {e}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod {}: {e}", path.display()))?;

    let (events_tx, events_rx) = mpsc::channel::<ServerEvent>();
    let stop = Arc::new(AtomicBool::new(false));
    let accept_stop = Arc::clone(&stop);
    let accept_handle = std::thread::spawn(move || {
        while !accept_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let events = events_tx.clone();
                    std::thread::spawn(move || handle_connection_stream(stream, events));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });

    let mut state = ServerState::default();
    loop {
        while let Ok(event) = events_rx.try_recv() {
            state.handle_event(event, app, Instant::now());
        }
        state.drain_expired(Instant::now());
        if state.dispatch_next(app, Instant::now()) {
            if app.exit_requested {
                break;
            }
            continue;
        }
        if app.exit_requested {
            break;
        }
        match events_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => state.handle_event(event, app, Instant::now()),
            Err(mpsc::RecvTimeoutError::Timeout) => app.tick_idle(),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = accept_handle.join();
    let _ = std::fs::remove_file(&path);
    Ok(())
}

fn handle_connection_stream(stream: UnixStream, events: Sender<ServerEvent>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(45)));
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let read = match reader.read_line(&mut line) {
        Ok(read) => read,
        Err(_) => return,
    };
    if read == 0 {
        return;
    }
    let (reply_tx, reply_rx) = mpsc::channel::<String>();
    if events
        .send(ServerEvent::Request {
            line: line.clone(),
            reply: reply_tx,
        })
        .is_err()
    {
        return;
    }
    let response = match reply_rx.recv_timeout(Duration::from_secs(50)) {
        Ok(response) => response,
        Err(_) => return,
    };
    let wrote = writer
        .write_all(response.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush());
    if wrote.is_err() {
        if let Ok(request) = serde_json::from_str::<Value>(line.trim()) {
            let _ = events.send(ServerEvent::Disconnected(request));
        }
    }
}

pub fn request_once(payload: &str) -> Result<String, String> {
    request_once_timeout(payload, 5_000)
}

pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    let _ = wait_ms;
    let path = socket_path();
    let stream = UnixStream::connect(&path)
        .map_err(|e| TransportError::not_connected(format!("connect {}: {e}", path.display())))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(45)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut writer = stream
        .try_clone()
        .map_err(|e| TransportError::after_connect(format!("clone helper socket: {e}")))?;
    let line = format!("{}\n", payload.trim());
    writer
        .write_all(line.as_bytes())
        .map_err(|e| TransportError::after_connect(format!("write request: {e}")))?;
    writer.flush().ok();
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let read = reader
        .read_line(&mut response)
        .map_err(|e| TransportError::after_connect(format!("read response: {e}")))?;
    if read == 0 {
        return Err(TransportError::after_connect(
            "helper closed the connection without a response",
        ));
    }
    Ok(response.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_key_only_matches_strict_read_only_observations() {
        let first = json!({
            "command": "status", "requestId": "a", "deadlineMs": 1000, "sessionId": "s1"
        });
        let second = json!({
            "command": "status", "requestId": "b", "deadlineMs": 2000, "sessionId": "s1"
        });
        assert_eq!(request_coalesce_key(&first), request_coalesce_key(&second));

        let mut different_session = second.clone();
        different_session["sessionId"] = json!("s2");
        assert_ne!(
            request_coalesce_key(&first),
            request_coalesce_key(&different_session)
        );

        let mut different_params = second.clone();
        different_params["app"] = json!("Safari");
        assert_ne!(
            request_coalesce_key(&first),
            request_coalesce_key(&different_params)
        );

        assert_eq!(
            request_coalesce_key(&json!({"command": "tree", "app": "Safari"})),
            None,
            "tree is treated as mutating because it may switch apps"
        );
        assert_eq!(
            request_coalesce_key(&json!({"command": "click", "x": 1, "y": 2})),
            None
        );
    }

    #[test]
    fn coalesced_waiters_keep_their_own_request_metadata() {
        let response =
            json!({"ok": true, "requestId": "a", "deadlineMs": 1000, "helperEpoch": "e"});
        let (reply, _rx) = mpsc::channel();
        let waiter = Waiter {
            request_id: Some("b".into()),
            deadline_ms: Some(json!(2000)),
            reply,
        };
        let value: Value = serde_json::from_str(&response_for_waiter(&response, &waiter)).unwrap();
        assert_eq!(value["requestId"], "b");
        assert_eq!(value["deadlineMs"], 2000);
        assert_eq!(value["helperEpoch"], "e");
    }
}
