//! Per-user transport for the helper protocol.
//!
//! Unix platforms use a private Unix-domain socket; Windows uses a current
//! user named pipe whose name carries the user's SID.

use crate::app::App;
use crate::backend::Backend;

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
    unix::request_once_timeout(payload, wait_ms)
}

#[cfg(windows)]
pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    windows::request_once_timeout(payload, wait_ms)
}

#[cfg(not(any(unix, windows)))]
pub fn request_once_timeout(_payload: &str, _wait_ms: u32) -> Result<String, String> {
    Err("Computer Use helper transport is not implemented on this platform".into())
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
