//! Computer Use runtime support: helper discovery, IPC, and settings gate.
//!
//! The feature is strictly opt-in. Every entry point checks
//! [`settings_enabled`] first; when it is false no helper process is launched,
//! no socket is opened, and no OS permission is queried. That is what makes
//! "off behaves exactly like before" true at the process level, not just in
//! the tool list.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// A screenshot observation attached to the next model request only. It is
/// deliberately not persisted in the session journal: screen contents are
/// sensitive and old frames are stale anyway.
#[derive(Debug, Clone)]
pub struct CuaObservation {
    pub seq: u64,
    pub caption: String,
    pub image_data_url: String,
}

/// Per-run slot holding the newest screenshot. `StreamContext` owns one and
/// passes it through the tool task-local; the run loop reads it when building
/// the next model request. Old images are replaced, never accumulated.
#[derive(Default)]
pub struct ObservationSlot {
    next_seq: std::sync::atomic::AtomicU64,
    latest: parking_lot::Mutex<Option<CuaObservation>>,
}

impl ObservationSlot {
    pub fn store(&self, caption: String, image_data_url: String) {
        let seq = self
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        *self.latest.lock() = Some(CuaObservation {
            seq,
            caption,
            image_data_url,
        });
    }

    pub fn latest(&self) -> Option<CuaObservation> {
        self.latest.lock().clone()
    }

