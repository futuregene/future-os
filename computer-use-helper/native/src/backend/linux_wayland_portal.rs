//! xdg-desktop-portal ScreenCast + PipeWire capture path for Wayland-native
//! Linux sessions.
//!
//! The existing Wayland fallback in `linux.rs` shells out to `grim`,
//! `gnome-screenshot` or `spectacle`. Those tools understand wlroots/KDE/GNOME
//! specific protocols; this module implements the cross-desktop portal path:
//!
//! 1. `org.freedesktop.portal.ScreenCast` `CreateSession` → `SelectSources` →
//!    `Start`, each returning an `org.freedesktop.portal.Request` object path
//!    whose `Response` signal carries the result.
//! 2. `OpenPipeWireRemote` returns a PipeWire remote fd and the `Start` result
//!    names the stream node id.
//! 3. `gst-launch-1.0 pipewiresrc fd=… path=… num-buffers=1 ! videoconvert !
//!    pngenc ! fdsink fd=1` reads exactly one frame from that fd. GStreamer is
//!    only an external tool (no new native library dependency), so the musl
//!    cross-build keeps working.
//!
//! If the portal is unavailable/denied, the session reader is missing or the
//! handshake times out, callers fall back to the legacy `grim` chain. Every
//! blocking step is bounded: a worker thread performs the handshake and the
//! reading, while the caller waits with `recv_timeout`. A response that never
//! arrives therefore becomes a clear `portal_timeout` error instead of a hang.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use zbus::blocking::connection::Builder as ConnectionBuilder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{
    ObjectPath, OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value as ZValue,
};
use zbus::MatchRule;

pub const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
pub const SCREENCAST_INTERFACE: &str = "org.freedesktop.portal.ScreenCast";
pub const REMOTEDESKTOP_INTERFACE: &str = "org.freedesktop.portal.RemoteDesktop";
pub const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

/// Device types accepted by `RemoteDesktop.SelectDevices` (`types` bitmask).
pub const REMOTE_DEVICE_KEYBOARD: u32 = 1;
pub const REMOTE_DEVICE_POINTER: u32 = 2;
pub const REMOTE_DEVICE_TOUCHSCREEN: u32 = 4;

/// Linux evdev button codes for `RemoteDesktop.NotifyPointerButton`.
pub const PORTAL_BUTTON_LEFT: u32 = 0x110;
pub const PORTAL_BUTTON_RIGHT: u32 = 0x111;
pub const PORTAL_BUTTON_MIDDLE: u32 = 0x112;

pub const GST_LAUNCH_PROGRAM: &str = "gst-launch-1.0";
pub const RESTORE_TOKEN_FILE_ENV: &str = "FUTURE_CUA_PORTAL_RESTORE_TOKEN_FILE";
pub const RESTORE_TOKEN_FILE_NAME: &str = "wayland-portal.restore-token";

/// Source types accepted by `org.freedesktop.portal.ScreenCast.SelectSources`.
/// We ask for monitors: one monitor stream is the closest match to the
/// existing full-screen screenshot behaviour.
pub const SOURCE_TYPE_MONITOR: u32 = 1;

/// Cursor modes from the ScreenCast portal specification.
pub const CURSOR_MODE_HIDDEN: u32 = 1;
pub const CURSOR_MODE_EMBEDDED: u32 = 2;
pub const CURSOR_MODE_METADATA: u32 = 4;

/// Per-call D-Bus timeout, whole-handshake timeout and single-frame reader
/// timeout. All are short enough that a broken/missing portal falls back
/// quickly, and large enough for a first-time permission dialog.
pub const DEFAULT_METHOD_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
pub const DEFAULT_READER_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalTimeouts {
    pub method: Duration,
    pub handshake: Duration,
    pub reader: Duration,
}

impl Default for PortalTimeouts {
    fn default() -> Self {
        Self {
            method: DEFAULT_METHOD_TIMEOUT,
            handshake: DEFAULT_HANDSHAKE_TIMEOUT,
            reader: DEFAULT_READER_TIMEOUT,
        }
    }
}

/// A portal failure with a stable error code and a human-readable message.
/// The code is reused by the backend error when both the portal and the legacy
/// fallback tools fail, so callers can distinguish an absent portal from a
/// missing screenshot tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalError {
    pub code: &'static str,
    pub message: String,
}

impl PortalError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("portal_unavailable", message)
    }

    pub fn denied(message: impl Into<String>) -> Self {
        Self::new("portal_denied", message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new("portal_timeout", message)
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new("portal_protocol", message)
    }

    pub fn reader_unavailable(message: impl Into<String>) -> Self {
        Self::new("portal_reader_unavailable", message)
    }

    pub fn reader_failed(message: impl Into<String>) -> Self {
        Self::new("portal_reader_failed", message)
    }

    pub fn summary(&self) -> String {
        format!("{}: {}", self.code, self.message)
    }
}

impl std::fmt::Display for PortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary())
    }
}

impl std::error::Error for PortalError {}

/// Result of a completed portal capture, ready to decode as PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalCapture {
    pub png: Vec<u8>,
    pub node_id: u32,
    pub stream_count: usize,
    pub restore_token: Option<String>,
}

/// Options for one ScreenCast handshake. `handle_token` is the base token;
/// each request gets a distinct derived token so a portal that remembers
/// finished request paths never sees a collision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeOptions {
    pub handle_token: String,
    pub session_handle_token: String,
    pub cursor_mode: u32,
    pub multiple: bool,
    pub restore_token: Option<String>,
}

impl HandshakeOptions {
    pub fn new(restore_token: Option<String>) -> Self {
        Self {
            handle_token: generate_token("handle"),
            session_handle_token: generate_token("session"),
            cursor_mode: CURSOR_MODE_HIDDEN,
            multiple: false,
            restore_token,
        }
    }

    pub fn create_handle_token(&self) -> String {
        format!("{}_create", self.handle_token)
    }

    pub fn select_handle_token(&self) -> String {
        format!("{}_select", self.handle_token)
    }

    pub fn start_handle_token(&self) -> String {
        format!("{}_start", self.handle_token)
    }

