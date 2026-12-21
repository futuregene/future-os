//! Computer Use runtime support: helper discovery, IPC, settings gate and
//! the persistent JavaScript program runtime.
//!
//! [`AVAILABLE`] gates the product surface: when it is false no helper process
//! is launched, no socket is opened, and no OS permission is queried. The build
//! ships it enabled; keep this gate in sync with the settings/CLI/RPC entries.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub mod program;

/// Tool names owned by Computer Use. Both are gated together by
/// [`settings_enabled`] and both may attach observations to the next request.
pub const TOOL_NAME: &str = "computer";
pub const RUN_CODE_TOOL_NAME: &str = "computer_run_code";

pub fn is_tool_name(name: &str) -> bool {
    matches!(name, TOOL_NAME | RUN_CODE_TOOL_NAME)
}

/// A screenshot observation attached to the next model request only. It is
/// deliberately not persisted in the session journal: screen contents are
/// sensitive and old frames are stale anyway.
#[derive(Debug, Clone)]
pub struct CuaObservation {
    pub seq: u64,
    pub caption: String,
    pub image_data_urls: Vec<String>,
}

/// Per-run slot holding the newest observation. `StreamContext` owns one and
/// passes it through the tool task-local; the run loop reads it when building
/// the next model request. Old observations are replaced, never accumulated.
#[derive(Default)]
pub struct ObservationSlot {
    next_seq: std::sync::atomic::AtomicU64,
    latest: parking_lot::Mutex<Option<CuaObservation>>,
}

impl ObservationSlot {
    pub fn store(&self, caption: String, image_data_urls: Vec<String>) {
        let seq = self
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        *self.latest.lock() = Some(CuaObservation {
            seq,
            caption,
            image_data_urls,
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
    /// Helper process id, when the running helper reports it.
    #[serde(default)]
    pub pid: Option<u32>,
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
            pid: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseStatus {
    pub enabled: bool,
    pub platform_supported: bool,
    /// Whether OS permission grants are per-process and must be prompted for
    /// (macOS Screen Recording / Accessibility). Windows, Linux X11 and
    /// Android need no extra grants.
    pub permissions_required: bool,
    pub helper_installed: bool,
    pub helper_path: String,
    pub socket_path: String,
    pub running: bool,
    pub permissions: ComputerUsePermissions,
    pub helper_version: String,
    /// Process id of the running helper, when it reports one.
    pub helper_pid: Option<u32>,
    pub frontmost: Value,
    pub error: Option<String>,
}

/// Identifier of the helper app bundle. Shared with the desktop and CLI
/// installers; never invent a second identity or TCC will prompt twice.
pub const HELPER_BUNDLE_ID: &str = "com.futureos.computer-use";
pub const HELPER_APP_NAME: &str = "FutureOS Computer Use.app";

/// Product gate for Computer Use. Keep this true together with the settings
/// entry, CLI key, RPC/Tauri commands, tool, prompt section and helper
/// packaging; setting it false hides the whole feature again.
pub const AVAILABLE: bool = true;

/// Whether the Computer Use setting is enabled on this machine, read fresh
/// from settings.json every time so toggling takes effect without a restart.
pub fn settings_enabled() -> bool {
    if !AVAILABLE {
        return false;
    }
    let path = PathBuf::from(crate::models::settings_path());
    crate::config::load_settings(&path)
        .map(|settings| settings.computer_use_enabled())
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn helper_binary_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "future-computer-use-helper.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "future-computer-use-helper"
    }
}

/// Stable, user-owned install location for the helper. Both the desktop app
/// and the CLI bootstrap to this same path so the Agent finds one helper.
///
/// macOS keeps the signed app bundle (its TCC identity); Windows uses a
/// per-user exe under LocalAppData; Linux/Android (Termux) use the per-user
/// libexec directory.
pub fn installed_helper_app_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let home = crate::utils::home_dir_opt().unwrap_or_else(|| PathBuf::from("."));
        home.join("Library")
            .join("Application Support")
            .join("FutureOS")
            .join("Helpers")
            .join(HELPER_APP_NAME)
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| crate::utils::home_dir_opt().map(|home| home.join("AppData").join("Local")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("FutureOS")
            .join("Helpers")
            .join(helper_binary_name())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        crate::utils::home_dir_opt()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local")
            .join("libexec")
            .join("futureos")
            .join(helper_binary_name())
    }
}

pub fn helper_executable_in(app: &Path) -> PathBuf {
    if app.is_file() {
        return app.to_path_buf();
    }
    #[cfg(target_os = "macos")]
    {
        app.join("Contents")
            .join("MacOS")
            .join("FutureOSComputerUse")
    }
    #[cfg(not(target_os = "macos"))]
    {
        if app
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return app
                .join("Contents")
                .join("MacOS")
                .join("FutureOSComputerUse");
        }
        let candidate = app.join(helper_binary_name());
        if candidate.is_file() {
            return candidate;
        }
        app.to_path_buf()
    }
}

/// Candidate source locations for the helper, in preference order.
pub fn helper_app_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_HELPER") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    candidates.push(installed_helper_app_path());
    #[cfg(target_os = "macos")]
    {
        // Desktop bundle installed in the standard location.
        candidates.push(
            PathBuf::from("/Applications/FutureOS.app")
                .join("Contents")
                .join("Helpers")
                .join(HELPER_APP_NAME),
        );
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join(HELPER_APP_NAME));
                candidates.push(dir.join("Helpers").join(HELPER_APP_NAME));
                candidates.push(dir.join("..").join("Helpers").join(HELPER_APP_NAME));
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("computer-use").join(HELPER_APP_NAME));
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "windows")]
        {
            if let Some(base) = std::env::var_os("LOCALAPPDATA") {
                candidates.push(
                    PathBuf::from(base)
                        .join("Programs")
                        .join("FutureOS")
                        .join(helper_binary_name()),
                );
            }
            if let Some(base) = std::env::var_os("ProgramFiles") {
                candidates.push(
                    PathBuf::from(base)
                        .join("FutureOS")
                        .join(helper_binary_name()),
                );
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            candidates
                .push(PathBuf::from("/usr/local/libexec/futureos").join(helper_binary_name()));
            candidates.push(PathBuf::from("/usr/libexec/futureos").join(helper_binary_name()));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join(helper_binary_name()));
                candidates.push(dir.join("Helpers").join(helper_binary_name()));
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("computer-use").join(helper_binary_name()));
                    candidates.push(parent.join("Helpers").join(helper_binary_name()));
                    candidates.push(
                        parent
                            .join("libexec")
                            .join("futureos")
                            .join(helper_binary_name()),
                    );
                }
            }
        }
    }
    candidates
}

