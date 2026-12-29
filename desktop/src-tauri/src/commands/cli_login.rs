//! Local settings only. The selected CLI owns the browser callback and credential store.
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

fn executable(adapter: CliAdapter) -> Option<PathBuf> {
    // Match the host CLI search paths for GUI launches without a shell PATH.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    let name = match adapter {
        CliAdapter::Codex => {
            if cfg!(windows) {
                "codex.exe"
            } else {
                "codex"
            }
        }
        CliAdapter::Agy => {
            dirs.push(future_agent::utils::home_dir_opt()?.join(".local/bin"));
            if cfg!(windows) {
                "agy.exe"
            } else {
                "agy"
            }
        }
        CliAdapter::OpenCode => return None, // OpenCode requires a visible interactive device flow.
    };
    #[cfg(target_os = "macos")]
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    #[cfg(target_os = "macos")]
    if adapter == CliAdapter::Codex {
        dirs.push(PathBuf::from(
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS",
        ));
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

async fn run(exe: &Path, dir: &Path, check: Option<&str>) -> Option<i32> {
    let mut cmd = Command::new(exe);
    cmd.arg("login")
        .current_dir(dir)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    if let Some(status) = check {
        cmd.arg(status);
    }
    let timeout = Duration::from_secs(if check.is_some() { 8 } else { 180 });
    tokio::time::timeout(timeout, cmd.status())
        .await
        .ok()?
        .ok()?
        .code()
}

async fn authorize(exe: &Path, dir: &Path, adapter: CliAdapter) -> bool {
    let status = match adapter {
        CliAdapter::Codex => Some("status"),
        CliAdapter::Agy => Some("--status"),
        CliAdapter::OpenCode => return false,
    };
    match run(exe, dir, status).await {
        Some(0) => true, // signed in elsewhere since discovery; never switch accounts
        Some(1) => run(exe, dir, None).await == Some(0) && run(exe, dir, status).await == Some(0),
        _ => false,
    }
}

#[tauri::command]
pub async fn sign_in_agy() -> Result<bool, AppError> {
    sign_in(CliAdapter::Agy).await
}

#[tauri::command]
pub async fn sign_in_codex() -> Result<bool, AppError> {
    sign_in(CliAdapter::Codex).await
}

async fn sign_in(adapter: CliAdapter) -> Result<bool, AppError> {
    let Ok(_guard) = LOGIN.try_lock() else {
        return Ok(false);
    };
    let status = agent_providers::cli_adapter(adapter, "status", None).await?;
    if status["enabled"] != true || status["state"] != "login_required" {
        return Ok(status["enabled"] == true && status["state"] == "ready");
    }
    let (Some(exe), Ok(dir)) = (executable(adapter), tempfile::tempdir()) else {
        return Ok(false);
    };
    if !authorize(&exe, dir.path(), adapter).await {
        return Ok(false);
    }
    // The agent ignores recheck when disabled. Don't turn the provider on if
    // the user turned it off, even when they left Settings during authorization.
    let next = agent_providers::cli_adapter(adapter, "recheck", None).await?;
    Ok(next["state"] != "login_required")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn local_login_is_interactive_only_when_missing_and_requires_confirmation() {
        // run() passes `login` first, so /bin/sh reads our local script without
        // executing a freshly created binary or looking up tools on a shared PATH.
        let exe = Path::new("/bin/sh");
        for adapter in [CliAdapter::Codex, CliAdapter::Agy] {
            let dir = tempfile::tempdir().unwrap();
            let flag = if adapter == CliAdapter::Codex {
                "status"
            } else {
                "--status"
            };
            std::fs::write(
                dir.path().join("login"),
                format!(
                    r#"set -eu
test "$0" = login
if test "$#" != 0; then
    test "$#" = 1 && test "$1" = "{flag}" || exit 20
    test -f signed
    exit 0
fi
echo browser >> calls
if test -f allow; then : > signed; fi
"#
                ),
            )
            .unwrap();
            assert!(!authorize(exe, dir.path(), adapter).await);
            assert_eq!(
                std::fs::read_to_string(dir.path().join("calls")).unwrap(),
                "browser\n"
            );
            std::fs::write(dir.path().join("allow"), "").unwrap();
            assert!(authorize(exe, dir.path(), adapter).await);
            assert!(authorize(exe, dir.path(), adapter).await);
            assert_eq!(
                std::fs::read_to_string(dir.path().join("calls")).unwrap(),
                "browser\nbrowser\n"
            );
        }
    }
}
