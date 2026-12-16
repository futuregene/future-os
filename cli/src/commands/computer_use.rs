//! `future computer-use` — inspect, install, enable and diagnose the Computer
//! Use helper. Works with the Agent stopped; settings are read from disk.

use crate::output::Output;
use base64::Engine;
use std::path::{Path, PathBuf};

pub const HELP: &str = r#"future computer-use — screen and mouse/keyboard control helper

Usage:
  future computer-use status [--json]       Show gate, helper and permission status
  future computer-use enable                Turn Computer Use on in settings.json
  future computer-use disable               Turn Computer Use off
  future computer-use permissions [--json]  Request macOS permissions and show status
  future computer-use open-settings [screen_recording|accessibility]
  future computer-use install [--from <app>] Install the helper into the stable user dir
  future computer-use self-test             Capture one screenshot and report its size

Computer Use is off by default. Turning it on exposes the `computer` tool and
its system-prompt section to sessions whose model accepts image input. The
helper is a separate signed app bundle (`FutureOS Computer Use.app`) with its
own macOS TCC identity: Screen Recording and Accessibility are granted there,
never to Terminal or the `future` binary.

On macOS, `make install` / `make install-cli` build and install the helper to
~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app.
Windows and Linux native backends are not implemented yet; their planned use of
the same helper protocol is documented in computer-use-helper/README.md, and
the CLI reports the platform as unsupported until they land.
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
            "not implemented on this platform yet"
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
        "Running: {}{}",
        if status.running { "yes" } else { "no" },
        if status.helper_version.is_empty() {
            String::new()
        } else {
            format!(" (v{})", status.helper_version)
        }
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
    out.log(&format!("Socket: {}", status.socket_path));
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

fn cmd_install(args: &[String], out: &Output) -> Result<(), String> {
    if !future_agent::computer_use::platform_supported() {
        return Err(
            "Computer Use helper installation is currently implemented for macOS only".into(),
        );
    }
    let mut explicit: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let value = args.get(i + 1).ok_or_else(|| {
                    "--from requires a path to FutureOS Computer Use.app".to_string()
                })?;
                explicit = Some(PathBuf::from(value));
                i += 2;
            }
            other => {
                return Err(format!(
                    "unknown option: {other}\nUsage: future computer-use install [--from <app>]"
                ))
            }
        }
    }
    let dest = future_agent::computer_use::installed_helper_app_path();
    let source = if let Some(path) = explicit {
        path
    } else {
        future_agent::computer_use::helper_installed().ok_or_else(|| {
            "Computer Use helper not found. Build it with `make build-computer-use-helper`, or pass --from <FutureOS Computer Use.app>.".to_string()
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
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| format!("remove old helper {}: {e}", dest.display()))?;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    copy_dir(&source, &dest)?;
    #[cfg(target_os = "macos")]
    {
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
            crate::commands::settings::set(&["computerUse.enabled".into(), "true".into()], out)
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
            future_agent::computer_use::call(
                &serde_json::json!({"command": "open_settings", "pane": pane}),
            )
            .map_err(|e| e.to_string())?;
            out.log(&format!("Opened System Settings for {pane}"));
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
