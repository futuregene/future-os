//! Per-user transport for the helper protocol.
//!
//! Unix platforms use a private Unix-domain socket; Windows uses a current
//! user named pipe whose name carries the user's SID.

use crate::app::App;
use crate::backend::Backend;
use std::fmt;

/// Transport failure with whether a connection to the helper was established.
/// `connected == false` means the request definitely did not reach a helper
/// (connect refused / pipe not available); `connected == true` means it may
/// have been dispatched even though the response was lost or malformed.
#[derive(Debug, Clone)]
pub struct TransportError {
    pub message: String,
    pub connected: bool,
}

impl TransportError {
    pub fn not_connected(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connected: false,
        }
    }

    pub fn after_connect(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connected: true,
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TransportError {}

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    unix::run_server(app)
}

#[cfg(windows)]
pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    windows::run_server(app)
}

#[cfg(not(any(unix, windows)))]
pub fn run_server<B: Backend>(_app: &mut App<B>) -> Result<(), String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

#[cfg(unix)]
pub fn request_once(payload: &str) -> Result<String, String> {
    unix::request_once(payload)
}

#[cfg(windows)]
pub fn request_once(payload: &str) -> Result<String, String> {
    windows::request_once(payload)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once(_payload: &str) -> Result<String, String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

#[cfg(unix)]
pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

#[cfg(windows)]
pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once_timeout(_payload: &str, _wait_ms: u32) -> Result<String, String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
}

/// Like [`request_once_timeout`], but reports whether a connection to the
/// helper was established before the failure. Callers use this to decide
/// whether a mutating request may already have been dispatched.
#[cfg(unix)]
pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    unix::request_once_detailed(payload, wait_ms)
}

#[cfg(windows)]
pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    windows::request_once_detailed(payload, wait_ms)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once_detailed(_payload: &str, _wait_ms: u32) -> Result<String, TransportError> {
    Err(TransportError::not_connected(
        "Computer Use helper transport is not implemented on this platform",
    ))
}

/// Human-readable endpoint name for diagnostics and `--print-endpoint`.
pub fn endpoint_display() -> String {
    #[cfg(unix)]
    {
        unix::socket_path().display().to_string()
    }
    #[cfg(windows)]
    {
        windows::pipe_name()
    }
    #[cfg(not(any(unix, windows)))]
    {
        "unsupported".into()
    }
}
