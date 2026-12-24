//! Newline-delimited JSON client for the optional Android accessibility
//! companion service (`computer-use-helper/android-service/`).
//!
//! The module is compiled on every platform so its pure-Rust protocol parsing
//! and fallback selection can be unit-tested on the development host. The
//! Android backend uses it when `FUTURE_CUA_ANDROID_SERVICE=host:port` is set
//! and the service answers, otherwise it keeps the shell/uiautomator path.

use crate::backend::{ax_line, AxNode, AxTree};
use base64::Engine;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const ANDROID_SERVICE_ENV: &str = "FUTURE_CUA_ANDROID_SERVICE";
pub const ANDROID_SERVICE_DEFAULT_PORT: u16 = 17331;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const IO_TIMEOUT: Duration = Duration::from_millis(900);
/// Screenshot replies carry a base64 PNG of the whole display, so they need a
/// longer read timeout than tree/action replies while staying bounded.
const SCREENSHOT_IO_TIMEOUT: Duration = Duration::from_millis(6000);
const MAX_SKIPPED_EVENT_LINES: usize = 8;

/// Prefix for mutating calls whose request was written to the service but whose
/// outcome could not be confirmed. Callers must not replay such an action.
pub const ACTION_OUTCOME_UNKNOWN_PREFIX: &str = "action outcome unknown: ";

/// Whether a mutating service error means the action may already have run.
pub fn action_outcome_unknown(error: &str) -> bool {
    error.starts_with(ACTION_OUTCOME_UNKNOWN_PREFIX)
}

struct SendFailure {
    message: String,
    may_have_dispatched: bool,
}

/// `host:port` endpoint of the Android companion service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidServiceEndpoint {
    pub host: String,
    pub port: u16,
}

impl AndroidServiceEndpoint {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    /// Parses `host:port`, optionally prefixed with `tcp://`. A bare host uses
    /// [`ANDROID_SERVICE_DEFAULT_PORT`]; empty hosts, port 0 and malformed
    /// ports are rejected.
    pub fn parse(raw: &str) -> Option<Self> {
        let mut text = raw.trim();
        if text.is_empty() {
            return None;
        }
        if let Some(rest) = text.strip_prefix("tcp://") {
            text = rest;
        }
        text = text.trim_end_matches('/');
        if text.is_empty() {
            return None;
        }
        if let Some(rest) = text.strip_prefix('[') {
            let (host, port_text) = rest.split_once(']')?;
            if host.trim().is_empty() {
                return None;
            }
            let port = match port_text.strip_prefix(':') {
                Some(port_text) => parse_port(port_text)?,
                None if port_text.is_empty() => ANDROID_SERVICE_DEFAULT_PORT,
                None => return None,
            };
            return Some(Self::new(host.trim(), port));
        }
        if let Some((host, port_text)) = text.rsplit_once(':') {
            if host.trim().is_empty() {
                return None;
            }
            if port_text.contains(':') {
                return None;
            }
            return Some(Self::new(host.trim(), parse_port(port_text)?));
        }
        Some(Self::new(text, ANDROID_SERVICE_DEFAULT_PORT))
    }

    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn from_env() -> Option<Self> {
        std::env::var(ANDROID_SERVICE_ENV)
            .ok()
            .and_then(|value| Self::parse(&value))
    }

    /// Resolves the companion endpoint for an on-device Android helper: an
    /// explicit `FUTURE_CUA_ANDROID_SERVICE` wins, otherwise the companion's
    /// loopback default is probed automatically.
    pub fn from_env_or_loopback() -> Self {
        Self::resolve(std::env::var(ANDROID_SERVICE_ENV).ok().as_deref())
    }

    /// Pure endpoint resolution shared by tests: blank or malformed values
    /// fall back to the companion's loopback default.
    pub fn resolve(configured: Option<&str>) -> Self {
        configured
            .and_then(Self::parse)
            .unwrap_or_else(|| Self::new("127.0.0.1", ANDROID_SERVICE_DEFAULT_PORT))
    }
}

impl FromStr for AndroidServiceEndpoint {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or(())
    }
}

fn parse_port(text: &str) -> Option<u16> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let port: u16 = trimmed.parse().ok()?;
    (port != 0).then_some(port)
}

