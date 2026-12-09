//! The two fixture seams this crate still needs; absent from production default features.
//!
//! `with_gzip` pins the reply-compression decision for one encode (the real knob
//! is a process-wide scope, so a test cannot set it any other way), and
//! `record_client_identity` bridges a helper private to `commands` out to
//! `supervisor::context`, which asserts on the identity a command carries.
//! Everything else this file used to forward — reply slots, the handshake
//! dispatchers, `finish_phone_unpair`, the command dispatchers — is reachable
//! through the real paths the broker fixtures drive (`supervisor/broker_tests.rs`,
//! `supervisor/lane_heal_tests.rs`), so those forwarders measured nothing and were
//! removed rather than left to rot behind a dead-code allow.
use super::*;

pub fn with_gzip<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
    REPLY_GZIP.sync_scope(enabled, run)
}

pub(crate) fn record_client_identity(
    runtime: &dyn CommandRuntime,
    pair: &str,
    command: &IncomingCmd,
) {
    super::record_client_identity(runtime, pair, command);
}
