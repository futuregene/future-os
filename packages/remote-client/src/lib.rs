//! Reusable Remote controller connection, independent of application storage/UI.

pub mod credentials;
mod error;
pub mod session;
pub use error::Error;
pub(crate) use future_remote_protocol::json as codec;
pub use session::ConnectionOptions;

pub mod host;
pub mod runtime;
mod tasks;
pub use runtime::{Client, Emitter, PeerEvent, PeerSummary};
pub use tasks::TaskHandle;

pub mod transfer;

#[cfg(all(test, not(miri)))]
#[path = "broker_fixture_tests.rs"]
mod broker_fixture;

#[cfg(all(test, not(miri)))]
mod broker_tests;

#[cfg(all(test, not(miri)))]
mod read_page_tests;

#[cfg(all(test, not(miri)))]
mod runtime_broker_tests;

#[cfg(all(test, not(miri)))]
mod runtime_recovery_tests;

#[cfg(all(test, not(miri)))]
mod runtime_lane_death_tests;

#[cfg(all(test, not(miri)))]
mod runtime_push_tests;

#[cfg(all(test, not(miri)))]
mod tasks_tests;

#[cfg(all(test, not(miri)))]
mod transfer_broker_tests;
