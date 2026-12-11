//! Application-independent Remote controlled endpoint.
//! Explicit host services, role supervision, secure transport and bounded shutdown.
pub mod commands;
pub mod connection;
pub mod content_capability;
mod credentials;
pub mod diagnostics;
mod error;

pub mod events;
/// An in-process NATS server for end-to-end tests.
///
/// `future-remote-client`'s tests drive this crate's real bridge through it, so
/// it is `pub` behind the feature rather than test-only: a test binary in
/// another crate cannot see `#[cfg(test)]` code.
#[cfg(any(test, feature = "test-support"))]
pub mod fake_broker;
pub mod health;
pub mod lean;
pub mod lifecycle;
pub mod pairing;
pub mod reply;
pub mod secure;
pub mod services;
pub mod supervisor;
mod tasks;
#[cfg(all(test, not(miri)))]
mod tasks_tests;
pub mod transfer;
pub mod types;
pub mod wire_limits;
pub use credentials::PairingCreds;
pub use error::Error;