/// One parsed line from the service: either a response to a request (with a
/// matching `id`) or an unsolicited accessibility event notification.
#[derive(Debug, Clone, PartialEq)]
pub enum AndroidServiceMessage {
    Reply(AndroidServiceReply),
    Event(Value),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AndroidServiceReply {
    pub id: Option<String>,
    pub ok: bool,
    pub result: Option<Value>,
    pub error: Option<String>,
}

/// Parses a single newline-delimited protocol line. Returns an error string
/// for blank lines, invalid JSON and objects that carry no `ok` flag.
pub fn parse_service_line(line: &str) -> Result<AndroidServiceMessage, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("empty protocol line".into());
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid service JSON: {e}"))?;
    let Value::Object(ref object) = value else {
        return Err("service line is not a JSON object".into());
    };
    if let Some(ok) = object.get("ok").and_then(Value::as_bool) {
        let id = object.get("id").and_then(|id| match id {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
        let error = match object.get("error") {
            Some(Value::String(text)) => Some(text.clone()),
            Some(Value::Null) | None => None,
            Some(other) => Some(other.to_string()),
        };
        let result = object.get("result").cloned().filter(|v| !v.is_null());
        return Ok(AndroidServiceMessage::Reply(AndroidServiceReply {
            id,
            ok,
            result,
            error,
        }));
    }
    if object.contains_key("event") || object.contains_key("op") {
        return Ok(AndroidServiceMessage::Event(value));
    }
    Err("service line has neither `ok` nor `event`".into())
}

/// Encodes a request as one newline-terminated JSON line.
pub fn encode_service_request(id: &str, op: &str, params: Value) -> String {
    let mut payload = match params {
        Value::Object(map) => Value::Object(map),
        Value::Null => json!({}),
        other => json!({ "value": other }),
    };
    if let Some(object) = payload.as_object_mut() {
        object.insert("id".into(), json!(id));
        object.insert("op".into(), json!(op));
    }
    let mut line = payload.to_string();
    line.push('\n');
    line
}

/// Bounded synchronous client: one connection per operation, connect/read/write
/// timeouts guarantee a dead or hung service cannot block the helper.
#[derive(Debug, Clone)]
pub struct AndroidServiceClient {
    endpoint: AndroidServiceEndpoint,
    next_id: Arc<AtomicU64>,
    session_id: Option<String>,
    request_id: Option<String>,
    helper_epoch: Option<String>,
}

impl AndroidServiceClient {
    pub fn new(endpoint: AndroidServiceEndpoint) -> Self {
        Self {
            endpoint,
            next_id: Arc::new(AtomicU64::new(1)),
            session_id: None,
            request_id: None,
            helper_epoch: None,
        }
    }

    /// Returns a clone carrying the shared-protocol request context. The
    /// request id counter is shared across clones so every call gets a unique
    /// wire id and service receipt key.
    pub fn with_context(
        mut self,
        session_id: &str,
        request_id: Option<&str>,
        helper_epoch: Option<&str>,
    ) -> Self {
        self.session_id = (!session_id.trim().is_empty()).then(|| session_id.trim().to_string());
        self.request_id = request_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        self.helper_epoch = helper_epoch
            .map(str::trim)
            .filter(|epoch| !epoch.is_empty())
            .map(str::to_string);
        self
    }

    pub fn connect(endpoint: AndroidServiceEndpoint) -> Option<Self> {
        Some(Self::new(endpoint))
    }

    pub fn from_env() -> Option<Self> {
        AndroidServiceEndpoint::from_env().map(Self::new)
    }

    pub fn endpoint(&self) -> &AndroidServiceEndpoint {
        &self.endpoint
    }

    fn next_request_id(&self) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("svc-{id}")
    }

    fn connect_stream(&self, io_timeout: Duration) -> Result<TcpStream, String> {
        let address = self.endpoint.address();
        let addrs = address
            .to_socket_addrs()
            .map_err(|e| format!("resolve {address}: {e}"))?
            .collect::<Vec<_>>();
        if addrs.is_empty() {
            return Err(format!("resolve {address}: no addresses"));
        }
        let mut last_error = String::new();
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    stream
                        .set_read_timeout(Some(io_timeout))
                        .map_err(|e| format!("set read timeout: {e}"))?;
                    stream
                        .set_write_timeout(Some(io_timeout))
                        .map_err(|e| format!("set write timeout: {e}"))?;
                    return Ok(stream);
                }
                Err(error) => last_error = format!("connect {addr}: {error}"),
            }
        }
        Err(last_error)
    }

    /// Sends one request and returns its `result` object, skipping up to
    /// [`MAX_SKIPPED_EVENT_LINES`] interleaved event notifications.
    pub fn call(&self, op: &str, params: Value) -> Result<Value, String> {
        self.call_with_timeout(op, params, IO_TIMEOUT, false)
    }

    /// Sends a mutating request with a service receipt id. If the reply is
    /// lost after the request was written, the receipt is queried once so an
    /// already-applied action is not reported as failed (and replayed by the
    /// caller's fallback path).
    fn call_mutating(&self, op: &str, params: Value) -> Result<Value, String> {
        self.call_with_timeout(op, params, IO_TIMEOUT, true)
    }

    fn call_with_timeout(
        &self,
        op: &str,
        params: Value,
        io_timeout: Duration,
        mutating: bool,
    ) -> Result<Value, String> {
        let id = self.next_request_id();
        let mut params = params;
        let mut receipt_id: Option<String> = None;
        if let Some(object) = params.as_object_mut() {
            if let Some(session) = self.session_id.as_deref() {
                object.insert("sessionId".into(), json!(session));
            }
            if let Some(epoch) = self.helper_epoch.as_deref() {
                object.insert("helperEpoch".into(), json!(epoch));
            }
            if mutating {
                let request_id = self.request_id.clone().unwrap_or_else(|| id.clone());
                object.insert("requestId".into(), json!(request_id));
                receipt_id = Some(request_id);
            }
        }
        let request = encode_service_request(&id, op, params);
        let failure = match self.send_once(&id, op, &request, io_timeout) {
            Ok(result) => return Ok(result),
            Err(failure) => failure,
        };
        // Only a request that may have reached the service needs receipt
        // recovery. A connect failure happened before any action was written.
        if let Some(request_id) = receipt_id.filter(|_| failure.may_have_dispatched) {
            let receipt_call_id = self.next_request_id();
            let receipt_request = encode_service_request(
                &receipt_call_id,
                "receipt",
                json!({ "requestId": request_id }),
            );
            if let Ok(Value::Object(receipt)) =
                self.send_once(&receipt_call_id, "receipt", &receipt_request, IO_TIMEOUT)
            {
                // `receipt` returns the original response envelope as its
                // `result`; send_once unwraps the outer envelope, leaving
                // that cached envelope. Its `result` is the action result.
                if receipt.get("ok").and_then(Value::as_bool) == Some(true) {
                    return Ok(receipt.get("result").cloned().unwrap_or(Value::Null));
                }
                if receipt.get("ok").and_then(Value::as_bool) == Some(false) {
                    let message = receipt
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("service reported the action failed");
                    return Err(message.to_string());
                }
            }
            return Err(format!(
                "{ACTION_OUTCOME_UNKNOWN_PREFIX}{}",
                failure.message
            ));
        }
        Err(failure.message)
    }

    fn send_once(
        &self,
        id: &str,
        op: &str,
        request: &str,
        io_timeout: Duration,
    ) -> Result<Value, SendFailure> {
        let mut stream = self
            .connect_stream(io_timeout)
            .map_err(|message| SendFailure {
                message,
                may_have_dispatched: false,
            })?;
        stream
            .write_all(request.as_bytes())
            .map_err(|e| SendFailure {
                message: format!("write {op}: {e}"),
                may_have_dispatched: true,
            })?;
        stream.flush().map_err(|e| SendFailure {
            message: format!("flush {op}: {e}"),
            may_have_dispatched: true,
        })?;
        let mut reader = BufReader::new(stream);
        let mut skipped = 0usize;
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).map_err(|e| SendFailure {
                message: format!("read {op}: {e}"),
                may_have_dispatched: true,
            })?;
            if read == 0 {
                return Err(SendFailure {
                    message: format!("{op}: service closed connection"),
                    may_have_dispatched: true,
                });
            }
            let message = parse_service_line(&line).map_err(|message| SendFailure {
                message,
                may_have_dispatched: true,
            })?;
            match message {
                AndroidServiceMessage::Event(_) => {
                    skipped += 1;
                    if skipped > MAX_SKIPPED_EVENT_LINES {
                        return Err(SendFailure {
                            message: format!("{op}: too many event lines before reply"),
                            may_have_dispatched: true,
                        });
                    }
                }
                AndroidServiceMessage::Reply(reply) => {
                    if reply.id.as_deref().is_some_and(|reply_id| reply_id != id) {
                        return Err(SendFailure {
                            message: format!(
                                "{op}: reply id {:?} does not match request id {id}",
                                reply.id
                            ),
                            may_have_dispatched: true,
                        });
                    }
                    if !reply.ok {
                        return Err(SendFailure {
                            message: reply
                                .error
                                .unwrap_or_else(|| format!("{op}: service returned ok=false")),
                            may_have_dispatched: false,
                        });
                    }
                    return Ok(reply.result.unwrap_or(Value::Null));
                }
            }
        }
    }

    pub fn ping(&self) -> Result<Value, String> {
        self.call("ping", json!({}))
    }

    pub fn status(&self) -> Result<AndroidServiceStatus, String> {
        let result = self.call("status", json!({}))?;
        parse_status_result(&result)
    }

    pub fn frontmost(&self) -> Result<AndroidServiceFrontmost, String> {
        let result = self.call("frontmost", json!({}))?;
        parse_frontmost_result(&result)
    }

    pub fn tree(
        &self,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AndroidServiceTree, String> {
        let result = self.call(
            "tree",
            json!({ "maxElements": max_elements, "maxDepth": max_depth }),
        )?;
        parse_tree_result(&result, max_elements, max_depth)
    }

    pub fn invoke(&self, node_id: &str) -> Result<String, String> {
        let result = self.call_mutating("invoke", json!({ "nodeId": node_id }))?;
        Ok(action_message(&result, "invoked with accessibility action"))
    }

    pub fn select(&self, node_id: &str) -> Result<String, String> {
        let result = self.call_mutating("select", json!({ "nodeId": node_id }))?;
        Ok(action_message(
            &result,
            "selected with accessibility action",
        ))
    }

    pub fn set_value(&self, node_id: &str, value: &str) -> Result<String, String> {
        let result =
            self.call_mutating("setValue", json!({ "nodeId": node_id, "value": value }))?;
        Ok(action_message(
            &result,
            "text set with accessibility action",
        ))
    }

    /// One-shot screenshot through `AccessibilityService.takeScreenshot`.
    pub fn screenshot(&self) -> Result<AndroidServiceScreenshot, String> {
        let result =
            self.call_with_timeout("screenshot", json!({}), SCREENSHOT_IO_TIMEOUT, false)?;
        parse_screenshot_result(&result)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidServiceScreenshot {
    pub width: u32,
    pub height: u32,
    pub rotation: Option<i32>,
    pub png: Vec<u8>,
}

fn parse_screenshot_result(result: &Value) -> Result<AndroidServiceScreenshot, String> {
    let format = result
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if format != "png" {
        return Err(format!(
            "screenshot result has unsupported format {:?}; expected png",
            format
        ));
    }
    let width = result.get("width").and_then(Value::as_i64).unwrap_or(0);
    let height = result.get("height").and_then(Value::as_i64).unwrap_or(0);
    if width <= 0 || height <= 0 || width > i32::MAX as i64 || height > i32::MAX as i64 {
        return Err(format!(
            "screenshot result has invalid dimensions {width}x{height}"
        ));
    }
    let encoded = result
        .get("data")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "screenshot result missing base64 data".to_string())?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| format!("screenshot result has invalid base64 data: {error}"))?;
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("screenshot result is not a PNG payload".into());
    }
    if let Some(declared) = result.get("bytes").and_then(Value::as_i64) {
        if declared < 0 || declared as usize != png.len() {
            return Err(format!(
                "screenshot result declared {declared} bytes but decoded {}",
                png.len()
            ));
        }
    }
    let rotation = result
        .get("rotation")
        .and_then(Value::as_i64)
        .map(|value| value as i32);
    Ok(AndroidServiceScreenshot {
        width: width as u32,
        height: height as u32,
        rotation,
        png,
    })
}

