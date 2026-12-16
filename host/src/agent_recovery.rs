//! Recovering from a stale local Agent after the binaries were replaced.
//!
//! Replacing `future`/`future-agent` does not replace a process already running
//! the previous build. A new CLI then talks to the old Agent, which fails the
//! readiness version check and leaves the client with "incompatible" and no
//! usable path forward. This module stops that local owner (only after the
//! shared safety checks in [`future_rpc::instance_lock`]) and starts the new
//! `future host` detached, then waits for it to answer readiness.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use future_rpc::connection::{self, ConnectionError};

/// How long a replacement host may take to answer readiness after the old
/// owner has exited. Generous enough for a cold SQLite open on a slow device,
/// bounded so a broken install reports the next command instead of hanging.
const READY_TIMEOUT: Duration = Duration::from_secs(45);
const READY_POLL: Duration = Duration::from_millis(200);

/// Stop the incompatible local Agent and start a new one from this executable,
/// waiting until the endpoint answers a compatible readiness handshake.
pub async fn recover_local_agent(future_home: &Path, configured: &str) -> Result<(), String> {
    if !connection::is_local_endpoint(configured) {
        return Err(format!(
            "the Agent at {configured} is remote; restart it on its host and retry"
        ));
    }
    let home = future_home.to_path_buf();
    let endpoint = configured.to_string();
    let spawned = tokio::task::spawn_blocking(move || stop_and_spawn(&home, &endpoint))
        .await
        .map_err(|error| format!("agent restart task failed: {error}"))??;
    wait_until_ready(spawned, configured)
        .await
        .map_err(|error| {
            format!("{error}; run `future host` (or restart the FutureOS app) and retry")
        })
}

/// Stop the stale owner and spawn `future host` detached. Returns the child so
/// readiness waiting can notice an early exit.
fn stop_and_spawn(future_home: &Path, configured: &str) -> Result<Option<Child>, String> {
    let stopped = future_rpc::instance_lock::stop_local_owner(future_home)?;
    if stopped.is_none() {
        return Err(
            "no local Agent owner metadata was found to stop; restart the process serving \
             this endpoint manually (`future init --restart-agent` after stopping it, or \
             restart `future host` / the FutureOS app)"
                .to_string(),
        );
    }
    let executable = std::env::current_exe().map_err(|error| {
        format!("cannot locate the current FutureOS executable to restart the Agent: {error}")
    })?;
    let name = executable
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if !matches!(name, "future" | "futureos-headless") {
        return Err(format!(
            "cannot start a replacement Agent from {}; start `future host` manually",
            executable.display()
        ));
    }
    let mut command = Command::new(&executable);
    command.arg("host");
    if let Some(addr) = future_rpc::transport::explicit_tcp_addr(Some(configured)) {
        let addr = addr.strip_prefix("http://").unwrap_or(addr);
        command.arg("--agent-grpc-addr").arg(addr);
    }
    // Inherit the data root / endpoint environment every other entry reads, but
    // never an attach-only mode that would refuse to start the replacement.
    command.env_remove("FUTURE_DESKTOP_AGENT_MODE");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    let child = command.spawn().map_err(|error| {
        format!(
            "could not start `future host` from {}: {error}",
            executable.display()
        )
    })?;
    Ok(Some(child))
}

async fn wait_until_ready(mut child: Option<Child>, configured: &str) -> Result<(), String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Some(child) = child.as_mut() {
            if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                return Err(format!(
                    "the replacement `future host` exited immediately ({status})"
                ));
            }
        }
        match connection::connect_verified(
            configured,
            connection::EXPECTED_AGENT_VERSION,
            Duration::from_millis(500),
            Duration::from_secs(2),
        )
        .await
        {
            Ok(_) => return Ok(()),
            Err(ConnectionError::Incompatible { reason, .. }) if Instant::now() >= deadline => {
                return Err(format!(
                    "the replacement Agent still reports an incompatible version: {reason}"
                ))
            }
            Err(_) if Instant::now() >= deadline => {
                return Err(format!(
                    "the replacement Agent did not answer at {configured} within {READY_TIMEOUT:?}"
                ))
            }
            Err(_) => tokio::time::sleep(READY_POLL).await,
        }
    }
}

/// Synchronously stop a stale local owner (used by a host that is about to
/// start its own embedded Agent, so it never spawns a second `future host`).
pub fn stop_stale_local_owner(future_home: &Path) -> Result<bool, String> {
    Ok(future_rpc::instance_lock::stop_local_owner(future_home)?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_refuses_a_remote_endpoint_without_touching_local_processes() {
        let home = tempfile::tempdir().unwrap();
        let error = recover_local_agent(home.path(), "10.0.0.5:50051")
            .await
            .unwrap_err();
        assert!(error.contains("remote"), "{error}");
        assert!(error.contains("restart it on its host"), "{error}");
    }

    #[test]
    fn a_free_lock_has_nothing_to_replace() {
        let home = tempfile::tempdir().unwrap();
        assert!(!stop_stale_local_owner(home.path()).unwrap());
    }
}