pub fn helper_installed() -> Option<PathBuf> {
    helper_app_candidates()
        .into_iter()
        .find(|candidate| helper_executable_in(candidate).is_file() || candidate.is_file())
}

/// Helper endpoint: a Unix socket on macOS/Linux/Android (moved by
/// `FUTURE_HOME` so isolated instances never share a helper) or a per-user
/// named pipe on Windows.
pub fn socket_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_SOCKET") {
            if !explicit.trim().is_empty() {
                return PathBuf::from(explicit);
            }
        }
        crate::utils::future_home()
            .join("run")
            .join("computer-use.sock")
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(future_computer_use_helper::transport::endpoint_display())
    }
}

pub fn endpoint_display() -> String {
    #[cfg(unix)]
    {
        socket_path().display().to_string()
    }
    #[cfg(not(unix))]
    {
        future_computer_use_helper::transport::endpoint_display()
    }
}

pub fn platform_supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "android"
    ))
}

fn send_request_once(request: &Value) -> Result<Value> {
    let payload = serde_json::to_string(request)?;
    let response = future_computer_use_helper::transport::request_once_timeout(&payload, 100)
        .map_err(|error| anyhow!(error))?;
    serde_json::from_str(response.trim())
        .with_context(|| format!("invalid Computer Use helper response: {}", response.trim()))
}