    pub fn devices_handle_token(&self) -> String {
        format!("{}_devices", self.handle_token)
    }
}

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn generate_token(prefix: &str) -> String {
    let counter = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    format!(
        "future_cua_{prefix}_{}_{}_{}",
        std::process::id(),
        counter,
        nanos
    )
}

/// Portal handle tokens become the final object-path element of the request
/// path, so they must be non-empty and start with a non-digit.
pub fn is_valid_token(token: &str) -> bool {
    let mut chars = token.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Portal convention for request object paths:
/// `/org/freedesktop/portal/desktop/request/<sender>/<handle_token>` where the
/// unique bus name `:1.42` becomes `1_42`.
pub fn predicted_request_path(unique_name: &str, handle_token: &str) -> Option<String> {
    let sender = sanitize_sender(unique_name)?;
    if !is_valid_token(handle_token) {
        return None;
    }
    Some(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{handle_token}"
    ))
}

/// Portal convention for session object paths:
/// `/org/freedesktop/portal/desktop/session/<sender>/<session_handle_token>`.
pub fn predicted_session_path(unique_name: &str, session_handle_token: &str) -> Option<String> {
    let sender = sanitize_sender(unique_name)?;
    if !is_valid_token(session_handle_token) {
        return None;
    }
    Some(format!(
        "/org/freedesktop/portal/desktop/session/{sender}/{session_handle_token}"
    ))
}

fn sanitize_sender(unique_name: &str) -> Option<String> {
    let stripped = unique_name.trim().strip_prefix(':')?;
    if stripped.is_empty() {
        return None;
    }
    let san = stripped.replace('.', "_");
    if san
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        Some(san)
    } else {
        None
    }
}

/// Options for `ScreenCast.CreateSession`.
pub fn create_session_options(options: &HandshakeOptions) -> HashMap<String, ZValue<'static>> {
    let mut map = HashMap::new();
    map.insert(
        "handle_token".to_string(),
        ZValue::from(options.create_handle_token()),
    );
    map.insert(
        "session_handle_token".to_string(),
        ZValue::from(options.session_handle_token.clone()),
    );
    map
}

/// Options for `ScreenCast.SelectSources`.
pub fn select_sources_options(options: &HandshakeOptions) -> HashMap<String, ZValue<'static>> {
    let mut map = HashMap::new();
    map.insert(
        "handle_token".to_string(),
        ZValue::from(options.select_handle_token()),
    );
    map.insert("types".to_string(), ZValue::from(SOURCE_TYPE_MONITOR));
    map.insert("multiple".to_string(), ZValue::from(options.multiple));
    map.insert("cursor_mode".to_string(), ZValue::from(options.cursor_mode));
    if let Some(token) = options
        .restore_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        map.insert("restore_token".to_string(), ZValue::from(token.to_string()));
    }
    map
}

/// Options for `ScreenCast.Start`.
pub fn start_options(options: &HandshakeOptions) -> HashMap<String, ZValue<'static>> {
    let mut map = HashMap::new();
    map.insert(
        "handle_token".to_string(),
        ZValue::from(options.start_handle_token()),
    );
    map
}

/// Options for `ScreenCast.OpenPipeWireRemote`. The spec defines no options
/// for this call, so an empty `a{sv}` is sent.
pub fn open_pipewire_options() -> HashMap<String, ZValue<'static>> {
    HashMap::new()
}

/// Options for `RemoteDesktop.SelectDevices`.
pub fn remote_desktop_select_devices_options(
    options: &HandshakeOptions,
    device_types: u32,
) -> HashMap<String, ZValue<'static>> {
    let mut map = HashMap::new();
    map.insert(
        "handle_token".to_string(),
        ZValue::from(options.devices_handle_token()),
    );
    map.insert("types".to_string(), ZValue::from(device_types));
    map
}

/// Options for a direct `RemoteDesktop.Notify*` call (no options).
pub fn remote_desktop_input_options() -> HashMap<String, ZValue<'static>> {
    HashMap::new()
}

/// One ScreenCast stream returned by the portal.
#[derive(Debug, Clone, PartialEq)]
pub struct PortalStream {
    pub node_id: u32,
    pub properties: HashMap<String, OwnedValue>,
}

/// Decoded `org.freedesktop.portal.Request.Response` payload.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PortalResponse {
    pub code: u32,
    pub session_handle: Option<String>,
    pub streams: Vec<PortalStream>,
    pub restore_token: Option<String>,
}

/// Decode a Response signal body (`u` response code + `a{sv}` results).
pub fn parse_response(
    code: u32,
    results: HashMap<String, OwnedValue>,
) -> Result<PortalResponse, PortalError> {
    check_response_code(code)?;
    let session_handle = results.get("session_handle").and_then(value_as_string);
    let restore_token = results.get("restore_token").and_then(value_as_string);
    let streams = if results.contains_key("streams") {
        parse_streams(&results)?
    } else {
        Vec::new()
    };
    Ok(PortalResponse {
        code,
        session_handle,
        streams,
        restore_token,
    })
}

/// Parse a Start response, which must carry at least one stream node id.
pub fn parse_start_response(
    code: u32,
    results: HashMap<String, OwnedValue>,
) -> Result<PortalResponse, PortalError> {
    let response = parse_response(code, results)?;
    if response.streams.is_empty() {
        return Err(PortalError::protocol(
            "Start response did not include any ScreenCast stream",
        ));
    }
    Ok(response)
}

/// Map the portal's `Response` response code to a clear error:
/// 0 = success, 1 = cancelled/denied by the user, 2 = other failure.
pub fn check_response_code(code: u32) -> Result<(), PortalError> {
    match code {
        0 => Ok(()),
        1 => Err(PortalError::denied(
            "ScreenCast request was cancelled or denied by the user",
        )),
        2 => Err(PortalError::protocol(
            "ScreenCast request failed (portal response code 2)",
        )),
        other => Err(PortalError::protocol(format!(
            "unknown portal response code {other}"
        ))),
    }
}