    pub fn clear(&self) {
        *self.latest.lock() = None;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUsePermissions {
    #[serde(default)]
    pub screen_recording: bool,
    #[serde(default)]
    pub accessibility: bool,
    #[serde(default)]
    pub secure_input: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseHelperStatus {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub protocol: u32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub permissions: ComputerUsePermissions,
    #[serde(default)]
    pub frontmost: Value,
    #[serde(default)]
    pub error: Option<String>,
}

impl Default for ComputerUseHelperStatus {
    fn default() -> Self {
        Self {
            ok: false,
            protocol: 0,
            version: String::new(),
            platform: String::new(),
            permissions: ComputerUsePermissions::default(),
            frontmost: Value::Null,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseStatus {
    pub enabled: bool,
    pub platform_supported: bool,
    pub helper_installed: bool,
    pub helper_path: String,
    pub socket_path: String,
    pub running: bool,
    pub permissions: ComputerUsePermissions,
    pub helper_version: String,
    pub frontmost: Value,
    pub error: Option<String>,
}

/// Identifier of the helper app bundle. Shared with the desktop and CLI
/// installers; never invent a second identity or TCC will prompt twice.
pub const HELPER_BUNDLE_ID: &str = "com.futureos.computer-use";
pub const HELPER_APP_NAME: &str = "FutureOS Computer Use.app";

/// Whether the Computer Use setting is enabled on this machine, read fresh
/// from settings.json every time so toggling takes effect without a restart.
pub fn settings_enabled() -> bool {
    let path = PathBuf::from(crate::models::settings_path());
    crate::config::load_settings(&path)
        .map(|settings| settings.computer_use_enabled())
        .unwrap_or(false)
}

/// Stable, user-owned install location for the helper app. Both the desktop
/// app and the CLI bootstrap to this same directory, so one TCC grant covers
/// both entry points.
pub fn installed_helper_app_path() -> PathBuf {
    let home = crate::utils::home_dir_opt().unwrap_or_else(|| PathBuf::from("."));
    home.join("Library")
        .join("Application Support")
        .join("FutureOS")
        .join("Helpers")
        .join(HELPER_APP_NAME)
}

pub fn helper_executable_in(app: &Path) -> PathBuf {
    app.join("Contents")
        .join("MacOS")
        .join("FutureOSComputerUse")
}

/// Candidate source locations for the helper app, in preference order.
pub fn helper_app_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_HELPER") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    candidates.push(installed_helper_app_path());
    // Desktop bundle installed in the standard location.
    candidates.push(
        PathBuf::from("/Applications/FutureOS.app")
            .join("Contents")
            .join("Helpers")
            .join(HELPER_APP_NAME),
    );
    // CLI release layout: helper sits beside the `future` binary, or under
    // ../Helpers for an installed prefix.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(HELPER_APP_NAME));
            candidates.push(dir.join("Helpers").join(HELPER_APP_NAME));
            candidates.push(dir.join("..").join("Helpers").join(HELPER_APP_NAME));
        }
    }
    candidates
}

pub fn helper_installed() -> Option<PathBuf> {
    helper_app_candidates()
        .into_iter()
        .find(|candidate| helper_executable_in(candidate).is_file() || candidate.is_file())
}

/// Unix socket for helper IPC. `FUTURE_HOME` moves it with the rest of the
/// agent state so tests and isolated instances never share a helper.
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_SOCKET") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    crate::utils::future_home()
        .join("run")
        .join("computer-use.sock")
}

pub fn platform_supported() -> bool {
    cfg!(target_os = "macos")
}

#[cfg(unix)]
fn connect_socket(path: &Path) -> std::io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(45)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    Ok(stream)
}

#[cfg(unix)]
fn send_request_on(stream: UnixStream, request: &Value) -> Result<Value> {
    let mut writer = stream.try_clone().context("clone helper socket")?;
    let line = format!("{}\n", serde_json::to_string(request)?);
    writer
        .write_all(line.as_bytes())
        .context("write helper request")?;
    writer.flush().ok();
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let read = reader
        .read_line(&mut response)
        .context("read helper response")?;
    if read == 0 {
        return Err(anyhow!(
            "Computer Use helper closed the connection without a response"
        ));
    }
    let value: Value = serde_json::from_str(response.trim())
        .with_context(|| format!("invalid Computer Use helper response: {}", response.trim()))?;
    Ok(value)
}

#[cfg(not(unix))]
fn send_request_on(_stream: (), _request: &Value) -> Result<Value> {
    Err(anyhow!(
        "Computer Use helper is not implemented on this platform"
    ))
}

fn launch_helper(app: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if app.is_file() {
            // A direct executable path (tests / development) can be spawned
            // with the current environment, including FUTURE_HOME overrides.
            std::process::Command::new(app)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .with_context(|| format!("start Computer Use helper {}", app.display()))?;
            return Ok(());
        }
        // Launch through LaunchServices so the helper keeps its own TCC
        // identity instead of inheriting the agent's/terminal's responsibility.
        // LaunchServices does not inherit the caller's environment, so pass the
        // FutureOS home/socket overrides explicitly; isolated instances and
        // tests still have to meet on the same socket as the agent.
        let mut command = std::process::Command::new("/usr/bin/open");
        command.arg("-g");
        for key in ["FUTURE_HOME", "FUTURE_COMPUTER_USE_SOCKET", "HOME"] {
            if let Some(value) = std::env::var_os(key) {
                if !value.is_empty() {
                    let mut flag = std::ffi::OsString::from(format!("{key}="));
                    flag.push(value);
                    command.arg("--env").arg(flag);
                }
            }
        }
        let status = command
            .arg(app)
            .status()
            .with_context(|| format!("launch Computer Use helper {}", app.display()))?;
        if !status.success() {
            return Err(anyhow!(
                "could not launch Computer Use helper at {} (open exited with {})",
                app.display(),
                status
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(anyhow!(
            "Computer Use helper is currently implemented for macOS"
        ))
    }
}

/// Send one JSON request to the helper. By default a missing helper is
/// started and waited for briefly; `status` callers that must not spawn a
/// process pass `launch = false`.
pub fn request_with_launch(request: &Value, launch: bool) -> Result<Value> {
    #[cfg(not(unix))]
    {
        let _ = (request, launch);
        return Err(anyhow!(
            "Computer Use is not implemented on this platform yet"
        ));
    }
    #[cfg(unix)]
    {
        let path = socket_path();
        if let Ok(stream) = connect_socket(&path) {
            return send_request_on(stream, request);
        }
        if !launch {
            return Err(anyhow!("Computer Use helper is not running"));
        }
        let app = helper_installed().ok_or_else(|| {
            anyhow!(
                "Computer Use helper is not installed. Run `make install` on macOS, or `future computer-use install`."
            )
        })?;
        launch_helper(&app)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last_err = None;
        while Instant::now() < deadline {
            match connect_socket(&path) {
                Ok(stream) => return send_request_on(stream, request),
                Err(error) => {
                    last_err = Some(error);
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        let detail = last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "timeout".into());
        Err(anyhow!(
            "Computer Use helper did not start listening on {} ({detail}). \
             On macOS the helper must be granted Screen Recording and Accessibility in System Settings.",
            path.display()
        ))
    }
}

pub fn request(request: &Value) -> Result<Value> {
    request_with_launch(request, true)
}

pub fn status(launch: bool) -> ComputerUseStatus {
    let enabled = settings_enabled();
    let installed = helper_installed();
    let helper_path = installed.clone().unwrap_or_else(installed_helper_app_path);
    let socket = socket_path();
    let mut status = ComputerUseStatus {
        enabled,
        platform_supported: platform_supported(),
        helper_installed: installed.is_some(),
        helper_path: helper_path.display().to_string(),
        socket_path: socket.display().to_string(),
        running: false,
        permissions: ComputerUsePermissions::default(),
        helper_version: String::new(),
        frontmost: Value::Null,
        error: None,
    };
    if !platform_supported() {
        status.error = Some("Computer Use is currently implemented for macOS. Windows and Linux use their own helper backends planned for this protocol.".to_string());
        return status;
    }
    match request_with_launch(&json!({"command": "status"}), launch) {
        Ok(value) => {
            status.running = true;
            if let Ok(parsed) = serde_json::from_value::<ComputerUseHelperStatus>(value.clone()) {
                status.permissions = parsed.permissions;
                status.helper_version = parsed.version;
                status.frontmost = parsed.frontmost;
                if !parsed.ok {
                    status.error = parsed.error;
                }
            }
        }
        Err(error) => {
            status.error = Some(error.to_string());
        }
    }
    status
}

/// Read the helper status without spawning a process (safe for the off path).
pub fn status_passive() -> ComputerUseStatus {
    status(false)
}

/// Send a request and translate `{ok:false, code, error}` into an error.
pub fn call(request_value: &Value) -> Result<Value> {
    let value = request(request_value)?;
    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        let code = value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("helper_error");
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Computer Use helper request failed");
        return Err(anyhow!("[{}] {}", code, message));
    }
    Ok(value)
}

/// Encode a screenshot response value into an observation ready for the next
/// LLM request. The image is a data URL in the same shape user attachments
/// use, so every vision-capable adapter handles it without a special case.
pub fn observation_from_response(seq: u64, response: &Value) -> Option<CuaObservation> {
    let image = response.get("image").and_then(Value::as_str)?;
    if image.is_empty() {
        return None;
    }
    let text = response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("Screenshot attached.");
    let width = response
        .get("imageWidth")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let height = response
        .get("imageHeight")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut caption = text.to_string();
    if width > 0 && height > 0 && !caption.contains(&format!("{width}x{height}")) {
        caption.push_str(&format!(
            "\nScreenshot dimensions: {width}x{height} pixels. Coordinates are integer pixels in THIS image."
        ));
    }
    if let Some(app) = response
        .get("frontmost")
        .and_then(|f| f.get("app"))
        .and_then(Value::as_str)
    {
        if !app.is_empty() {
            caption.push_str(&format!("\nFrontmost application: {app}"));
        }
    }
    Some(CuaObservation {
        seq,
        caption,
        image_data_url: format!("data:image/jpeg;base64,{image}"),
    })
}

/// Build the status JSON shared by RPC and tests.
pub fn status_json() -> Value {
    serde_json::to_value(status(true)).unwrap_or_else(|_| json!({"ok": false}))
}

/// Build the passive status JSON (never launches the helper).
pub fn passive_status_json() -> Value {
    serde_json::to_value(status(false)).unwrap_or_else(|_| json!({"ok": false}))
}