fn launch_helper(helper: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if helper.is_file() {
            // A direct executable path (tests / development) can be spawned
            // with the current environment, including FUTURE_HOME overrides.
            std::process::Command::new(helper)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .with_context(|| format!("start Computer Use helper {}", helper.display()))?;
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
            .arg(helper)
            .status()
            .with_context(|| format!("launch Computer Use helper {}", helper.display()))?;
        if !status.success() {
            return Err(anyhow!(
                "could not launch Computer Use helper at {} (open exited with {})",
                helper.display(),
                status
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let executable = helper_executable_in(helper);
        let mut command = std::process::Command::new(&executable);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .with_context(|| format!("start Computer Use helper {}", executable.display()))?;
        Ok(())
    }
}

/// Send one JSON request to the helper. By default a missing helper is
/// started and waited for briefly; `status` callers that must not spawn a
/// process pass `launch = false`.
pub fn request_with_launch(request: &Value, launch: bool) -> Result<Value> {
    if !AVAILABLE {
        return Err(anyhow!("Computer Use is unavailable in this build"));
    }
    match send_request_once(request) {
        Ok(value) => return Ok(value),
        Err(error) if !launch => {
            return Err(anyhow!("Computer Use helper is not running ({error})"));
        }
        Err(_) => {}
    }
    let helper = helper_installed().ok_or_else(|| {
        anyhow!(
            "Computer Use helper is not installed. Run `future computer-use install` or `make install`."
        )
    })?;
    launch_helper(&helper)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        std::thread::sleep(Duration::from_millis(120));
        match send_request_once(request) {
            Ok(value) => return Ok(value),
            Err(error) => {
                if Instant::now() >= deadline {
                    let detail = error.to_string();
                    let hint = if cfg!(target_os = "macos") {
                        " On macOS the helper must be granted Screen Recording and Accessibility in System Settings."
                    } else {
                        " Check `future computer-use status` for backend diagnostics."
                    };
                    return Err(anyhow!(
                        "Computer Use helper did not start listening on {} ({detail}).{hint}",
                        endpoint_display()
                    ));
                }
            }
        }
    }
}

pub fn request(request: &Value) -> Result<Value> {
    request_with_launch(request, true)
}

pub fn status(launch: bool) -> ComputerUseStatus {
    if !AVAILABLE {
        return ComputerUseStatus {
            enabled: false,
            platform_supported: platform_supported(),
            permissions_required: cfg!(target_os = "macos"),
            helper_installed: false,
            helper_path: String::new(),
            socket_path: String::new(),
            running: false,
            permissions: ComputerUsePermissions::default(),
            helper_version: String::new(),
            helper_pid: None,
            frontmost: Value::Null,
            error: Some("Computer Use is unavailable in this build".to_string()),
        };
    }
    let enabled = settings_enabled();
    let installed = helper_installed();
    let helper_path = installed.clone().unwrap_or_else(installed_helper_app_path);
    let socket = endpoint_display();
    let mut status = ComputerUseStatus {
        enabled,
        platform_supported: platform_supported(),
        permissions_required: cfg!(target_os = "macos"),
        helper_installed: installed.is_some(),
        helper_path: helper_path.display().to_string(),
        socket_path: socket,
        running: false,
        permissions: ComputerUsePermissions::default(),
        helper_version: String::new(),
        helper_pid: None,
        frontmost: Value::Null,
        error: None,
    };
    if !platform_supported() {
        status.error = Some("Computer Use is not implemented on this platform.".to_string());
        return status;
    }
    match request_with_launch(&json!({"command": "status"}), launch) {
        Ok(value) => {
            status.running = true;
            if let Ok(parsed) = serde_json::from_value::<ComputerUseHelperStatus>(value.clone()) {
                status.permissions = parsed.permissions;
                status.helper_version = parsed.version;
                status.helper_pid = parsed.pid;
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
        image_data_urls: vec![format!("data:image/jpeg;base64,{image}")],
    })
}

/// Merge a post-action screenshot observation into the original action
/// response while keeping its dispatch receipt fields (`dispatched`, `route`,
/// `foregroundChanged`, `heldInput`, `actionsRun`, ...). Screenshot fields
/// provide the image, dimensions, path and window metadata; the original
/// action text stays ahead of the screenshot caption.
pub fn merge_action_observation(action_response: &Value, screenshot: &Value) -> Value {
    let mut merged = screenshot.clone();
    let Some(target) = merged.as_object_mut() else {
        return screenshot.clone();
    };
    if let Some(source) = action_response.as_object() {
        for (key, value) in source {
            if key == "text" {
                continue;
            }
            target.insert(key.clone(), value.clone());
        }
    }
    let action_text = action_response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let shot_text = screenshot.get("text").and_then(Value::as_str).unwrap_or("");
    let text = match (action_text.is_empty(), shot_text.is_empty()) {
        (true, _) => shot_text.to_string(),
        (false, true) => action_text.to_string(),
        (false, false) => format!("{action_text}\n{shot_text}"),
    };
    target.insert("text".into(), json!(text));
    merged
}

/// Keep an action receipt when the automatic follow-up screenshot failed, so
/// callers can distinguish a dispatched action from an observation failure
/// instead of replaying input blindly.
pub fn action_receipt_with_observation_error(action_response: &Value, error: &str) -> Value {
    let mut merged = action_response.clone();
    let action_text = action_response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("ok");
    let text = format!(
        "{action_text}\nAction was dispatched, but the follow-up screenshot failed: {error}. The action may already have taken effect; inspect before retrying and do not replay input blindly."
    );
    if let Some(object) = merged.as_object_mut() {
        object.insert("observationFailed".into(), json!(true));
        object.insert("observationError".into(), json!(error));
        object.insert("text".into(), json!(text));
    }
    merged
}

/// Build the status JSON shared by RPC and tests.
pub fn status_json() -> Value {
    serde_json::to_value(status(true)).unwrap_or_else(|_| json!({"ok": false}))
}

/// Build the passive status JSON (never launches the helper).
pub fn passive_status_json() -> Value {
    serde_json::to_value(status(false)).unwrap_or_else(|_| json!({"ok": false}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn computer_use_is_available_in_this_build() {
        assert!(std::hint::black_box(super::AVAILABLE));
        assert!(super::platform_supported());
        // Passive status must not spawn a helper; its enabled flag depends on
        // the machine's settings and is deliberately not asserted here.
        let status = super::status(false);
        assert!(status.platform_supported);
    }
}