/// Parse the `streams` entry of a Response result: `a(ua{sv})`.
pub fn parse_streams(
    results: &HashMap<String, OwnedValue>,
) -> Result<Vec<PortalStream>, PortalError> {
    let raw = results
        .get("streams")
        .ok_or_else(|| PortalError::protocol("portal response is missing `streams`"))?;
    let entries: Vec<(u32, HashMap<String, OwnedValue>)> = raw
        .try_clone()
        .map_err(|error| PortalError::protocol(format!("clone portal streams: {error}")))?
        .try_into()
        .map_err(|error| PortalError::protocol(format!("invalid portal streams: {error}")))?;
    Ok(entries
        .into_iter()
        .map(|(node_id, properties)| PortalStream {
            node_id,
            properties,
        })
        .collect())
}

fn value_as_string(value: &OwnedValue) -> Option<String> {
    match &**value {
        ZValue::Str(text) => Some(text.as_str().to_string()),
        ZValue::ObjectPath(path) => Some(path.as_str().to_string()),
        _ => None,
    }
}

/// Bounded execution helper: runs `work` on a worker thread and waits at most
/// `timeout` for the result. Used for the whole handshake and the PipeWire
/// reader so a silent portal/service can never block the helper forever.
pub fn run_bounded<T, F>(timeout: Duration, label: &'static str, work: F) -> Result<T, PortalError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, PortalError> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = work();
        let _ = sender.send(outcome);
    });
    match receiver.recv_timeout(timeout) {
        Ok(outcome) => outcome,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(PortalError::timeout(format!(
            "{label} timed out after {}ms",
            timeout.as_millis()
        ))),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(PortalError::protocol(format!(
            "{label} worker stopped before returning a result"
        ))),
    }
}

/// Which capture path produced a frame, plus the portal error that forced a
/// fallback (so diagnostics can report why the portal path was skipped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSource<T> {
    Portal(T),
    Fallback { value: T, portal_error: PortalError },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackFailure {
    pub portal: PortalError,
    pub fallback: PortalError,
}

impl FallbackFailure {
    pub fn summary(&self) -> String {
        format!(
            "portal ScreenCast: {}; fallback tools: {}",
            self.portal.summary(),
            self.fallback.summary()
        )
    }
}

/// Try the portal first; if it fails, use the legacy fallback. Returns the
/// portal error alongside a fallback result, and both errors when nothing
/// could capture.
pub fn portal_with_fallback<T>(
    portal: impl FnOnce() -> Result<T, PortalError>,
    fallback: impl FnOnce() -> Result<T, PortalError>,
) -> Result<CaptureSource<T>, FallbackFailure> {
    match portal() {
        Ok(value) => Ok(CaptureSource::Portal(value)),
        Err(portal_error) => match fallback() {
            Ok(value) => Ok(CaptureSource::Fallback {
                value,
                portal_error,
            }),
            Err(fallback) => Err(FallbackFailure {
                portal: portal_error,
                fallback,
            }),
        },
    }
}

/// Arguments passed to `gst-launch-1.0` to read one frame from the portal's
/// PipeWire remote. The fd is inherited across exec, so the very same number
/// is passed to `pipewiresrc fd=`.
pub fn gst_launch_args(fd: RawFd, node_id: u32) -> Vec<String> {
    vec![
        "-q".to_string(),
        "pipewiresrc".to_string(),
        format!("fd={fd}"),
        format!("path={node_id}"),
        "num-buffers=1".to_string(),
        "!".to_string(),
        "videoconvert".to_string(),
        "!".to_string(),
        "pngenc".to_string(),
        "!".to_string(),
        "fdsink".to_string(),
        "fd=1".to_string(),
    ]
}

/// Path of the optional persisted restore token. An explicit env override
/// wins; otherwise XDG state (`$XDG_STATE_HOME` or `~/.local/state`).
pub fn restore_token_path() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(RESTORE_TOKEN_FILE_ENV) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let state_home = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    let home = std::env::var("HOME").ok();
    restore_token_path_for(state_home.as_deref(), home.as_deref())
}

pub fn restore_token_path_for(
    xdg_state_home: Option<&Path>,
    home: Option<&str>,
) -> Option<PathBuf> {
    let base = xdg_state_home.map(Path::to_path_buf).or_else(|| {
        home.filter(|home| !home.trim().is_empty())
            .map(|home| PathBuf::from(home).join(".local").join("state"))
    })?;
    Some(
        base.join("future-computer-use-helper")
            .join(RESTORE_TOKEN_FILE_NAME),
    )
}

fn load_restore_token() -> Option<String> {
    let path = restore_token_path()?;
    let content = std::fs::read_to_string(path).ok()?;
    let token = content.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn store_restore_token(token: &str) {
    let Some(path) = restore_token_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, token);
}

/// Whether the external PipeWire frame reader exists in `PATH`.
pub fn reader_available() -> bool {
    find_program_in_path(GST_LAUNCH_PROGRAM).is_some()
}

pub fn find_program_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_program_in_paths(program, std::env::split_paths(&path))
}