fn action_message(result: &Value, fallback: &str) -> String {
    result
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidServiceStatus {
    pub screen_width: i32,
    pub screen_height: i32,
    pub rotation: Option<i32>,
    pub ime_visible: bool,
}

fn parse_status_result(result: &Value) -> Result<AndroidServiceStatus, String> {
    let width = result
        .get("screenWidth")
        .and_then(Value::as_i64)
        .ok_or_else(|| "status result missing screenWidth".to_string())?;
    let height = result
        .get("screenHeight")
        .and_then(Value::as_i64)
        .ok_or_else(|| "status result missing screenHeight".to_string())?;
    if width <= 0 || height <= 0 {
        return Err("status result has non-positive screen size".into());
    }
    let rotation = result
        .get("rotation")
        .and_then(Value::as_i64)
        .map(|value| value as i32);
    let ime_visible = result
        .get("imeVisible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(AndroidServiceStatus {
        screen_width: width as i32,
        screen_height: height as i32,
        rotation,
        ime_visible,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct AndroidServiceFrontmost {
    pub app: Value,
    pub window_title: String,
    pub rotation: Option<i32>,
    pub ime_visible: bool,
}

fn parse_frontmost_result(result: &Value) -> Result<AndroidServiceFrontmost, String> {
    let package = result
        .get("package")
        .and_then(Value::as_str)
        .or_else(|| result.get("app").and_then(Value::as_str))
        .or_else(|| {
            result
                .get("app")
                .and_then(Value::as_object)
                .and_then(|app| app.get("app"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_string();
    if package.is_empty() {
        return Err("frontmost result missing package".into());
    }
    let pid = result
        .get("pid")
        .and_then(Value::as_i64)
        .or_else(|| {
            result
                .get("app")
                .and_then(Value::as_object)
                .and_then(|app| app.get("pid"))
                .and_then(Value::as_i64)
        })
        .unwrap_or(0);
    let window_title = result
        .get("windowTitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let rotation = result
        .get("rotation")
        .and_then(Value::as_i64)
        .map(|value| value as i32);
    let ime_visible = result
        .get("imeVisible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(AndroidServiceFrontmost {
        app: json!({
            "app": package,
            "bundleId": package,
            "pid": pid,
        }),
        window_title,
        rotation,
        ime_visible,
    })
}

/// A parsed accessibility tree plus the service node id -> hit target map.
#[derive(Debug, Clone)]
pub struct AndroidServiceTree {
    pub tree: AxTree,
    pub targets: Vec<(String, AndroidServiceTarget)>,
}

#[derive(Debug, Clone)]
pub struct AndroidServiceTarget {
    pub center_x: i64,
    pub center_y: i64,
    pub role: String,
    pub service_id: String,
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn parse_bounds_center(value: Option<&Value>) -> Option<(i64, i64)> {
    let bounds = value?;
    let numbers: Vec<i64> = match bounds {
        Value::Array(values) => values
            .iter()
            .filter_map(|entry| entry.as_i64().or_else(|| entry.as_f64().map(|v| v as i64)))
            .collect(),
        Value::String(text) => text
            .split(|c: char| !c.is_ascii_digit() && c != '-')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<i64>().ok())
            .collect(),
        Value::Object(map) => ["left", "top", "right", "bottom"]
            .iter()
            .map(|key| map.get(*key).and_then(Value::as_i64))
            .collect::<Option<Vec<i64>>>()
            .unwrap_or_default(),
        _ => return None,
    };
    if numbers.len() < 4 {
        return None;
    }
    let (left, top, right, bottom) = (numbers[0], numbers[1], numbers[2], numbers[3]);
    if right <= left || bottom <= top {
        return None;
    }
    Some(((left + right) / 2, (top + bottom) / 2))
}

/// Converts a `tree` result object into the backend's [`AxTree`] and target
/// map. Enforces `max_elements` / `max_depth` locally as a second bound so a
/// misbehaving service cannot overrun the helper's tree budget.
pub fn parse_tree_result(
    result: &Value,
    max_elements: usize,
    max_depth: usize,
) -> Result<AndroidServiceTree, String> {
    let nodes = result
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "tree result missing nodes array".to_string())?;
    let app = match result.get("app") {
        Some(Value::Object(map)) => Value::Object(map.clone()),
        Some(Value::String(package)) => {
            let pid = result.get("pid").and_then(Value::as_i64).unwrap_or(0);
            json!({ "app": package, "bundleId": package, "pid": pid })
        }
        _ => json!({ "app": "", "bundleId": "", "pid": 0 }),
    };
    let window_title = result
        .get("windowTitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut lines = Vec::new();
    let mut targets = Vec::new();
    let mut next_id = 0usize;
    let mut truncated = result
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut element_count = 0usize;
    let mut visited = 0usize;
    for entry in nodes {
        visited += 1;
        if visited > max_elements {
            truncated = true;
            break;
        }
        let depth = entry.get("depth").and_then(Value::as_u64).unwrap_or(0) as usize;
        if depth > max_depth {
            truncated = true;
            continue;
        }
        let role = string_field(entry, "role").unwrap_or_else(|| "node".to_string());
        let mut node = AxNode::new(depth, role.clone());
        node.title = string_field(entry, "title");
        node.description = string_field(entry, "description").or_else(|| {
            entry
                .get("desc")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        node.value = string_field(entry, "value");
        node.automation_id = string_field(entry, "automationId")
            .or_else(|| string_field(entry, "resourceId"))
            .or_else(|| string_field(entry, "id"));
        node.class_name = string_field(entry, "className").or_else(|| string_field(entry, "class"));
        node.patterns = entry
            .get("patterns")
            .and_then(Value::as_array)
            .map(|patterns| {
                patterns
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        node.value_writable = entry.get("valueWritable").and_then(Value::as_bool);
        node.focused = entry
            .get("focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        node.selected = entry
            .get("selected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        node.enabled = entry
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let center = parse_bounds_center(entry.get("bounds"));
        let actionable = entry
            .get("actionable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || entry
                .get("invokable")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || entry
                .get("selectable")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || entry
                .get("settable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let service_id = entry
            .get("nodeId")
            .or_else(|| entry.get("id"))
            .and_then(|id| match id {
                Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            });
        let mut helper_id = service_id.clone();
        if actionable {
            if let Some((cx, cy)) = center {
                let target_id = match helper_id.clone() {
                    Some(id) => id,
                    None => {
                        let id = loop {
                            let candidate = next_id.to_string();
                            next_id += 1;
                            if !nodes.iter().any(|n| {
                                n.get("id").and_then(Value::as_str) == Some(candidate.as_str())
                            }) {
                                break candidate;
                            }
                        };
                        helper_id = Some(id.clone());
                        node.id = Some(id.clone());
                        id
                    }
                };
                if let Some(service_id) = service_id {
                    targets.push((
                        target_id,
                        AndroidServiceTarget {
                            center_x: cx,
                            center_y: cy,
                            role: role.clone(),
                            service_id,
                        },
                    ));
                }
            }
        }
        if node.id.is_none() {
            node.id = helper_id;
        }
        element_count += 1;
        lines.push(ax_line(&node));
    }
    let actionable_count = targets.len();
    Ok(AndroidServiceTree {
        tree: AxTree {
            app,
            window_title,
            lines,
            element_count,
            actionable_count,
            truncated,
        },
        targets,
    })
}

/// Whether `dumpsys input_method` reports ADBKeyboard as the active IME.
///
/// Only the active IME identifiers (`mCurId` / `mCurMethodId`) are matched.
/// `mHaveConnection=true` is not required: some Android 16 ROMs (e.g. OnePlus
/// PJZ110) omit that field from `dumpsys input_method` even while ADBKeyboard
/// is the connected, active IME.
pub fn adb_keyboard_active(dumpsys_input_method: &str) -> bool {
    dumpsys_input_method.lines().any(|line| {
        (line.contains("mCurId=") || line.contains("mCurMethodId="))
            && line.contains("com.android.adbkeyboard")
    })
}

/// Which execution path an Android operation should use. Selection is pure so
/// the shell-fallback rule is unit-tested without a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidRoute {
    NativeService,
    Shell,
}

pub fn select_android_route(
    configured_endpoint: Option<&str>,
    probe_reachable: bool,
) -> AndroidRoute {
    if configured_endpoint
        .map(|value| AndroidServiceEndpoint::parse(value).is_some())
        .unwrap_or(false)
        && probe_reachable
    {
        AndroidRoute::NativeService
    } else {
        AndroidRoute::Shell
    }
}

/// Applies the fallback rule to an operation result: a successful service call
/// wins, any error yields `None` so the caller runs the shell path.
pub fn service_or_fallback<T>(result: Result<T, String>) -> Option<T> {
    result.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn parses_service_endpoints_with_defaults_and_rejects_garbage() {
        assert_eq!(
            AndroidServiceEndpoint::parse("127.0.0.1:17331"),
            Some(AndroidServiceEndpoint::new("127.0.0.1", 17331))
        );
        assert_eq!(
            AndroidServiceEndpoint::parse("  tcp://localhost:9000/  "),
            Some(AndroidServiceEndpoint::new("localhost", 9000))
        );
        assert_eq!(
            AndroidServiceEndpoint::parse("localhost"),
            Some(AndroidServiceEndpoint::new(
                "localhost",
                ANDROID_SERVICE_DEFAULT_PORT
            ))
        );
        assert_eq!(
            AndroidServiceEndpoint::parse("[::1]:17400"),
            Some(AndroidServiceEndpoint::new("::1", 17400))
        );
        assert_eq!(parse_port("0"), None);
        assert_eq!(AndroidServiceEndpoint::parse(""), None);
        assert_eq!(AndroidServiceEndpoint::parse(":17331"), None);
        assert_eq!(AndroidServiceEndpoint::parse("127.0.0.1:notaport"), None);
        assert_eq!(AndroidServiceEndpoint::parse("a:b:c"), None);
        assert_eq!(
            AndroidServiceEndpoint::resolve(None),
            AndroidServiceEndpoint::new("127.0.0.1", ANDROID_SERVICE_DEFAULT_PORT)
        );
        assert_eq!(
            AndroidServiceEndpoint::resolve(Some("10.0.0.2:9999")),
            AndroidServiceEndpoint::new("10.0.0.2", 9999)
        );
        assert_eq!(
            AndroidServiceEndpoint::resolve(Some("bad:port")),
            AndroidServiceEndpoint::new("127.0.0.1", ANDROID_SERVICE_DEFAULT_PORT)
        );
    }

    #[test]
    fn detects_active_adb_keyboard_without_the_connection_flag() {
        // OnePlus PJZ110 / Android 16 fixture: no `mHaveConnection` lines at all.
        let android16 = "InputMethodManagerService:\n  mCurMethodId=com.android.adbkeyboard/.AdbIME\n  mCurId=com.android.adbkeyboard/.AdbIME\n";
        assert!(!android16.contains("mHaveConnection"));
        assert!(adb_keyboard_active(android16));
        // Older ROMs still report the combined line with mHaveConnection=true.
        assert!(adb_keyboard_active(
            "  mCurId=com.android.adbkeyboard/.AdbIME mHaveConnection=true\n"
        ));
        // Only mCurMethodId present (another dump shape).
        assert!(adb_keyboard_active(
            "  mCurMethodId=com.android.adbkeyboard/.AdbIME\n"
        ));
        // Another IME is active even though ADBKeyboard is enabled/listed.
        let other = "  mCurMethodId=com.oplus.wetype/.WetypeIME\n  mCurId=com.oplus.wetype/.WetypeIME\n  mEnabledInputMethodsStr=com.oplus.wetype/.WetypeIME;com.android.adbkeyboard/.AdbIME\n";
        assert!(!adb_keyboard_active(other));
        assert!(!adb_keyboard_active(""));
    }

    #[test]
    fn encodes_one_line_requests_with_id_and_op() {
        let line = encode_service_request("svc-7", "tree", json!({"maxElements": 5}));
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["id"], "svc-7");
        assert_eq!(value["op"], "tree");
        assert_eq!(value["maxElements"], 5);
        let line = encode_service_request("svc-8", "ping", Value::Null);
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["id"], "svc-8");
        assert_eq!(value["op"], "ping");
    }

    #[test]
    fn parses_reply_ok_error_and_event_lines() {
        let ok = parse_service_line(
            r#"{"id":"1","ok":true,"result":{"screenWidth":1080,"screenHeight":2400}}"#,
        )
        .unwrap();
        match ok {
            AndroidServiceMessage::Reply(reply) => {
                assert!(reply.ok);
                assert_eq!(reply.id.as_deref(), Some("1"));
                assert_eq!(reply.result.unwrap()["screenWidth"], 1080);
            }
            other => panic!("expected reply, got {other:?}"),
        }
        let error = parse_service_line(r#"{"id":"2","ok":false,"error":"node is stale"}"#).unwrap();
        match error {
            AndroidServiceMessage::Reply(reply) => {
                assert!(!reply.ok);
                assert_eq!(reply.error.as_deref(), Some("node is stale"));
            }
            other => panic!("expected error reply, got {other:?}"),
        }
        let event = parse_service_line(
            r#"{"event":"accessibility","type":"TYPE_WINDOW_STATE_CHANGED","package":"com.example"}"#,
        )
        .unwrap();
        match event {
            AndroidServiceMessage::Event(value) => {
                assert_eq!(value["event"], "accessibility");
                assert_eq!(value["package"], "com.example");
            }
            other => panic!("expected event, got {other:?}"),
        }
        assert!(parse_service_line("").is_err());
        assert!(parse_service_line("not json").is_err());
        assert!(parse_service_line("{}").is_err());
        assert!(parse_service_line("[1,2]").is_err());
    }

    #[test]
    fn selects_service_only_when_configured_and_probe_succeeds() {
        assert_eq!(
            select_android_route(Some("127.0.0.1:17331"), true),
            AndroidRoute::NativeService
        );
        assert_eq!(
            select_android_route(Some("127.0.0.1:17331"), false),
            AndroidRoute::Shell
        );
        assert_eq!(select_android_route(None, true), AndroidRoute::Shell);
        assert_eq!(
            select_android_route(Some("bad:port"), true),
            AndroidRoute::Shell
        );
        assert_eq!(service_or_fallback(Ok::<_, String>(5)), Some(5));
        assert_eq!(service_or_fallback(Err::<i32, _>("down".into())), None);
    }

    #[test]
    fn parses_tree_result_into_ax_nodes_and_action_targets() {
        let result = json!({
            "app": "com.example.app",
            "pid": 42,
            "windowTitle": "MainActivity",
            "truncated": false,
            "nodes": [
                {
                    "nodeId": "n1",
                    "id": "save_button",
                    "depth": 0,
                    "role": "button",
                    "title": "Save",
                    "description": "Save changes",
                    "bounds": [10, 20, 110, 80],
                    "actionable": true,
                    "invokable": true,
                    "patterns": ["Click"],
                    "enabled": true
                },
                {
                    "nodeId": "n2",
                    "depth": 1,
                    "role": "textfield",
                    "value": "draft",
                    "bounds": [0, 100, 200, 160],
                    "settable": true,
                    "valueWritable": true,
                    "focused": true
                },
                {
                    "depth": 9,
                    "role": "view",
                    "bounds": [0, 200, 10, 210]
                },
                {
                    "nodeId": "n3",
                    "depth": 1,
                    "role": "checkbox",
                    "selected": true,
                    "bounds": "0,300,40,340",
                    "actionable": true
                }
            ]
        });
        let parsed = parse_tree_result(&result, 100, 3).unwrap();
        assert_eq!(parsed.tree.app["app"], "com.example.app");
        assert_eq!(parsed.tree.app["pid"], 42);
        assert_eq!(parsed.tree.window_title, "MainActivity");
        assert!(parsed.tree.truncated, "depth 9 node should set truncated");
        assert_eq!(parsed.tree.element_count, 3);
        assert_eq!(parsed.tree.actionable_count, 3);
        assert_eq!(parsed.tree.lines.len(), 3);
        assert!(parsed.tree.lines[0].contains("[n1] button \"Save\""));
        assert!(parsed.tree.lines[0].contains("desc \"Save changes\""));
        assert!(parsed.tree.lines[0].contains("automationId=\"save_button\""));
        assert!(parsed.tree.lines[1].contains("[n2] textfield"));
        assert!(parsed.tree.lines[1].contains("= \"draft\""));
        assert!(parsed.tree.lines[1].contains("(focused)"));
        assert!(parsed.tree.lines[1].contains("valueWritable=true"));
        assert!(parsed.tree.lines[2].contains("(selected)"));
        let targets: HashMap<String, AndroidServiceTarget> = parsed.targets.into_iter().collect();
        assert_eq!(targets["n1"].center_x, 60);
        assert_eq!(targets["n1"].center_y, 50);
        assert_eq!(targets["n1"].service_id, "n1");
        assert_eq!(targets["n3"].center_x, 20);
        assert_eq!(targets["n3"].center_y, 320);
        assert_eq!(targets["n2"].center_x, 100);
        assert_eq!(targets["n2"].center_y, 130);
        assert_eq!(targets["n2"].service_id, "n2");

        let truncated = parse_tree_result(&result, 1, 3).unwrap();
        assert!(truncated.tree.truncated);
        assert_eq!(truncated.tree.element_count, 1);
    }

    #[test]
    fn parses_status_and_frontmost_results_and_rejects_incomplete_ones() {
        let status = parse_status_result(&json!({
            "screenWidth": 1080,
            "screenHeight": 2400,
            "rotation": 1,
            "imeVisible": true
        }))
        .unwrap();
        assert_eq!(status.screen_width, 1080);
        assert_eq!(status.screen_height, 2400);
        assert_eq!(status.rotation, Some(1));
        assert!(status.ime_visible);
        let legacy =
            parse_status_result(&json!({"screenWidth": 1080, "screenHeight": 2400})).unwrap();
        assert_eq!(legacy.rotation, None);
        assert!(!legacy.ime_visible);
        assert!(parse_status_result(&json!({"screenWidth": 0})).is_err());

        let front = parse_frontmost_result(&json!({
            "package": "com.example.app",
            "pid": 77,
            "windowTitle": "Home",
            "rotation": 3,
            "imeVisible": true
        }))
        .unwrap();
        assert_eq!(front.app["app"], "com.example.app");
        assert_eq!(front.app["bundleId"], "com.example.app");
        assert_eq!(front.app["pid"], 77);
        assert_eq!(front.window_title, "Home");
        assert_eq!(front.rotation, Some(3));
        assert!(front.ime_visible);
        assert!(parse_frontmost_result(&json!({})).is_err());
    }

    #[test]
    fn parses_screenshot_results_and_rejects_malformed_payloads() {
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let shot = parse_screenshot_result(&json!({
            "format": "png",
            "width": 1080,
            "height": 2400,
            "bytes": png.len(),
            "rotation": 2,
            "data": encoded
        }))
        .unwrap();
        assert_eq!(shot.width, 1080);
        assert_eq!(shot.height, 2400);
        assert_eq!(shot.rotation, Some(2));
        assert_eq!(shot.png, png);

        assert!(parse_screenshot_result(&json!({
            "format": "jpeg", "width": 10, "height": 10, "data": encoded
        }))
        .is_err());
        assert!(parse_screenshot_result(&json!({
            "format": "png", "width": 0, "height": 10, "data": encoded
        }))
        .is_err());
        assert!(parse_screenshot_result(&json!({
            "format": "png", "width": 10, "height": 10, "data": "***not-base64***"
        }))
        .is_err());
        assert!(parse_screenshot_result(&json!({
            "format": "png", "width": 10, "height": 10, "data": base64::engine::general_purpose::STANDARD.encode(b"notpng")
        }))
        .is_err());
        assert!(parse_screenshot_result(&json!({
            "format": "png",
            "width": 10,
            "height": 10,
            "bytes": 1,
            "data": base64::engine::general_purpose::STANDARD.encode(png)
        }))
        .is_err());
        assert!(
            parse_screenshot_result(&json!({"format": "png", "width": 10, "height": 10})).is_err()
        );
    }

    #[test]
    fn client_requests_screenshot_with_matching_id_and_decodes_reply() {
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(request["op"], "screenshot");
            let id = request["id"].as_str().unwrap().to_string();
            let mut writer = stream;
            writer
                .write_all(
                    format!(
                        "{}\n",
                        json!({
                            "id": id,
                            "ok": true,
                            "result": {
                                "format": "png",
                                "width": 4,
                                "height": 2,
                                "bytes": png.len(),
                                "data": encoded
                            }
                        })
                    )
                    .as_bytes(),
                )
                .unwrap();
        });
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port));
        let shot = client.screenshot().unwrap();
        assert_eq!(shot.width, 4);
        assert_eq!(shot.height, 2);
        assert_eq!(shot.png, png);
        server.join().unwrap();
    }

    #[test]
    fn client_round_trips_over_loopback_and_skips_event_lines() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            let id = request["id"].as_str().unwrap().to_string();
            let mut writer = stream;
            writer
                .write_all(
                    format!(
                        "{}\n{}\n",
                        r#"{"event":"accessibility","type":"TYPE_WINDOW_CONTENT_CHANGED"}"#,
                        json!({"id": id, "ok": true, "result": {"pong": true}})
                    )
                    .as_bytes(),
                )
                .unwrap();
        });
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port));
        let result = client.ping().unwrap();
        assert_eq!(result["pong"], true);
        server.join().unwrap();

        // Second request on the same client hits a closed listener and fails
        // fast (fallback path) instead of hanging.
        assert!(client.ping().is_err());
    }

    #[test]
    fn client_forwards_session_context_and_shares_unique_request_ids() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                sender.send(request.clone()).unwrap();
                let id = request["id"].as_str().unwrap();
                let response = json!({"id": id, "ok": true, "result": {"message": "ok"}});
                stream.write_all(response.to_string().as_bytes()).unwrap();
                stream.write_all(b"\n").unwrap();
                stream.flush().unwrap();
            }
        });
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port))
            .with_context("session-a", None, Some("epoch-a"));
        client.clone().invoke("n0").unwrap();
        client.clone().select("n0").unwrap();
        server.join().unwrap();
        let first = receiver.recv().unwrap();
        let second = receiver.recv().unwrap();
        for request in [&first, &second] {
            assert_eq!(request["sessionId"], "session-a");
            assert_eq!(request["helperEpoch"], "epoch-a");
            assert_eq!(request["requestId"], request["id"]);
        }
        assert_ne!(first["id"], second["id"]);
        assert_ne!(first["requestId"], second["requestId"]);
    }

    #[test]
    fn unavailable_service_results_fall_back_without_erroring() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port));
        assert!(service_or_fallback(client.status().map(|s| s.screen_width)).is_none());
    }

    #[test]
    fn android_backend_still_reports_system_directed_route() {
        assert_eq!(AndroidRoute::Shell, select_android_route(None, true));
        // Host-side trait import check is trivial; the Android compilation
        // also asserts `AndroidBackend::new().directed_input_route()`.
        let _ = std::any::type_name::<dyn Backend>();
    }
    #[test]
    fn mutating_receipt_returns_cached_result_without_inner_ok_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            // Action request is received and applied, but its acknowledgement
            // is lost before the client reads it.
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let action: Value = serde_json::from_str(line.trim()).unwrap();
            drop(stream);
            // Receipt query returns the original envelope as `result`.
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let receipt_req: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(receipt_req["op"], "receipt");
            assert_eq!(receipt_req["requestId"], action["requestId"]);
            let response = json!({
                "id": receipt_req["id"],
                "ok": true,
                "result": {
                    "id": action["id"],
                    "ok": true,
                    "result": {"message": "invoked with accessibility action", "action": "ACTION_CLICK"}
                }
            });
            stream.write_all(response.to_string().as_bytes()).unwrap();
            stream.write_all(b"\n").unwrap();
        });
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port))
            .with_context("s", Some("req-1"), Some("epoch"));
        let result = client.invoke("n0").unwrap();
        assert!(result.contains("invoked with accessibility action"));
        server.join().unwrap();
    }

    #[test]
    fn mutating_call_without_receipt_is_marked_outcome_unknown() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            drop(stream);
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let receipt_req: Value = serde_json::from_str(line.trim()).unwrap();
            let response = json!({
                "id": receipt_req["id"],
                "ok": false,
                "error": "No recent receipt"
            });
            stream.write_all(response.to_string().as_bytes()).unwrap();
            stream.write_all(b"\n").unwrap();
        });
        let client = AndroidServiceClient::new(AndroidServiceEndpoint::new("127.0.0.1", port))
            .with_context("s", Some("req-2"), Some("epoch"));
        let error = client.select("n0").unwrap_err();
        assert!(action_outcome_unknown(&error), "{error}");
        server.join().unwrap();
    }
}
