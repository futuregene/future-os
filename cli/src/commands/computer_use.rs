//! `future computer-use` — inspect, install, enable and diagnose the Computer
//! Use helper. Works with the Agent stopped; settings are read from disk.

use crate::output::Output;
use base64::Engine;
use std::path::{Path, PathBuf};

pub const HELP: &str = r#"future computer-use — screen and mouse/keyboard control helper

Usage:
  future computer-use status [--json]       Show gate, helper and permission status
  future computer-use serve                 Start the helper in the background and wait until ready
  future computer-use stop                  Ask the running helper to exit
  future computer-use enable                Turn Computer Use on in settings.json
  future computer-use disable               Turn Computer Use off
  future computer-use permissions [--json]  Request OS permissions and show status
  future computer-use open-settings [screen_recording|accessibility]
  future computer-use install [--from <path>] Install the helper into the stable user dir
  future computer-use self-test             Capture one screenshot and report its size

Computer Use is off by default. Turning it on exposes the `computer` and
`computer_run_code` tools and their system-prompt section to sessions whose
model accepts image input.

The helper is a separate process: a signed app bundle (`FutureOS Computer Use.app`)
on macOS with its own TCC identity (Screen Recording and Accessibility are
granted there, never to Terminal or the `future` binary), a signed
`future-computer-use-helper.exe` on Windows, and a native binary on Linux/Android
(X11/XWayland or Android's screencap/input commands).

On macOS, `make install` / `make install-cli` build and install the helper to
~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app.
On Windows it installs to %LOCALAPPDATA%\FutureOS\Helpers\future-computer-use-helper.exe.
On Linux/Android (Termux) it installs to ~/.local/libexec/futureos/future-computer-use-helper.
`make build-computer-use-helper` builds the native helper for the current platform.
"#;

fn print_status(
    out: &Output,
    status: &future_agent::computer_use::ComputerUseStatus,
    json: bool,
) -> Result<(), String> {
    if json {
        out.log(&serde_json::to_string_pretty(status).map_err(|e| e.to_string())?);
        return Ok(());
    }
    out.log(&format!(
        "Computer Use: {}",
        if status.enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));
    out.log(&format!(
        "Platform: {} ({})",
        std::env::consts::OS,
        if status.platform_supported {
            "supported"
        } else {
            "not supported on this platform"
        }
    ));
    out.log(&format!(
        "Helper: {} ({})",
        if status.helper_installed {
            "installed"
        } else {
            "not installed"
        },
        status.helper_path
    ));
    out.log(&format!(
        "Running: {}{}{}",
        if status.running { "yes" } else { "no" },
        if status.helper_version.is_empty() {
            String::new()
        } else {
            format!(" (v{})", status.helper_version)
        },
        status
            .helper_pid
            .map(|pid| format!(" pid {pid}"))
            .unwrap_or_default()
    ));
    out.log(&format!(
        "Permissions: screen recording={}, accessibility={}",
        status.permissions.screen_recording, status.permissions.accessibility
    ));
    if let Some(app) = status
        .frontmost
        .get("app")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        out.log(&format!("Frontmost app: {app}"));
    }
    out.log(&format!("Endpoint: {}", status.socket_path));
    if !status.prerequisites.is_empty() {
        out.log("Prerequisites:");
        for check in &status.prerequisites {
            let state = match (check.required, check.ok) {
                (true, true) => "ok",
                (true, false) => "missing",
                (false, true) => "optional ok",
                (false, false) => "optional",
            };
            out.log(&format!("  [{state}] {}: {}", check.id, check.detail));
        }
    }
    if let Some(error) = &status.error {
        out.log(&format!("Note: {error}"));
    }
    Ok(())
}

fn parse_json_flag(rest: &[String]) -> Result<bool, String> {
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--json" => json = true,
            other => {
                return Err(format!(
                    "unknown option: {other}\nUsage: future computer-use status [--json]"
                ))
            }
        }
    }
    Ok(json)
}