pub fn find_program_in_paths<I>(program: &str, paths: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    for dir in paths {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

struct PortalSession {
    connection: Connection,
    fd: OwnedFd,
    node_id: u32,
    stream_count: usize,
    restore_token: Option<String>,
}

/// Capture the first ScreenCast stream as PNG bytes through the portal and
/// PipeWire. Fails fast with a `PortalError` when the portal is absent/denied,
/// the GStreamer reader is missing, or any bounded step times out.
pub fn capture_screen() -> Result<PortalCapture, PortalError> {
    capture_screen_with(PortalTimeouts::default())
}

pub fn capture_screen_with(timeouts: PortalTimeouts) -> Result<PortalCapture, PortalError> {
    if !reader_available() {
        return Err(PortalError::reader_unavailable(format!(
            "`{GST_LAUNCH_PROGRAM}` is not installed or not executable in PATH; portal ScreenCast needs it to read the PipeWire stream"
        )));
    }
    let session = run_bounded(
        timeouts.handshake,
        "portal ScreenCast handshake",
        move || open_portal_session(timeouts),
    )?;
    let PortalSession {
        connection,
        fd,
        node_id,
        stream_count,
        restore_token,
    } = session;
    let reader_timeout = timeouts.reader;
    let png = run_bounded(reader_timeout, "PipeWire frame read", move || {
        read_pipewire_frame(&connection, fd, node_id, reader_timeout)
    })?;
    Ok(PortalCapture {
        png,
        node_id,
        stream_count,
        restore_token,
    })
}

fn open_portal_session(timeouts: PortalTimeouts) -> Result<PortalSession, PortalError> {
    let connection = ConnectionBuilder::session()
        .map_err(|error| {
            PortalError::unavailable(format!("session D-Bus is unavailable: {error}"))
        })?
        .method_timeout(timeouts.method)
        .build()
        .map_err(|error| {
            PortalError::unavailable(format!("cannot connect to session D-Bus: {error}"))
        })?;
    let unique_name = connection
        .unique_name()
        .map(|name| name.as_str().to_string())
        .unwrap_or_default();

    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(PORTAL_BUS_NAME)
        .and_then(|builder| builder.interface(REQUEST_INTERFACE))
        .and_then(|builder| builder.member("Response"))
        .map_err(|error| {
            PortalError::protocol(format!("build portal Response match rule: {error}"))
        })?
        .build();
    let mut signals =
        MessageIterator::for_match_rule(rule, &connection, Some(32)).map_err(|error| {
            PortalError::unavailable(format!(
                "cannot subscribe to portal Response signals: {error}"
            ))
        })?;

    let restore_token = load_restore_token();
    let options = HandshakeOptions::new(restore_token.clone());

    // CreateSession → results carry session_handle.
    let create_opts = create_session_options(&options);
    let (create_response, _) = portal_request(
        &connection,
        &mut signals,
        SCREENCAST_INTERFACE,
        "CreateSession",
        &options.create_handle_token(),
        &(create_opts,),
        timeouts.method,
    )?;
    let session_handle = create_response
        .session_handle
        .or_else(|| predicted_session_path(&unique_name, &options.session_handle_token))
        .ok_or_else(|| {
            PortalError::protocol("CreateSession response did not include a session_handle")
        })?;
    let session_object = ObjectPath::try_from(session_handle.as_str()).map_err(|error| {
        PortalError::protocol(format!(
            "portal returned an invalid session_handle `{session_handle}`: {error}"
        ))
    })?;

    // SelectSources → success response has no results.
    let select_opts = select_sources_options(&options);
    portal_request(
        &connection,
        &mut signals,
        SCREENCAST_INTERFACE,
        "SelectSources",
        &options.select_handle_token(),
        &(session_object.clone(), select_opts),
        timeouts.method,
    )?;

    // Start → results carry streams (and optionally a restore_token).
    let start_opts = start_options(&options);
    let start_body = (session_object.clone(), "", start_opts);
    let (start_response, _) = portal_request(
        &connection,
        &mut signals,
        SCREENCAST_INTERFACE,
        "Start",
        &options.start_handle_token(),
        &start_body,
        timeouts.method,
    )?;
    let start_response = require_start_streams(start_response)?;
    let stream_count = start_response.streams.len();
    let node_id = start_response.streams[0].node_id;
    let restore_token = start_response.restore_token.clone().or(restore_token);
    if let Some(token) = start_response.restore_token.as_deref() {
        store_restore_token(token);
    }

    // OpenPipeWireRemote → direct method reply carrying a Unix fd.
    let open_opts = open_pipewire_options();
    let open_body = (session_object, open_opts);
    let reply = connection
        .call_method(
            Some(PORTAL_BUS_NAME),
            PORTAL_OBJECT_PATH,
            Some(SCREENCAST_INTERFACE),
            "OpenPipeWireRemote",
            &open_body,
        )
        .map_err(|error| map_portal_call_error("OpenPipeWireRemote", error, timeouts.method))?;
    let remote_fd: ZbusOwnedFd = reply.body().deserialize().map_err(|error| {
        PortalError::protocol(format!(
            "OpenPipeWireRemote reply did not contain a file descriptor: {error}"
        ))
    })?;
    let fd: OwnedFd = remote_fd.into();

    Ok(PortalSession {
        connection,
        fd,
        node_id,
        stream_count,
        restore_token,
    })
}

/// Map one typed character to its XKB/portal keysym; NUL is skipped.
pub fn wayland_text_keysym(ch: char) -> Option<u32> {
    let cp = ch as u32;
    match ch {
        '\n' | '\r' => Some(0xff0d),
        '\t' => Some(0xff09),
        _ if cp == 0 => None,
        _ if cp <= 0xff => Some(cp),
        _ => Some(0x0100_0000 | cp),
    }
}

/// An open RemoteDesktop portal session used for pointer/keyboard injection.
/// The session lives for as long as this value is kept alive; creating it may
/// prompt the user once, so callers cache it and drop it on any input error.
pub struct RemoteDesktopSession {
    connection: Connection,
    session_handle: String,
    pub device_types: u32,
}

impl RemoteDesktopSession {
    pub fn session_handle(&self) -> &str {
        &self.session_handle
    }

    fn session_object(&self) -> Result<ObjectPath<'_>, PortalError> {
        ObjectPath::try_from(self.session_handle.as_str()).map_err(|error| {
            PortalError::protocol(format!(
                "portal returned an invalid RemoteDesktop session_handle `{}`: {error}",
                self.session_handle
            ))
        })
    }

    fn notify<B>(&self, method: &'static str, body: &B) -> Result<(), PortalError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.connection
            .call_method(
                Some(PORTAL_BUS_NAME),
                PORTAL_OBJECT_PATH,
                Some(REMOTEDESKTOP_INTERFACE),
                method,
                body,
            )
            .map_err(|error| map_portal_call_error(method, error, DEFAULT_METHOD_TIMEOUT))
            .map(|_| ())
    }

    pub fn notify_pointer_motion(&self, dx: f64, dy: f64) -> Result<(), PortalError> {
        let session = self.session_object()?;
        let options = remote_desktop_input_options();
        self.notify("NotifyPointerMotion", &(session, options, dx, dy))
    }

    pub fn notify_pointer_motion_absolute(
        &self,
        stream: u32,
        x: f64,
        y: f64,
    ) -> Result<(), PortalError> {
        let session = self.session_object()?;
        let options = remote_desktop_input_options();
        self.notify(
            "NotifyPointerMotionAbsolute",
            &(session, options, stream, x, y),
        )
    }

    pub fn notify_pointer_button(&self, button: u32, pressed: bool) -> Result<(), PortalError> {
        let session = self.session_object()?;
        let options = remote_desktop_input_options();
        let state = u32::from(pressed);
        self.notify("NotifyPointerButton", &(session, options, button, state))
    }

    pub fn notify_keyboard_keycode(&self, keycode: u32, pressed: bool) -> Result<(), PortalError> {
        let session = self.session_object()?;
        let options = remote_desktop_input_options();
        let state = u32::from(pressed);
        self.notify("NotifyKeyboardKeycode", &(session, options, keycode, state))
    }

    pub fn notify_keyboard_keysym(&self, keysym: u32, pressed: bool) -> Result<(), PortalError> {
        let session = self.session_object()?;
        let options = remote_desktop_input_options();
        let state = u32::from(pressed);
        self.notify("NotifyKeyboardKeysym", &(session, options, keysym, state))
    }

    pub fn tap_keysym(&self, keysym: u32) -> Result<(), PortalError> {
        self.notify_keyboard_keysym(keysym, true)?;
        self.notify_keyboard_keysym(keysym, false)
    }

    pub fn type_text(&self, text: &str) -> Result<(), PortalError> {
        for ch in text.chars() {
            if let Some(keysym) = wayland_text_keysym(ch) {
                self.tap_keysym(keysym)?;
            }
        }
        Ok(())
    }
}

/// Open a RemoteDesktop portal session requesting keyboard and pointer
/// devices. Bounded by `timeouts.handshake`; fails fast with a `PortalError`
/// that callers turn into the existing ydotool/wtype fallback.
pub fn open_remote_desktop_session() -> Result<RemoteDesktopSession, PortalError> {
    open_remote_desktop_session_with(PortalTimeouts::default())
}

pub fn open_remote_desktop_session_with(
    timeouts: PortalTimeouts,
) -> Result<RemoteDesktopSession, PortalError> {
    run_bounded(timeouts.handshake, "RemoteDesktop handshake", move || {
        open_remote_desktop_session_inner(timeouts)
    })
}

fn open_remote_desktop_session_inner(
    timeouts: PortalTimeouts,
) -> Result<RemoteDesktopSession, PortalError> {
    let connection = ConnectionBuilder::session()
        .map_err(|error| {
            PortalError::unavailable(format!("session D-Bus is unavailable: {error}"))
        })?
        .method_timeout(timeouts.method)
        .build()
        .map_err(|error| {
            PortalError::unavailable(format!("cannot connect to session D-Bus: {error}"))
        })?;
    let unique_name = connection
        .unique_name()
        .map(|name| name.as_str().to_string())
        .unwrap_or_default();
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(PORTAL_BUS_NAME)
        .and_then(|builder| builder.interface(REQUEST_INTERFACE))
        .and_then(|builder| builder.member("Response"))
        .map_err(|error| {
            PortalError::protocol(format!("build portal Response match rule: {error}"))
        })?
        .build();
    let mut signals =
        MessageIterator::for_match_rule(rule, &connection, Some(32)).map_err(|error| {
            PortalError::unavailable(format!(
                "cannot subscribe to portal Response signals: {error}"
            ))
        })?;
    let device_types = REMOTE_DEVICE_KEYBOARD | REMOTE_DEVICE_POINTER;
    let options = HandshakeOptions::new(None);
    let create_opts = create_session_options(&options);
    let (create_response, _) = portal_request(
        &connection,
        &mut signals,
        REMOTEDESKTOP_INTERFACE,
        "CreateSession",
        &options.create_handle_token(),
        &(create_opts,),
        timeouts.method,
    )?;
    let session_handle = create_response
        .session_handle
        .or_else(|| predicted_session_path(&unique_name, &options.session_handle_token))
        .ok_or_else(|| {
            PortalError::protocol(
                "RemoteDesktop CreateSession response did not include a session_handle",
            )
        })?;
    let session_object = ObjectPath::try_from(session_handle.as_str()).map_err(|error| {
        PortalError::protocol(format!(
            "portal returned an invalid session_handle `{session_handle}`: {error}"
        ))
    })?;
    let devices_opts = remote_desktop_select_devices_options(&options, device_types);
    portal_request(
        &connection,
        &mut signals,
        REMOTEDESKTOP_INTERFACE,
        "SelectDevices",
        &options.devices_handle_token(),
        &(session_object.clone(), devices_opts),
        timeouts.method,
    )?;
    let start_opts = start_options(&options);
    let start_body = (session_object, "", start_opts);
    portal_request(
        &connection,
        &mut signals,
        REMOTEDESKTOP_INTERFACE,
        "Start",
        &options.start_handle_token(),
        &start_body,
        timeouts.method,
    )?;
    Ok(RemoteDesktopSession {
        connection,
        session_handle,
        device_types,
    })
}

fn require_start_streams(response: PortalResponse) -> Result<PortalResponse, PortalError> {
    if response.streams.is_empty() {
        Err(PortalError::protocol(
            "Start response did not include any ScreenCast stream",
        ))
    } else {
        Ok(response)
    }
}

fn portal_request<B>(
    connection: &Connection,
    signals: &mut MessageIterator,
    interface: &'static str,
    method: &'static str,
    handle_token: &str,
    body: &B,
    timeout: Duration,
) -> Result<(PortalResponse, String), PortalError>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let reply = connection
        .call_method(
            Some(PORTAL_BUS_NAME),
            PORTAL_OBJECT_PATH,
            Some(interface),
            method,
            body,
        )
        .map_err(|error| map_portal_call_error(method, error, timeout))?;
    let request_path: OwnedObjectPath = reply.body().deserialize().map_err(|error| {
        PortalError::protocol(format!(
            "{method} reply did not contain a request object path: {error}"
        ))
    })?;
    let request_path = request_path.as_str().to_string();
    let predicted = connection
        .unique_name()
        .and_then(|name| predicted_request_path(name.as_str(), handle_token));
    let mut expected = vec![request_path.clone()];
    if let Some(predicted) = predicted {
        if predicted != request_path {
            expected.push(predicted);
        }
    }
    let response = wait_for_response(signals, &expected)?;
    Ok((response, request_path))
}

