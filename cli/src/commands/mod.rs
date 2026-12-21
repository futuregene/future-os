//! Command implementations — one module per CLI group.
//!
//! P0 status: the dispatch predicates (`is_*_command`) and signatures are
//! final (they are part of the argument-parsing surface ported 1:1 from
//! index.ts); command bodies are stubs filled in by P1 (local commands) and
//! P2 (remote/gRPC commands).

pub mod account;
pub mod app;
pub mod archive;
pub mod auth;
pub mod browser_tools;
pub mod computer_use;
pub mod configure;
pub mod data;
pub mod desktop;
pub mod doctor;
pub mod fusion;
pub mod home;
pub mod init;
pub mod mcp;
pub mod mcp_client;
pub mod mcp_http;
pub mod mcp_servers;
pub mod model_settings;
pub mod models;
pub mod persistent;
pub mod pin;
pub mod remote;
pub mod remote_peers;
pub mod run;
pub mod session;
mod session_compact;
mod session_control;
mod session_history;
mod session_journal;
mod session_prune;
mod session_reset;
mod session_status;
mod session_transcript;
mod session_wait;
pub mod settings;
pub mod skills;
pub mod task;
pub mod tools;
pub mod workspace;

pub mod logs;

#[cfg(test)]
mod test_store;
