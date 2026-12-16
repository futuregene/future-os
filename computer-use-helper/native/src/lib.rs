//! Shared pieces of the cross-platform Computer Use helper daemon.
//!
//! The helper owns a small uniform JSON-lines protocol (v1) over a per-user
//! transport (Unix socket on Linux/Android, named pipe on Windows).  The
//! platform backends only know how to capture pixels and inject input; this
//! crate keeps coordinate transforms, image sizing, safety checks and the
//! protocol contract in one place so every backend behaves identically.

pub mod app;
pub mod backend;
pub mod protocol;
pub mod transport;

pub use app::App;
pub use backend::{Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
pub use protocol::{HelperError, Permissions, HELPER_VERSION, PROTOCOL_VERSION};
