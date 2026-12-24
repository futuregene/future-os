//! Desktop command surface. Remote calls shared Host services directly.
//! Entry adapters and their original platform tests remain here.

#[cfg(feature = "gui")]
mod agent;
#[cfg(all(test, feature = "gui"))]
pub(crate) mod agent_mock;
#[cfg(feature = "gui")]
mod app;
#[cfg(feature = "gui")]
mod approvals;
#[cfg(feature = "gui")]
mod apps;
#[cfg(feature = "gui")]
mod artifacts;
#[cfg(feature = "gui")]
mod cli_login;
#[cfg(feature = "gui")]
mod debug;
mod files;
#[cfg(feature = "gui")]
mod git_history;
#[cfg(feature = "gui")]
mod history_transfer;
#[cfg(all(test, feature = "gui"))]
pub(crate) mod ipc_harness;
#[cfg(feature = "gui")]
mod login;
#[cfg(feature = "gui")]
mod providers;
#[cfg(feature = "gui")]
mod references;
#[cfg(feature = "gui")]
mod remote;
#[cfg(feature = "gui")]
mod remote_peer;
#[cfg(feature = "gui")]
mod review;
#[cfg(feature = "gui")]
mod runs;
#[cfg(feature = "gui")]
mod settings;
#[cfg(feature = "gui")]
mod skills;
#[cfg(feature = "gui")]
mod tasks;
#[cfg(feature = "gui")]
mod telemetry;
#[cfg(feature = "gui")]
mod terminal;
#[cfg(feature = "gui")]
mod threads;
#[cfg(feature = "gui")]
mod update;
mod workspaces;

#[cfg(feature = "gui")]
pub use self::agent::*;
#[cfg(feature = "gui")]
pub use self::app::*;
#[cfg(feature = "gui")]
pub use self::approvals::*;
#[cfg(feature = "gui")]
pub use self::apps::*;
#[cfg(feature = "gui")]
pub use self::artifacts::*;
#[cfg(feature = "gui")]
pub use self::cli_login::*;
#[cfg(feature = "gui")]
pub use self::debug::*;
#[cfg(feature = "gui")]
pub use self::files::*;
#[cfg(feature = "gui")]
pub use self::git_history::*;
#[cfg(feature = "gui")]
pub use self::history_transfer::*;
#[cfg(feature = "gui")]
pub use self::login::*;
#[cfg(feature = "gui")]
pub use self::providers::*;
#[cfg(feature = "gui")]
pub use self::references::*;
#[cfg(feature = "gui")]
pub use self::remote::*;
#[cfg(feature = "gui")]
pub use self::remote_peer::*;
#[cfg(feature = "gui")]
pub use self::review::*;
#[cfg(feature = "gui")]
pub use self::runs::*;
#[cfg(feature = "gui")]
pub use self::settings::*;
#[cfg(feature = "gui")]
pub use self::skills::*;
#[cfg(feature = "gui")]
pub use self::tasks::*;
#[cfg(feature = "gui")]
pub use self::telemetry::*;
#[cfg(feature = "gui")]
pub use self::terminal::*;
#[cfg(feature = "gui")]
pub use self::threads::*;
#[cfg(feature = "gui")]
pub use self::update::*;
#[cfg(feature = "gui")]
pub use self::workspaces::*;