#[cfg(target_os = "macos")]
fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn remove_installed_helper(dest: &Path) -> Result<(), String> {
    if !dest.exists() {
        return Ok(());
    }
    // A running helper keeps its executable image open on Windows. Ask it to
    // exit, retry briefly, then fall back to renaming the image aside (Windows
    // permits renaming a running executable even when deletion is denied).
    if dest == future_agent::computer_use::installed_helper_app_path() {
        let status = future_agent::computer_use::status(false);
        if status.running {
            let _ = future_agent::computer_use::call(&serde_json::json!({"command": "shutdown"}));
        }
    }
    let mut last_error = None;
    for attempt in 0..20 {
        let result = if dest.is_dir() {
            std::fs::remove_dir_all(dest)
        } else {
            std::fs::remove_file(dest)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last_error = Some(error.to_string());
                if attempt < 19 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let name = dest
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("future-computer-use-helper.exe");
        let aside = dest.with_file_name(format!("{name}.old-{}", std::process::id()));
        if std::fs::rename(dest, &aside).is_ok() {
            let _ = std::fs::remove_file(&aside);
            return Ok(());
        }
    }
    Err(format!(
        "remove old helper {}: {}",
        dest.display(),
        last_error.unwrap_or_else(|| "unknown error".into())
    ))
}

fn cmd_install(args: &[String], out: &Output) -> Result<(), String> {
    if !future_agent::computer_use::platform_supported() {
        return Err("Computer Use helper installation is not supported on this platform".into());
    }
    let mut explicit: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| "--from requires a path to the built helper".to_string())?;
                explicit = Some(PathBuf::from(value));
                i += 2;
            }
            other => {
                return Err(format!(
                    "unknown option: {other}\nUsage: future computer-use install [--from <path>]"
                ))
            }
        }
    }
    let dest = future_agent::computer_use::installed_helper_app_path();
    let source = if let Some(path) = explicit {
        path
    } else {
        future_agent::computer_use::helper_installed().ok_or_else(|| {
            "Computer Use helper not found. Build it with `make build-computer-use-helper`, or pass --from <path>.".to_string()
        })?
    };
    if !source.exists() {
        return Err(format!("helper source not found: {}", source.display()));
    }
    let source_canon = std::fs::canonicalize(&source).unwrap_or(source.clone());
    let dest_canon = std::fs::canonicalize(&dest).unwrap_or(dest.clone());
    if source_canon == dest_canon {
        out.log(&format!(
            "Computer Use helper already installed at {}",
            dest.display()
        ));
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    #[cfg(target_os = "macos")]
    {
        if dest.exists() {
            std::fs::remove_dir_all(&dest)
                .map_err(|e| format!("remove old helper {}: {e}", dest.display()))?;
        }
        copy_dir(&source, &dest)?;
        let verify = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&dest)
            .status()
            .map_err(|e| format!("verify helper signature: {e}"))?;
        if !verify.success() {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(
                "installed helper failed codesign verification; reinstall from a signed build"
                    .into(),
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let executable = if source.is_dir() {
            future_agent::computer_use::helper_executable_in(&source)
        } else {
            source.clone()
        };
        if !executable.is_file() {
            return Err(format!("helper binary not found: {}", executable.display()));
        }
        remove_installed_helper(&dest)?;
        std::fs::copy(&executable, &dest)
            .map_err(|e| format!("copy {} to {}: {e}", executable.display(), dest.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("chmod {}: {e}", dest.display()))?;
        }
    }
    out.log(&format!(
        "Installed Computer Use helper to {}",
        dest.display()
    ));
    Ok(())
}

pub async fn computer_use(
    command: Option<&str>,
    rest: &[String],
    out: &Output,
) -> Result<(), String> {
    match command {
        None | Some("--help" | "-h") | Some("help") => {
            out.log(HELP);
            Ok(())
        }
        Some("status") => {
            let json = parse_json_flag(rest)?;
            let status =
                future_agent::computer_use::status(future_agent::computer_use::settings_enabled());
            print_status(out, &status, json)
        }
        Some("enable") => {
            if !rest.is_empty() {
                return Err("Usage: future computer-use enable".into());
            }
            crate::commands::settings::set(&["computerUse.enabled".into(), "true".into()], out)?;
            // Starting the helper now means the first `computer` tool call does
            // not pay for a cold helper launch; failures stay advisory because
            // the agent also launches the helper on demand.
            let status = future_agent::computer_use::status(true);
            if status.running {
                out.log("Helper ready.");
            } else if let Some(error) = status.error {
                out.log(&format!(
                    "Note: the helper did not start yet ({error}). It will be started on first use."
                ));
            }
            Ok(())
        }
        Some("serve") => {
            if !rest.is_empty() {
                return Err("Usage: future computer-use serve".into());
            }
            let status = future_agent::computer_use::status(true);
            if status.running {
                out.log(&format!(
                    "Computer Use helper is running{}{} at {}",
                    if status.helper_version.is_empty() {
                        String::new()
                    } else {
                        format!(" (v{})", status.helper_version)
                    },
                    status
                        .helper_pid
                        .map(|pid| format!(" pid {pid}"))
                        .unwrap_or_default(),
                    status.socket_path
                ));
                Ok(())
            } else {
                Err(status
                    .error
                    .unwrap_or_else(|| "Computer Use helper did not start".to_string()))
            }
        }
        Some("stop") => {
            if !rest.is_empty() {
                return Err("Usage: future computer-use stop".into());
            }
            let status = future_agent::computer_use::status(false);
            if !status.running {
                out.log("Computer Use helper is not running.");
                return Ok(());
            }
            future_agent::computer_use::call(&serde_json::json!({"command": "shutdown"}))
                .map_err(|e| e.to_string())?;
            out.log(&format!(
                "Stopped Computer Use helper{}.",
                status
                    .helper_pid
                    .map(|pid| format!(" pid {pid}"))
                    .unwrap_or_default()
            ));
            Ok(())
        }
        Some("disable") => {
            if !rest.is_empty() {
                return Err("Usage: future computer-use disable".into());
            }
            crate::commands::settings::set(&["computerUse.enabled".into(), "false".into()], out)
        }
        Some("permissions") => {
            let json = parse_json_flag(rest)?;
            if !future_agent::computer_use::settings_enabled() {
                return Err(
                    "Computer Use is turned off. Run `future computer-use enable` first.".into(),
                );
            }
            let _ = future_agent::computer_use::request(
                &serde_json::json!({"command": "request_permissions"}),
            )
            .map_err(|e| format!("{e}"))?;
            let status = future_agent::computer_use::status(false);
            print_status(out, &status, json)
        }
        Some("open-settings") => {
            let pane = rest
                .first()
                .map(String::as_str)
                .unwrap_or("screen_recording");
            if rest.len() > 1 {
                return Err(
                    "Usage: future computer-use open-settings [screen_recording|accessibility]"
                        .into(),
                );
            }
            if !future_agent::computer_use::settings_enabled() {
                return Err(
                    "Computer Use is turned off. Run `future computer-use enable` first.".into(),
                );
            }
            let response = future_agent::computer_use::call(
                &serde_json::json!({"command": "open_settings", "pane": pane}),
            )
            .map_err(|e| e.to_string())?;
            let opened = response
                .get("opened")
                .and_then(|value| value.as_str())
                .unwrap_or("none");
            if opened == "none" {
                out.log("No OS permission settings are required on this platform.");
            } else {
                out.log(&format!("Opened permission settings for {pane}"));
                if response
                    .get("dragPanel")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
                {
                    out.log(
                        "Drag the FutureOS Computer Use icon from the floating panel into the permissions list, or click + under the list and choose it.",
                    );
                }
            }
            Ok(())
        }
        Some("install") => cmd_install(rest, out),
        Some("self-test") => {
            if !future_agent::computer_use::settings_enabled() {
                return Err(
                    "Computer Use is turned off. Run `future computer-use enable` first.".into(),
                );
            }
            let response =
                future_agent::computer_use::call(&serde_json::json!({"command": "screenshot"}))
                    .map_err(|e| e.to_string())?;
            let image = response
                .get("image")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "helper returned no screenshot".to_string())?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(image)
                .map_err(|e| format!("decode screenshot: {e}"))?;
            let path = future_agent::utils::future_home().join("computer_use_self_test.jpg");
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, &bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
            let w = response
                .get("imageWidth")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let h = response
                .get("imageHeight")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            out.log(&format!(
                "Screenshot OK: {w}x{h} pixels, saved to {}",
                path.display()
            ));
            Ok(())
        }
        Some(other) => Err(format!(
            "Unknown command: {other}\nRun 'future computer-use --help' for usage."
        )),
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn removing_an_installed_helper_clears_a_regular_file() {
        let dir = std::env::temp_dir().join(format!(
            "futureos-helper-install-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("future-computer-use-helper.exe");
        std::fs::write(&helper, b"old").unwrap();

        remove_installed_helper(&helper).unwrap();
        assert!(!helper.exists());
        // Missing destination is already in the desired state.
        remove_installed_helper(&helper).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
