//! Local settings only. Antigravity owns the browser callback and credential store.
//! There is no remote login command and the webview supplies no executable, URL or arguments.
use crate::{agent_providers, AppError};
use future_rpc::cli_adapter::CliAdapter;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

static LOGIN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn executable() -> Option<PathBuf> {
    // Match agent/src/llm/agy's CLI discovery, including GUI launches without a shell PATH.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    dirs.push(future_agent::utils::home_dir_opt()?.join(".local/bin"));
    #[cfg(target_os = "macos")]
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.into_iter()
        .map(|dir| dir.join(if cfg!(windows) { "agy.exe" } else { "agy" }))
        .find(|p| p.is_file())
}

async fn run(exe: &Path, dir: &Path, check: bool) -> Option<i32> {
    let mut cmd = Command::new(exe);
    cmd.arg("login")
        .current_dir(dir)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    if check {
        cmd.arg("--status");
    }
    let timeout = Duration::from_secs(if check { 8 } else { 180 });
    tokio::time::timeout(timeout, cmd.status())
        .await
        .ok()?
        .ok()?
        .code()
}

async fn authorize(exe: &Path, dir: &Path) -> bool {
    match run(exe, dir, true).await {
        Some(0) => true, // signed in elsewhere since discovery; never switch accounts
        Some(1) => run(exe, dir, false).await == Some(0) && run(exe, dir, true).await == Some(0),
        _ => false,
    }
}

#[tauri::command]
pub async fn sign_in_agy() -> Result<bool, AppError> {
    let Ok(_guard) = LOGIN.try_lock() else {
        return Ok(false);
    };
    let status = agent_providers::cli_adapter(CliAdapter::Agy, "status", None).await?;
    if status["enabled"] != true || status["state"] != "login_required" {
        return Ok(status["enabled"] == true && status["state"] == "ready");
    }
    let (Some(exe), Ok(dir)) = (executable(), tempfile::tempdir()) else {
        return Ok(false);
    };
    if !authorize(&exe, dir.path()).await {
        return Ok(false);
    }
    // The agent ignores recheck when disabled. Don't turn the provider on if
    // the user turned it off, even when they left Settings during authorization.
    let next = agent_providers::cli_adapter(CliAdapter::Agy, "recheck", None).await?;
    Ok(next["state"] != "login_required")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn local_login_is_interactive_only_when_missing_and_requires_confirmation() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("agy");
        std::fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
test "$1" = login
if test "${2:-}" = --status; then test -f signed; exit 0; fi
echo browser >> calls
if test -f allow; then touch signed; fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!authorize(&exe, dir.path()).await);
        std::fs::write(dir.path().join("allow"), "").unwrap();
        assert!(authorize(&exe, dir.path()).await);
        assert!(authorize(&exe, dir.path()).await);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("calls")).unwrap(),
            "browser\nbrowser\n"
        );
    }
}