fn wait_for_response(
    signals: &mut MessageIterator,
    expected_paths: &[String],
) -> Result<PortalResponse, PortalError> {
    for message in signals.by_ref() {
        let message = message.map_err(|error| {
            PortalError::protocol(format!("portal Response signal stream error: {error}"))
        })?;
        let header = message.header();
        let is_request_response = header
            .interface()
            .map(|interface| interface.as_str() == REQUEST_INTERFACE)
            .unwrap_or(false)
            && header
                .member()
                .map(|member| member.as_str() == "Response")
                .unwrap_or(false);
        if !is_request_response {
            continue;
        }
        let path = header
            .path()
            .map(|path| path.as_str().to_string())
            .unwrap_or_default();
        if !expected_paths.is_empty() && !expected_paths.iter().any(|p| p == &path) {
            continue;
        }
        let (code, results) = decode_response_body(&message)?;
        return parse_response(code, results);
    }
    Err(PortalError::protocol(
        "portal Response signal stream ended before a response arrived",
    ))
}

fn decode_response_body(
    message: &zbus::Message,
) -> Result<(u32, HashMap<String, OwnedValue>), PortalError> {
    message.body().deserialize().map_err(|error| {
        PortalError::protocol(format!(
            "portal Response signal body is not (u, a{{sv}}): {error}"
        ))
    })
}

fn map_portal_call_error(method: &str, error: zbus::Error, timeout: Duration) -> PortalError {
    let text = error.to_string();
    if let zbus::Error::MethodError(name, _, _) = &error {
        let name = name.as_str();
        if name.contains("Cancelled") || name.contains("Denied") {
            return PortalError::denied(format!("{method} was cancelled by the portal: {text}"));
        }
        if name.contains("ServiceUnknown") || name.contains("NameHasNoOwner") {
            return PortalError::unavailable(format!(
                "{method}: xdg-desktop-portal ScreenCast service is not available: {text}"
            ));
        }
        return PortalError::protocol(format!("{method} returned D-Bus error {name}: {text}"));
    }
    if matches!(error, zbus::Error::InputOutput(_) | zbus::Error::Failure(_)) {
        return PortalError::timeout(format!(
            "{method} failed or timed out after {}ms: {text}",
            timeout.as_millis()
        ));
    }
    PortalError::unavailable(format!("{method} failed: {text}"))
}

fn read_pipewire_frame(
    connection: &Connection,
    fd: OwnedFd,
    node_id: u32,
    timeout: Duration,
) -> Result<Vec<u8>, PortalError> {
    // Keep the portal D-Bus connection and fd alive while the reader runs;
    // dropping either may tear down the PipeWire session.
    let _connection = connection;
    let reader = find_program_in_path(GST_LAUNCH_PROGRAM).ok_or_else(|| {
        PortalError::reader_unavailable(format!(
            "`{GST_LAUNCH_PROGRAM}` is not installed or not executable in PATH"
        ))
    })?;
    let raw_fd = fd.as_raw_fd();
    clear_cloexec(raw_fd).map_err(|error| {
        PortalError::reader_failed(format!(
            "cannot make portal PipeWire fd {raw_fd} inheritable: {error}"
        ))
    })?;
    let mut command = Command::new(&reader);
    command
        .args(gst_launch_args(raw_fd, node_id))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        PortalError::reader_failed(format!(
            "cannot start `{}` for PipeWire capture: {error}",
            reader.display()
        ))
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| PortalError::reader_failed("gst-launch stdout pipe is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| PortalError::reader_failed("gst-launch stderr pipe is unavailable"))?;
    let out_reader = std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let err_reader = std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let stderr = err_reader.join().unwrap_or_default();
                    return Err(PortalError::timeout(format!(
                        "`{GST_LAUNCH_PROGRAM}` did not finish reading the PipeWire frame within {}ms (stderr: {})",
                        timeout.as_millis(),
                        String::from_utf8_lossy(&stderr).trim()
                    )));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PortalError::reader_failed(format!(
                    "cannot wait for `{GST_LAUNCH_PROGRAM}`: {error}"
                )));
            }
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        return Err(PortalError::reader_failed(format!(
            "`{GST_LAUNCH_PROGRAM}` exited with {status}: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    if stdout.is_empty() {
        let detail = String::from_utf8_lossy(&stderr);
        let detail = detail.trim();
        return Err(PortalError::reader_failed(format!(
            "`{GST_LAUNCH_PROGRAM}` produced no PNG data{}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        )));
    }
    Ok(stdout)
}

fn clear_cloexec(fd: RawFd) -> Result<(), std::io::Error> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let updated = flags & !libc::FD_CLOEXEC;
    if updated != flags {
        let result = unsafe { libc::fcntl(fd, libc::F_SETFD, updated) };
        if result < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn owned(value: impl Into<ZValue<'static>>) -> OwnedValue {
        OwnedValue::try_from(value.into()).expect("owned value")
    }

    fn owned_str(value: &str) -> OwnedValue {
        owned(value.to_string())
    }

    fn string_opt(map: &HashMap<String, ZValue<'static>>, key: &str) -> Option<String> {
        match map.get(key) {
            Some(ZValue::Str(text)) => Some(text.as_str().to_string()),
            _ => None,
        }
    }

    fn u32_opt(map: &HashMap<String, ZValue<'static>>, key: &str) -> Option<u32> {
        match map.get(key) {
            Some(ZValue::U32(value)) => Some(*value),
            _ => None,
        }
    }

    fn bool_opt(map: &HashMap<String, ZValue<'static>>, key: &str) -> Option<bool> {
        match map.get(key) {
            Some(ZValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    fn sample_options(restore_token: Option<&str>) -> HandshakeOptions {
        HandshakeOptions {
            handle_token: "future_handle".to_string(),
            session_handle_token: "future_session".to_string(),
            cursor_mode: CURSOR_MODE_HIDDEN,
            multiple: false,
            restore_token: restore_token.map(str::to_string),
        }
    }

    #[test]
    fn option_builders_include_tokens_types_and_restore_token() {
        let options = sample_options(Some("restore-123"));
        let create = create_session_options(&options);
        assert_eq!(
            string_opt(&create, "handle_token").as_deref(),
            Some("future_handle_create")
        );
        assert_eq!(
            string_opt(&create, "session_handle_token").as_deref(),
            Some("future_session")
        );

        let select = select_sources_options(&options);
        assert_eq!(
            string_opt(&select, "handle_token").as_deref(),
            Some("future_handle_select")
        );
        assert_eq!(u32_opt(&select, "types"), Some(SOURCE_TYPE_MONITOR));
        assert_eq!(bool_opt(&select, "multiple"), Some(false));
        assert_eq!(u32_opt(&select, "cursor_mode"), Some(CURSOR_MODE_HIDDEN));
        assert_eq!(
            string_opt(&select, "restore_token").as_deref(),
            Some("restore-123")
        );

        let start = start_options(&options);
        assert_eq!(
            string_opt(&start, "handle_token").as_deref(),
            Some("future_handle_start")
        );
        assert!(open_pipewire_options().is_empty());

        let without_restore = select_sources_options(&sample_options(None));
        assert!(!without_restore.contains_key("restore_token"));
        let blank_restore = select_sources_options(&sample_options(Some("   ")));
        assert!(!blank_restore.contains_key("restore_token"));
    }

    #[test]
    fn generated_handshake_tokens_are_valid_and_distinct() {
        let first = HandshakeOptions::new(None);
        let second = HandshakeOptions::new(Some("token".into()));
        for token in [
            first.handle_token.as_str(),
            first.session_handle_token.as_str(),
            second.handle_token.as_str(),
        ] {
            assert!(is_valid_token(token), "invalid token: {token}");
        }
        assert_ne!(first.handle_token, first.session_handle_token);
        assert_ne!(first.handle_token, second.handle_token);
        assert_ne!(first.create_handle_token(), first.select_handle_token());
        assert_ne!(first.select_handle_token(), first.start_handle_token());
        assert!(!is_valid_token(""));
        assert!(!is_valid_token("1starts_with_digit"));
        assert!(!is_valid_token("has-dash"));
    }

    #[test]
    fn predicted_paths_follow_portal_convention() {
        assert_eq!(
            predicted_request_path(":1.42", "my_token").as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_42/my_token")
        );
        assert_eq!(
            predicted_session_path(":1.42", "session_7").as_deref(),
            Some("/org/freedesktop/portal/desktop/session/1_42/session_7")
        );
        assert_eq!(predicted_request_path("not-unique", "token"), None);
        assert_eq!(predicted_request_path(":1.42", "bad-token"), None);
        assert_eq!(predicted_session_path(":1.42", ""), None);
    }

    #[test]
    fn parses_successful_start_response_streams_and_restore_token() {
        let mut properties = HashMap::<String, OwnedValue>::new();
        properties.insert("source_type".into(), owned(SOURCE_TYPE_MONITOR));
        properties.insert("size".into(), owned(vec![(1920i32, 1080i32)]));
        let streams_value = ZValue::from(vec![(42u32, properties.clone())]);
        let mut results = HashMap::<String, OwnedValue>::new();
        results.insert("streams".into(), owned(streams_value));
        results.insert("restore_token".into(), owned_str("restore-abc"));
        let session_path =
            ObjectPath::try_from("/org/freedesktop/portal/desktop/session/1_42/future_session")
                .unwrap();
        results.insert(
            "session_handle".into(),
            OwnedValue::try_from(ZValue::from(session_path)).unwrap(),
        );

        let response = parse_start_response(0, results).unwrap();
        assert_eq!(response.code, 0);
        assert_eq!(
            response.session_handle.as_deref(),
            Some("/org/freedesktop/portal/desktop/session/1_42/future_session")
        );
        assert_eq!(response.restore_token.as_deref(), Some("restore-abc"));
        assert_eq!(response.streams.len(), 1);
        assert_eq!(response.streams[0].node_id, 42);
        assert_eq!(response.streams[0].properties, properties);
    }

    #[test]
    fn response_codes_and_missing_streams_map_to_clear_errors() {
        let denied = parse_response(1, HashMap::new()).unwrap_err();
        assert_eq!(denied.code, "portal_denied");
        assert!(denied.message.contains("cancelled or denied"));

        let failed = parse_response(2, HashMap::new()).unwrap_err();
        assert_eq!(failed.code, "portal_protocol");
        assert!(failed.message.contains("response code 2"));

        let unknown = parse_response(7, HashMap::new()).unwrap_err();
        assert_eq!(unknown.code, "portal_protocol");
        assert!(unknown.message.contains("unknown portal response code 7"));

        let mut results = HashMap::<String, OwnedValue>::new();
        results.insert(
            "streams".into(),
            owned(Vec::<(u32, HashMap<String, OwnedValue>)>::new()),
        );
        let ok = parse_response(0, results).unwrap();
        assert!(ok.streams.is_empty());

        let empty_start = parse_start_response(0, HashMap::new()).unwrap_err();
        assert_eq!(empty_start.code, "portal_protocol");
        assert!(empty_start
            .message
            .contains("did not include any ScreenCast stream"));
    }

    #[test]
    fn parse_streams_rejects_malformed_values() {
        let mut results = HashMap::<String, OwnedValue>::new();
        results.insert("streams".into(), owned(7u32));
        let error = parse_streams(&results).unwrap_err();
        assert_eq!(error.code, "portal_protocol");
        assert!(error.message.contains("invalid portal streams"));

        let missing = parse_streams(&HashMap::new()).unwrap_err();
        assert_eq!(missing.code, "portal_protocol");
        assert!(missing.message.contains("missing `streams`"));

        let mut wrong_shape = HashMap::<String, OwnedValue>::new();
        wrong_shape.insert("streams".into(), owned(vec![(1u32, 2u32)]));
        let error = parse_streams(&wrong_shape).unwrap_err();
        assert_eq!(error.code, "portal_protocol");
    }

    #[test]
    fn run_bounded_times_out_and_propagates_results() {
        let value = run_bounded(Duration::from_secs(1), "fast", || Ok(42u32)).unwrap();
        assert_eq!(value, 42);

        let failure = run_bounded::<u32, _>(Duration::from_secs(1), "error", || {
            Err(PortalError::denied("nope"))
        })
        .unwrap_err();
        assert_eq!(failure.code, "portal_denied");

        let started = Instant::now();
        let timed_out = run_bounded(Duration::from_millis(40), "slow", || {
            std::thread::sleep(Duration::from_millis(300));
            Ok(1u8)
        })
        .unwrap_err();
        assert_eq!(timed_out.code, "portal_timeout");
        assert!(timed_out.message.contains("slow timed out"));
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "timeout should return before the worker finishes"
        );

        let panicked =
            run_bounded::<u8, _>(Duration::from_secs(1), "panic", || panic!("boom")).unwrap_err();
        assert_eq!(panicked.code, "portal_protocol");
        assert!(panicked.message.contains("worker stopped"));
    }

    #[test]
    fn fallback_uses_portal_first_and_reports_both_errors() {
        let fallback_called = Cell::new(false);
        let result = portal_with_fallback(
            || Ok("portal-frame"),
            || {
                fallback_called.set(true);
                Ok("tool-frame")
            },
        )
        .unwrap();
        assert_eq!(result, CaptureSource::Portal("portal-frame"));
        assert!(!fallback_called.get());

        let fallback_called = Cell::new(false);
        let result = portal_with_fallback::<&str>(
            || Err(PortalError::timeout("handshake timed out")),
            || {
                fallback_called.set(true);
                Ok("tool-frame")
            },
        )
        .unwrap();
        assert!(fallback_called.get());
        match result {
            CaptureSource::Fallback {
                value,
                portal_error,
            } => {
                assert_eq!(value, "tool-frame");
                assert_eq!(portal_error.code, "portal_timeout");
            }
            other => panic!("unexpected capture source: {other:?}"),
        }

        let failure = portal_with_fallback::<&str>(
            || Err(PortalError::reader_unavailable("no gst-launch")),
            || Err(PortalError::new("display_unavailable", "no grim")),
        )
        .unwrap_err();
        assert_eq!(failure.portal.code, "portal_reader_unavailable");
        assert_eq!(failure.fallback.code, "display_unavailable");
        let summary = failure.summary();
        assert!(summary.contains("portal ScreenCast"));
        assert!(summary.contains("fallback tools"));
        assert!(summary.contains("no gst-launch"));
        assert!(summary.contains("no grim"));
    }

    #[test]
    fn gst_launch_args_read_one_frame_from_portal_fd() {
        let args = gst_launch_args(7, 42);
        assert_eq!(args[0], "-q");
        assert_eq!(args[1], "pipewiresrc");
        assert!(args.contains(&"fd=7".to_string()));
        assert!(args.contains(&"path=42".to_string()));
        assert!(args.contains(&"num-buffers=1".to_string()));
        assert!(args.contains(&"pngenc".to_string()));
        assert!(args.contains(&"fdsink".to_string()));
        assert!(args.contains(&"fd=1".to_string()));
        assert_eq!(args.iter().filter(|arg| arg.as_str() == "!").count(), 3);
    }

    #[test]
    fn restore_token_path_prefers_xdg_state_then_home() {
        let xdg = Path::new("/tmp/state");
        assert_eq!(
            restore_token_path_for(Some(xdg), Some("/home/user")),
            Some(PathBuf::from(
                "/tmp/state/future-computer-use-helper/wayland-portal.restore-token"
            ))
        );
        assert_eq!(
            restore_token_path_for(None, Some("/home/user")),
            Some(PathBuf::from(
                "/home/user/.local/state/future-computer-use-helper/wayland-portal.restore-token"
            ))
        );
        assert_eq!(restore_token_path_for(None, Some("")), None);
        assert_eq!(restore_token_path_for(None, None), None);
    }

    #[test]
    fn remote_desktop_options_and_keysym_mapping_are_stable() {
        let options = sample_options(None);
        let devices = remote_desktop_select_devices_options(
            &options,
            REMOTE_DEVICE_KEYBOARD | REMOTE_DEVICE_POINTER,
        );
        assert_eq!(
            string_opt(&devices, "handle_token").as_deref(),
            Some("future_handle_devices")
        );
        assert_eq!(
            u32_opt(&devices, "types"),
            Some(REMOTE_DEVICE_KEYBOARD | REMOTE_DEVICE_POINTER)
        );
        assert!(remote_desktop_input_options().is_empty());
        assert_eq!(wayland_text_keysym('a'), Some(0x61));
        assert_eq!(wayland_text_keysym('\n'), Some(0xff0d));
        assert_eq!(wayland_text_keysym('\t'), Some(0xff09));
        assert_eq!(wayland_text_keysym('\0'), None);
        assert_eq!(wayland_text_keysym('中'), Some(0x0100_4e2d));
        assert_eq!(PORTAL_BUTTON_LEFT, 0x110);
        assert_eq!(PORTAL_BUTTON_RIGHT, 0x111);
        assert_eq!(PORTAL_BUTTON_MIDDLE, 0x112);
    }

    #[test]
    fn remote_desktop_response_without_streams_is_accepted() {
        let response = parse_response(0, HashMap::new()).unwrap();
        assert_eq!(response.code, 0);
        assert!(response.session_handle.is_none());
        let cancelled = parse_response(1, HashMap::new()).unwrap_err();
        assert_eq!(cancelled.code, "portal_denied");
    }

    #[test]
    fn remote_desktop_fallback_uses_tools_after_portal_timeout() {
        let result = portal_with_fallback::<&str>(
            || Err(PortalError::timeout("RemoteDesktop handshake timed out")),
            || Ok("ydotool"),
        );
        match result.unwrap() {
            CaptureSource::Fallback {
                value,
                portal_error,
            } => {
                assert_eq!(value, "ydotool");
                assert_eq!(portal_error.code, "portal_timeout");
            }
            other => panic!("expected fallback, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_program_in_paths_requires_an_executable_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "future-cua-portal-path-{}-{}",
            std::process::id(),
            TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let candidate = dir.join("gst-launch-1.0");
        std::fs::write(&candidate, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_program_in_paths("gst-launch-1.0", [dir.clone()]), None);
        std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_program_in_paths("gst-launch-1.0", [dir.clone()]),
            Some(candidate)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
