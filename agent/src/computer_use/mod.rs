//! Computer Use runtime support: helper discovery, IPC, settings gate and
//! the persistent JavaScript program runtime.
//!
//! [`AVAILABLE`] gates the product surface: when it is false no helper process
//! is launched, no socket is opened, and no OS permission is queried. The build
//! ships it enabled; keep this gate in sync with the settings/CLI/RPC entries.

use anyhow::{anyhow, Context, Result};
use future_computer_use_helper::backend::android_service::{
    ANDROID_SERVICE_DEFAULT_PORT, ANDROID_SERVICE_ENV,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

/// Maximum number of screenshot data URLs kept for one observation slot.
pub const MAX_OBSERVATION_IMAGES: usize = 4;
/// Maximum total base64/data-URL bytes kept for one observation slot. Older
/// images are evicted first and the caption states explicitly what was omitted.
pub const MAX_OBSERVATION_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Per-run slot holding the newest observation. `StreamContext` owns one and
/// passes it through the tool task-local; the run loop reads it when building
/// the next model request. Old observations are replaced, never accumulated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationImageStats {
    pub images: usize,
    pub bytes: usize,
    pub omitted_total: u64,
    pub max_images: usize,
    pub max_bytes: usize,
}

#[derive(Default)]
pub struct ObservationSlot {
    next_seq: std::sync::atomic::AtomicU64,
    latest: parking_lot::Mutex<Option<CuaObservation>>,
    stats: parking_lot::Mutex<ObservationImageStats>,
}

impl ObservationSlot {
    pub fn store(&self, caption: String, image_data_urls: Vec<String>) {
        self.store_with_limits(
            caption,
            image_data_urls,
            MAX_OBSERVATION_IMAGES,
            MAX_OBSERVATION_IMAGE_BYTES,
        );
    }

    fn store_with_limits(
        &self,
        mut caption: String,
        mut image_data_urls: Vec<String>,
        max_images: usize,
        max_bytes: usize,
    ) {
        let requested_images = image_data_urls.len();
        let mut omitted = 0usize;
        while image_data_urls.len() > max_images {
            image_data_urls.remove(0);
            omitted += 1;
        }
        let mut total: usize = image_data_urls.iter().map(String::len).sum();
        while total > max_bytes && !image_data_urls.is_empty() {
            let removed = image_data_urls.remove(0);
            total -= removed.len();
            omitted += 1;
        }
        if omitted > 0 {
            caption.push_str(&format!(
                "\n[{omitted} screenshot(s) omitted to stay within the {max_images}-image / {max_bytes}-byte observation image budget; oldest were evicted first]"
            ));
        }
        let seq = self
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let bytes: usize = image_data_urls.iter().map(String::len).sum();
        let kept_images = image_data_urls.len();
        {
            let mut stats = self.stats.lock();
            stats.images = kept_images;
            stats.bytes = bytes;
            stats.max_images = max_images;
            stats.max_bytes = max_bytes;
            stats.omitted_total = stats
                .omitted_total
                .saturating_add((requested_images.saturating_sub(kept_images)) as u64);
        }
        *self.latest.lock() = Some(CuaObservation {
            seq,
            caption,
            image_data_urls,
        });
    }

    /// Per-slot image count/byte usage under the current budget and cumulative
    /// omitted count. The slot belongs to one run/session observation stream.
    pub fn stats(&self) -> ObservationImageStats {
        self.stats.lock().clone()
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
    pub helper_epoch: Option<String>,
    #[serde(default)]
    pub protocol_version: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub degradation: Value,
    /// The macOS helper reports a fractional duration while the native
    /// helpers report milliseconds; accept both shapes.
    #[serde(default)]
    pub last_request_ms: Option<f64>,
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
            helper_epoch: None,
            protocol_version: None,
            features: Vec::new(),
            backend: None,
            degradation: Value::Null,
            last_request_ms: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUsePrerequisite {
    pub id: String,
    pub ok: bool,
    pub required: bool,
    pub detail: String,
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
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub degradation: Value,
    #[serde(default)]
    pub last_request_ms: Option<f64>,
    /// Structured preflight checks shared by the settings UI, the remote
    /// desktop UI and `future computer-use status`.
    #[serde(default)]
    pub prerequisites: Vec<ComputerUsePrerequisite>,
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

#[cfg(target_os = "macos")]
static MACOS_HELPER_SYNC_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(target_os = "macos")]
fn copy_helper_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_helper_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Install or refresh the independent per-user helper app bundle on macOS.
///
/// macOS attributes Screen Recording for an app nested inside another app
/// bundle (the copy shipped under `FutureOS.app/Contents/Helpers`) to the
/// outer FutureOS app. Launching the helper from its own stable directory
/// keeps its TCC identity independent, so the permission belongs to
/// `FutureOS Computer Use` itself. The bundle is copied, not modified, so its
/// code signature stays valid.
#[cfg(target_os = "macos")]
fn install_macos_helper_bundle(source: &Path, dest: &Path) -> std::result::Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("invalid helper path {}", dest.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let staging = parent.join(format!(
        ".FutureOS Computer Use.installing-{}.app",
        std::process::id()
    ));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    if let Err(error) = copy_helper_dir(source, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!(
            "copy {} to {}: {error}",
            source.display(),
            staging.display()
        ));
    }
    let verified = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&staging)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !verified {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("installed helper failed codesign verification".into());
    }
    if dest.exists() {
        if let Err(error) = std::fs::remove_dir_all(dest) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("remove old helper {}: {error}", dest.display()));
        }
    }
    if let Err(error) = std::fs::rename(&staging, dest) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("move helper to {}: {error}", dest.display()));
    }
    Ok(())
}

/// Prefer the helper bundled with the currently running FutureOS app so an
/// update refreshes the per-user copy, then fall back to any staged helper.
#[cfg(target_os = "macos")]
fn macos_current_app_bundled_helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let contents = dir.parent()?;
    if contents.file_name().and_then(|name| name.to_str()) != Some("Contents") {
        return None;
    }
    let app_bundle = contents.parent()?;
    if app_bundle.extension().and_then(|ext| ext.to_str()) != Some("app") {
        return None;
    }
    [
        contents.join("Helpers").join(HELPER_APP_NAME),
        contents.join("MacOS").join(HELPER_APP_NAME),
        contents.join("MacOS").join("Helpers").join(HELPER_APP_NAME),
        contents.join("computer-use").join(HELPER_APP_NAME),
    ]
    .into_iter()
    .find(|candidate| helper_executable_in(candidate).is_file())
}

/// Returns the install source and whether it belongs to the currently running
/// FutureOS app bundle (only that source may refresh an existing per-user copy).
#[cfg(target_os = "macos")]
fn macos_helper_install_source(dest: &Path) -> Option<(PathBuf, bool)> {
    if let Some(bundled) = macos_current_app_bundled_helper() {
        if bundled.as_path() != dest {
            return Some((bundled, true));
        }
    }
    helper_app_candidates()
        .into_iter()
        .find(|candidate| candidate.as_path() != dest && helper_executable_in(candidate).is_file())
        .map(|candidate| (candidate, false))
}

#[cfg(target_os = "macos")]
fn helper_installed_macos() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_HELPER") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if helper_executable_in(&path).is_file() {
                return Some(path);
            }
        }
    }
    let dest = installed_helper_app_path();
    let _guard = MACOS_HELPER_SYNC_LOCK.lock();
    let dest_ok = helper_executable_in(&dest).is_file();
    let source = macos_helper_install_source(&dest);
    let mut replaced = false;
    if let Some((source_path, from_current_app)) = source.as_ref() {
        let source_path = source_path.as_path();
        if source_path.is_dir() {
            let version_changed = match (
                helper_bundle_version(source_path),
                helper_bundle_version(&dest),
            ) {
                (Some(shipped), Some(installed)) => shipped != installed,
                (Some(_), None) => true,
                _ => false,
            };
            let needs_install = !dest_ok || (*from_current_app && version_changed);
            if needs_install {
                if install_macos_helper_bundle(source_path, &dest).is_ok() {
                    replaced = true;
                } else if !dest_ok {
                    return Some(source_path.to_path_buf());
                }
            }
        } else if !dest_ok {
            return Some(source_path.to_path_buf());
        }
    }
    if replaced {
        // Older builds launched the nested helper, which may still hold the
        // socket. Ask it to exit; the next request launches the independent
        // per-user copy.
        let _ = send_request_once(&json!({"command": "shutdown"}));
        std::thread::sleep(Duration::from_millis(300));
    }
    if helper_executable_in(&dest).is_file() {
        Some(dest)
    } else {
        source
            .map(|(path, _)| path)
            .filter(|path| helper_executable_in(path).is_file())
    }
}

pub fn helper_installed() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        helper_installed_macos()
    }
    #[cfg(not(target_os = "macos"))]
    {
        helper_app_candidates()
            .into_iter()
            .find(|candidate| helper_executable_in(candidate).is_file() || candidate.is_file())
    }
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

struct SendFailure {
    connected: bool,
    message: String,
}

fn send_request_once(request: &Value) -> std::result::Result<Value, SendFailure> {
    let payload = serde_json::to_string(request).map_err(|error| SendFailure {
        connected: false,
        message: error.to_string(),
    })?;
    let response = future_computer_use_helper::transport::request_once_detailed(&payload, 100)
        .map_err(|error| SendFailure {
            connected: error.connected,
            message: error.message,
        })?;
    let trimmed = response.trim();
    serde_json::from_str(trimmed).map_err(|error| SendFailure {
        connected: true,
        message: format!("invalid Computer Use helper response: {trimmed} ({error})"),
    })
}

static REQUEST_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn fresh_request_id() -> String {
    let seq = REQUEST_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("cua-{}-{nanos}-{seq}", std::process::id())
}

fn request_command(request: &Value) -> String {
    request
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Strictly side-effect-free requests that are safe to resend after an
/// uncertain transport failure. Observations that may launch or switch an app
/// (`tree`, `screenshot`, `zoom`) are deliberately excluded: they get a
/// `requestId` and resolve through the helper receipt cache or an explicit
/// "dispatched may be unknown" error instead of being replayed blindly.
pub fn is_read_only_request(request: &Value) -> bool {
    matches!(
        request_command(request).as_str(),
        "status"
            | "list_apps"
            | "list_windows"
            | "find_apps"
            | "state"
            | "get_state"
            | "capabilities"
            | "receipt"
            | "frontmost"
    )
}

fn is_mutating_request(request: &Value) -> bool {
    !is_read_only_request(request)
}

/// Default remaining-time budget attached to one helper request.
pub const DEFAULT_REQUEST_DEADLINE_MS: u64 = 30_000;

static HELPER_EPOCH_CACHE: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

pub(crate) fn cached_helper_epoch() -> Option<String> {
    HELPER_EPOCH_CACHE.lock().clone()
}

fn remember_helper_epoch(response: &Value) {
    if let Some(epoch) = response
        .get("helperEpoch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|epoch| !epoch.is_empty())
    {
        *HELPER_EPOCH_CACHE.lock() = Some(epoch.to_string());
    }
}

#[cfg(test)]
pub(crate) fn reset_helper_epoch_cache_for_test() {
    *HELPER_EPOCH_CACHE.lock() = None;
}

/// Agent-owned request context injected into every helper request. The model
/// never writes these fields: sessionId keeps helper state partitioned,
/// deadlineMs is the remaining call budget, helperEpoch invalidates stale
/// frame/tree references, and target mirrors the app/windowId fields.
pub fn enrich_request_context(
    request: &Value,
    session_id: Option<&str>,
    deadline_ms: Option<u64>,
) -> Value {
    let mut enriched = request.clone();
    let Some(object) = enriched.as_object_mut() else {
        return enriched;
    };
    if let Some(session) = session_id
        .map(str::trim)
        .filter(|session| !session.is_empty())
    {
        object.insert("sessionId".into(), json!(session));
    }
    if !object.contains_key("deadlineMs") {
        object.insert(
            "deadlineMs".into(),
            json!(deadline_ms.unwrap_or(DEFAULT_REQUEST_DEADLINE_MS).max(1)),
        );
    }
    if let Some(epoch) = cached_helper_epoch() {
        object.insert("helperEpoch".into(), json!(epoch));
    }
    if !object.contains_key("target") {
        let app = object
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|app| !app.is_empty());
        let window_id = object
            .get("windowId")
            .and_then(|value| match value {
                Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .or_else(|| window_id_from_target(object));
        let display = object
            .get("display")
            .or_else(|| {
                object
                    .get("target")
                    .and_then(|target| target.get("display"))
            })
            .cloned();
        if app.is_some() || window_id.is_some() {
            let mut target = serde_json::Map::new();
            if let Some(app) = app {
                target.insert("app".into(), json!(app));
            }
            if let Some(window_id) = window_id {
                target.insert("windowId".into(), json!(window_id));
            }
            if let Some(display) = display {
                target.insert("display".into(), display);
            }
            object.insert("target".into(), Value::Object(target));
        }
    }
    enriched
}

fn window_id_from_target(object: &serde_json::Map<String, Value>) -> Option<String> {
    object
        .get("target")
        .and_then(|target| target.get("windowId"))
        .and_then(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
}

struct RequestRuntime<'a> {
    send: &'a mut dyn FnMut(&Value) -> std::result::Result<Value, SendFailure>,
    launch: &'a mut dyn FnMut() -> Result<()>,
    sleep: &'a mut dyn FnMut(Duration),
    deadline: Duration,
}

fn resolve_uncertain_receipt(
    runtime: &mut RequestRuntime<'_>,
    request: &Value,
    request_id: Option<&str>,
    original_error: &str,
) -> Result<Value> {
    let Some(request_id) = request_id else {
        return Err(anyhow!(
            "Computer Use helper connection was lost after sending a mutating request; dispatched may be unknown; re-observe before retrying ({original_error})"
        ));
    };
    let receipt_request = if let Some(session) = request_session_id(request) {
        json!({"command": "receipt", "requestId": request_id, "sessionId": session})
    } else {
        json!({"command": "receipt", "requestId": request_id})
    };
    match (runtime.send)(&receipt_request) {
        Ok(response) => {
            remember_helper_epoch(&response);
            let ok = response
                .get("ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let code = response.get("code").and_then(Value::as_str).unwrap_or("");
            let returned_id = response.get("requestId").and_then(Value::as_str);
            if !ok && (code == "not_found" || returned_id != Some(request_id)) {
                // A missing receipt, or a receipt-query failure that does not
                // carry this request's id, cannot prove what happened; the
                // action error cached by the helper always keeps requestId.
                return Err(anyhow!(
                    "Computer Use helper connection was lost after sending mutating request {request_id}; dispatched may be unknown; re-observe before retrying (helper had no matching receipt{code_note}; {original_error})",
                    code_note = if code.is_empty() {
                        String::new()
                    } else {
                        format!(": {code}")
                    }
                ));
            }
            Ok(response)
        }
        Err(error) => Err(anyhow!(
            "Computer Use helper connection was lost after sending mutating request {request_id}; dispatched may be unknown; re-observe before retrying (receipt query failed: {}; {original_error})",
            error.message
        )),
    }
}

fn request_session_id(request: &Value) -> Option<String> {
    request
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|session| !session.is_empty())
        .map(str::to_string)
}

fn request_with_launch_via(
    request: &Value,
    launch: bool,
    runtime: &mut RequestRuntime<'_>,
) -> Result<Value> {
    let mut request = request.clone();
    // Context fields already injected by the caller (for example a JS program
    // session with a smaller remaining budget) are preserved.
    if let Some(object) = request.as_object_mut() {
        if !object.contains_key("deadlineMs") {
            object.insert("deadlineMs".into(), json!(DEFAULT_REQUEST_DEADLINE_MS));
        }
        if let Some(epoch) = cached_helper_epoch() {
            object.insert("helperEpoch".into(), json!(epoch));
        }
    }
    let mut request = enrich_request_context(&request, None, None);
    let mutating = is_mutating_request(&request);
    if mutating {
        let missing = request
            .get("requestId")
            .and_then(Value::as_str)
            .map(|id| id.trim().is_empty())
            .unwrap_or(true);
        if missing {
            if let Some(object) = request.as_object_mut() {
                object.insert("requestId".into(), json!(fresh_request_id()));
            }
        }
    }
    let request_id = request
        .get("requestId")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(str::to_string);
    let first_error = match (runtime.send)(&request) {
        Ok(value) => {
            remember_helper_epoch(&value);
            return Ok(value);
        }
        Err(error) => error,
    };
    if mutating && first_error.connected {
        return resolve_uncertain_receipt(
            runtime,
            &request,
            request_id.as_deref(),
            &first_error.message,
        );
    }
    if !launch {
        return Err(anyhow!(
            "Computer Use helper is not running ({})",
            first_error.message
        ));
    }
    (runtime.launch)()?;
    let deadline = Instant::now() + runtime.deadline;
    let mut poll_detail;
    loop {
        (runtime.sleep)(Duration::from_millis(120));
        match (runtime.send)(&request) {
            Ok(value) => {
                remember_helper_epoch(&value);
                return Ok(value);
            }
            Err(error) => {
                if mutating && error.connected {
                    return resolve_uncertain_receipt(
                        runtime,
                        &request,
                        request_id.as_deref(),
                        &error.message,
                    );
                }
                poll_detail = error.message;
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
    }
    let hint = if cfg!(target_os = "macos") {
        " On macOS the helper must be granted Screen Recording and Accessibility in System Settings."
    } else {
        " Check `future computer-use status` for backend diagnostics."
    };
    let _ = first_error.message;
    Err(anyhow!(
        "Computer Use helper did not start listening on {} ({poll_detail}).{hint}",
        endpoint_display()
    ))
}

fn configure_helper_launch_env(
    command: &mut std::process::Command,
    android: bool,
    configured_service: Option<&str>,
) {
    if android {
        let endpoint = configured_service
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("127.0.0.1:{ANDROID_SERVICE_DEFAULT_PORT}"));
        command.env(ANDROID_SERVICE_ENV, endpoint);
    }
}

#[cfg(any(target_os = "macos", test))]
fn console_owner_means_login(owner_uid: u32) -> bool {
    owner_uid != 0
}

/// Whether this Mac has a user signed in at its own screen. When the login
/// window is showing, `/dev/console` is owned by root; a GUI launch from a
/// background session (SSH, tmux, launchd) cannot start the helper until
/// someone signs in on the Mac.
#[cfg(target_os = "macos")]
fn macos_screen_login_present() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/dev/console")
        .map(|metadata| console_owner_means_login(metadata.uid()))
        .unwrap_or(false)
}

fn launch_helper(helper: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if helper.is_file() {
            // A direct executable path (tests / development) can be spawned
            // with the current environment, including FUTURE_HOME overrides.
            let mut command = std::process::Command::new(helper);
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            configure_helper_launch_env(
                &mut command,
                cfg!(target_os = "android"),
                std::env::var(ANDROID_SERVICE_ENV).ok().as_deref(),
            );
            command
                .spawn()
                .with_context(|| format!("start Computer Use helper {}", helper.display()))?;
            return Ok(());
        }
        if !macos_screen_login_present() {
            return Err(anyhow!(
                "could not launch Computer Use helper at {}: nobody is signed in at this Mac's screen (the login window is showing). Sign in on the Mac, then retry.",
                helper.display()
            ));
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
        let output = command
            .arg(helper)
            .output()
            .with_context(|| format!("launch Computer Use helper {}", helper.display()))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            return Err(anyhow!(
                "could not launch Computer Use helper at {} (open exited with {}){suffix}",
                helper.display(),
                output.status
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
        configure_helper_launch_env(
            &mut command,
            cfg!(target_os = "android"),
            std::env::var(ANDROID_SERVICE_ENV).ok().as_deref(),
        );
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
///
/// Mutating requests always carry a fresh `requestId`. If the transport fails
/// after a connection was established the request is NOT resent blindly: the
/// helper's `receipt` cache is queried with the same `requestId` and the cached
/// response is returned (or an explicit "dispatched may be unknown; re-observe
/// before retrying" error is raised). Only read-only commands and requests
/// that definitely never reached the helper are resent automatically.
pub fn request_with_launch(request: &Value, launch: bool) -> Result<Value> {
    if !AVAILABLE {
        return Err(anyhow!("Computer Use is unavailable in this build"));
    }
    // On macOS make sure the independent per-user helper copy exists and is
    // current before talking to the socket, so an old nested helper process
    // is stopped instead of silently serving the request.
    #[cfg(target_os = "macos")]
    let _ = helper_installed();
    let mut send = |req: &Value| send_request_once(req);
    let mut launch_helper_fn = || -> Result<()> {
        let helper = helper_installed().ok_or_else(|| {
            anyhow!(
                "Computer Use helper is not installed. Run `future computer-use install` or `make install`."
            )
        })?;
        launch_helper(&helper)
    };
    let mut sleep = |duration: Duration| std::thread::sleep(duration);
    let mut runtime = RequestRuntime {
        send: &mut send,
        launch: &mut launch_helper_fn,
        sleep: &mut sleep,
        deadline: Duration::from_secs(10),
    };
    request_with_launch_via(request, launch, &mut runtime)
}

pub fn request(request: &Value) -> Result<Value> {
    request_with_launch(request, true)
}

struct PrerequisiteInput {
    os: &'static str,
    platform_supported: bool,
    helper_installed: bool,
    helper_path: String,
    running: bool,
    helper_version: String,
    installed_helper_version: Option<String>,
    permissions_required: bool,
    permissions: ComputerUsePermissions,
    environment_ok: bool,
    environment_detail: String,
    future_cli: Option<String>,
}

fn executable_names(program: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let mut names = vec![program.to_string()];
        let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        for extension in extensions.split(';').filter(|ext| !ext.trim().is_empty()) {
            names.push(format!("{program}{}", extension.trim()));
        }
        names
    }
    #[cfg(not(windows))]
    {
        vec![program.to_string()]
    }
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names = executable_names(program);
    for directory in std::env::split_paths(&path) {
        if directory.as_os_str().is_empty() || !directory.is_absolute() {
            continue;
        }
        for name in &names {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn first_on_path(programs: &[&str]) -> Option<String> {
    programs
        .iter()
        .find(|program| find_on_path(program).is_some())
        .map(|program| (*program).to_string())
}

/// The helper itself is the execution environment; these are the external
/// commands it shells out to, per platform. Native paths need none beyond the
/// OS-provided binaries listed here.
fn environment_prerequisite() -> (bool, String) {
    #[cfg(target_os = "macos")]
    {
        let required = ["/usr/bin/open", "/usr/sbin/screencapture"];
        let missing: Vec<&str> = required
            .iter()
            .copied()
            .filter(|path| !Path::new(path).is_file())
            .collect();
        if missing.is_empty() {
            (
                true,
                "/usr/bin/open, /usr/sbin/screencapture available".into(),
            )
        } else {
            (false, format!("missing: {}", missing.join(", ")))
        }
    }
    #[cfg(target_os = "windows")]
    {
        (true, "native backend; no external tools required".into())
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty());
        if has_display {
            return (true, "X11/XWayland display (DISPLAY set)".into());
        }
        let has_wayland =
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
        if !has_wayland {
            return (false, "DISPLAY and WAYLAND_DISPLAY are both unset".into());
        }
        let capture = first_on_path(&["grim", "gnome-screenshot", "spectacle"]);
        let input = first_on_path(&["wtype", "ydotool"]);
        let mut missing = Vec::new();
        if capture.is_none() {
            missing.push("capture: grim/gnome-screenshot/spectacle".to_string());
        }
        if input.is_none() {
            missing.push("input: wtype/ydotool".to_string());
        }
        if missing.is_empty() {
            (
                true,
                format!(
                    "Wayland display; capture={}, input={}",
                    capture.unwrap_or_default(),
                    input.unwrap_or_default()
                ),
            )
        } else {
            (false, missing.join("; "))
        }
    }
    #[cfg(target_os = "android")]
    {
        let required = ["screencap", "input"];
        let missing: Vec<&str> = required
            .iter()
            .copied()
            .filter(|program| find_on_path(program).is_none())
            .collect();
        if missing.is_empty() {
            (true, "screencap, input available".into())
        } else {
            (false, format!("missing: {}", missing.join(", ")))
        }
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        (false, "no Computer Use backend for this platform".into())
    }
}

fn helper_bundle_version(helper_path: &Path) -> Option<String> {
    let plist = helper_path.join("Contents").join("Info.plist");
    let text = std::fs::read_to_string(plist).ok()?;
    let after_key = text.split_once("<key>CFBundleShortVersionString</key>")?.1;
    let start = after_key.find("<string>")? + "<string>".len();
    let end = after_key[start..].find("</string>")?;
    let version = after_key[start..start + end].trim();
    (!version.is_empty()).then(|| version.to_string())
}

fn installed_helper_version(helper_path: &str) -> Option<String> {
    helper_bundle_version(Path::new(helper_path))
}

fn build_prerequisites(input: &PrerequisiteInput) -> Vec<ComputerUsePrerequisite> {
    let mut checks = vec![ComputerUsePrerequisite {
        id: "platform".into(),
        ok: input.platform_supported,
        required: true,
        detail: if input.platform_supported {
            input.os.to_string()
        } else {
            format!("unsupported platform: {}", input.os)
        },
    }];
    checks.push(ComputerUsePrerequisite {
        id: "helper".into(),
        ok: input.helper_installed,
        required: true,
        detail: if input.helper_installed {
            input.helper_path.clone()
        } else {
            "helper not installed".into()
        },
    });
    checks.push(ComputerUsePrerequisite {
        id: "helper_running".into(),
        ok: input.running,
        required: false,
        detail: if input.running {
            if input.helper_version.is_empty() {
                "running".into()
            } else {
                format!("running v{}", input.helper_version)
            }
        } else {
            "not running; starts on demand".into()
        },
    });
    if let Some(installed) = input
        .installed_helper_version
        .as_deref()
        .filter(|version| !version.is_empty())
    {
        if input.running && !input.helper_version.is_empty() {
            let matches = installed == input.helper_version;
            checks.push(ComputerUsePrerequisite {
                id: "helper_version".into(),
                ok: matches,
                required: false,
                detail: if matches {
                    format!("matches installed v{installed}")
                } else {
                    format!(
                        "running v{}, installed v{installed}; restart the helper",
                        input.helper_version
                    )
                },
            });
        }
    }
    let missing_permissions: Vec<&str> = if input.permissions_required {
        let mut missing = Vec::new();
        if !input.permissions.screen_recording {
            missing.push("screenRecording");
        }
        if !input.permissions.accessibility {
            missing.push("accessibility");
        }
        missing
    } else {
        Vec::new()
    };
    checks.push(ComputerUsePrerequisite {
        id: "permissions".into(),
        // Permission flags come from the running helper; before it runs they
        // are unknown, not "missing".
        ok: !input.permissions_required || !input.running || missing_permissions.is_empty(),
        required: input.permissions_required,
        detail: if !input.permissions_required {
            "not required on this platform".into()
        } else if !input.running {
            "not checked: helper is not running".into()
        } else if missing_permissions.is_empty() {
            "screenRecording, accessibility granted".into()
        } else {
            format!("missing: {}", missing_permissions.join(", "))
        },
    });
    checks.push(ComputerUsePrerequisite {
        id: "environment".into(),
        ok: input.environment_ok,
        required: true,
        detail: input.environment_detail.clone(),
    });
    checks.push(ComputerUsePrerequisite {
        id: "future_cli".into(),
        ok: input.future_cli.is_some(),
        required: false,
        detail: input.future_cli.clone().unwrap_or_else(|| {
            "not found on PATH (optional; runtime starts the helper directly)".into()
        }),
    });
    checks
}

fn collect_prerequisites(status: &ComputerUseStatus) -> Vec<ComputerUsePrerequisite> {
    let (environment_ok, environment_detail) = environment_prerequisite();
    build_prerequisites(&PrerequisiteInput {
        os: std::env::consts::OS,
        platform_supported: status.platform_supported,
        helper_installed: status.helper_installed,
        helper_path: status.helper_path.clone(),
        running: status.running,
        helper_version: status.helper_version.clone(),
        installed_helper_version: installed_helper_version(&status.helper_path),
        permissions_required: status.permissions_required,
        permissions: status.permissions.clone(),
        environment_ok,
        environment_detail,
        future_cli: find_on_path("future").map(|path| path.display().to_string()),
    })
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
            backend: None,
            features: Vec::new(),
            degradation: Value::Null,
            last_request_ms: None,
            prerequisites: Vec::new(),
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
        backend: None,
        features: Vec::new(),
        degradation: Value::Null,
        last_request_ms: None,
        prerequisites: Vec::new(),
    };
    if !platform_supported() {
        status.error = Some("Computer Use is not implemented on this platform.".to_string());
        status.prerequisites = collect_prerequisites(&status);
        return status;
    }
    match request_with_launch(&json!({"command": "status"}), launch) {
        Ok(value) => {
            status.running = true;
            match serde_json::from_value::<ComputerUseHelperStatus>(value.clone()) {
                Ok(parsed) => {
                    status.permissions = parsed.permissions;
                    status.helper_version = parsed.version;
                    status.helper_pid = parsed.pid;
                    status.frontmost = parsed.frontmost;
                    status.backend = parsed.backend;
                    status.features = parsed.features;
                    status.degradation = parsed.degradation;
                    status.last_request_ms = parsed.last_request_ms;
                    if !parsed.ok {
                        status.error = parsed.error;
                    }
                }
                Err(error) => {
                    status.error = Some(format!("helper returned unreadable status: {error}"));
                }
            }
        }
        Err(error) => {
            // Passive status (the switch is off, so the helper is expected to
            // be stopped) must not present "connection refused" as a fault.
            if launch {
                status.error = Some(error.to_string());
            }
        }
    }
    status.prerequisites = collect_prerequisites(&status);
    status
}

/// Read the helper status without spawning a process (safe for the off path).
pub fn status_passive() -> ComputerUseStatus {
    status(false)
}

/// Send a request and translate `{ok:false, code, error}` into an error.
pub fn call(request_value: &Value) -> Result<Value> {
    let value = request(request_value)?;
    ensure_helper_ok(value)
}

/// Agent-side call bound to a stable session id (used by the `computer` tool
/// and `computer_run_code`) with the default call deadline budget.
pub fn call_in_session(request_value: &Value, session_id: Option<&str>) -> Result<Value> {
    call_in_session_with_budget(request_value, session_id, DEFAULT_REQUEST_DEADLINE_MS)
}

/// Session-scoped call with an explicit remaining-time budget in milliseconds.
pub fn call_in_session_with_budget(
    request_value: &Value,
    session_id: Option<&str>,
    budget_ms: u64,
) -> Result<Value> {
    let enriched = enrich_request_context(request_value, session_id, Some(budget_ms.max(1)));
    let value = request(&enriched)?;
    ensure_helper_ok(value)
}

/// Session-scoped raw request (no `{ok:false}` translation).
pub fn request_in_session(request_value: &Value, session_id: Option<&str>) -> Result<Value> {
    let enriched =
        enrich_request_context(request_value, session_id, Some(DEFAULT_REQUEST_DEADLINE_MS));
    request(&enriched)
}

fn ensure_helper_ok(value: Value) -> Result<Value> {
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
        let structured: serde_json::Map<String, Value> = [
            "completedSteps",
            "failedStep",
            "dispatch",
            "observation",
            "verification",
            "requestId",
        ]
        .into_iter()
        .filter_map(|key| value.get(key).map(|v| (key.to_string(), v.clone())))
        .collect();
        if structured.is_empty() {
            return Err(anyhow!("[{}] {}", code, message));
        }
        // Keep action receipts attached to failures: callers need to know
        // which step failed and what was already dispatched instead of
        // receiving only a flattened error string.
        let receipt = Value::Object(structured);
        return Err(anyhow!("[{}] {} | receipt: {}", code, message, receipt));
    }
    Ok(value)
}

/// Encode a screenshot response value into an observation ready for the next
/// LLM request. The image is a data URL in the same shape user attachments
/// use, so every vision-capable adapter handles it without a special case.
fn observation_caption(with_image: &Value, text_fallback: &str) -> String {
    let text = with_image
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or(text_fallback);
    let width = with_image
        .get("imageWidth")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let height = with_image
        .get("imageHeight")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut caption = text.to_string();
    if width > 0 && height > 0 && !caption.contains(&format!("{width}x{height}")) {
        caption.push_str(&format!(
            "\nScreenshot dimensions: {width}x{height} pixels. Coordinates are integer pixels in THIS image."
        ));
    }
    if let Some(app) = with_image
        .get("frontmost")
        .and_then(|f| f.get("app"))
        .and_then(Value::as_str)
    {
        if !app.is_empty() {
            caption.push_str(&format!("\nFrontmost application: {app}"));
        }
    }
    caption
}

pub fn observation_from_response(seq: u64, response: &Value) -> Option<CuaObservation> {
    let image = response.get("image").and_then(Value::as_str)?;
    if image.is_empty() {
        return None;
    }
    let caption = observation_caption(response, "Screenshot attached.");
    Some(CuaObservation {
        seq,
        caption,
        image_data_urls: vec![format!("data:image/jpeg;base64,{image}")],
    })
}

/// Move the base64 image out of an owned helper response into the data URL
/// (one buffer, prefixed in place) so callers that no longer need the raw
/// response do not keep a second copy of the full base64 payload.
pub fn observation_from_response_owned(seq: u64, mut response: Value) -> Option<CuaObservation> {
    let image = response
        .as_object_mut()?
        .remove("image")
        .and_then(|value| match value {
            Value::String(text) => Some(text),
            _ => None,
        })?;
    if image.is_empty() {
        return None;
    }
    let caption = observation_caption(&response, "Screenshot attached.");
    let mut data_url = image;
    data_url.insert_str(0, "data:image/jpeg;base64,");
    Some(CuaObservation {
        seq,
        caption,
        image_data_urls: vec![data_url],
    })
}

/// Merge a post-action screenshot observation into the original action
/// response while keeping its dispatch receipt fields (`dispatched`, `route`,
/// `foregroundChanged`, `heldInput`, `actionsRun`, ...). Screenshot fields
/// provide the image, dimensions, path and window metadata; the original
/// action text stays ahead of the screenshot caption.
pub fn merge_action_observation(action_response: &Value, screenshot: &Value) -> Value {
    merge_action_observation_owned(action_response.clone(), screenshot.clone())
}

/// Owned variant of [`merge_action_observation`] that moves fields instead of
/// cloning the screenshot's base64 image.
pub fn merge_action_observation_owned(action_response: Value, screenshot: Value) -> Value {
    let mut merged = screenshot;
    let shot_text = merged
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let shot_observation = merged
        .get("observation")
        .filter(|value| !value.is_null())
        .cloned();
    let shot_verification = merged
        .get("verification")
        .filter(|value| !value.is_null())
        .cloned();
    let mut source = match action_response {
        Value::Object(map) => map,
        _ => return merged,
    };
    let action_text = match source.remove("text") {
        Some(Value::String(text)) => text,
        _ => String::new(),
    };
    let action_observation = source
        .remove("observation")
        .filter(|value| !value.is_null());
    let action_verification = source
        .remove("verification")
        .filter(|value| !value.is_null());
    let Some(target) = merged.as_object_mut() else {
        return merged;
    };
    for (key, value) in source {
        target.insert(key, value);
    }
    let text = match (action_text.is_empty(), shot_text.is_empty()) {
        (true, _) => shot_text,
        (false, true) => action_text,
        (false, false) => format!("{action_text}\n{shot_text}"),
    };
    target.insert("text".into(), json!(text));
    if target.get("dispatch").is_none_or(Value::is_null)
        && target.get("dispatched").and_then(Value::as_bool) == Some(true)
    {
        target.insert("dispatch".into(), json!({"dispatched": true}));
    }
    target.insert(
        "observation".into(),
        action_observation
            .or(shot_observation)
            .unwrap_or(Value::Null),
    );
    target.insert(
        "verification".into(),
        action_verification
            .or(shot_verification)
            .unwrap_or(Value::Null),
    );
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
        if object.get("dispatch").is_none_or(Value::is_null)
            && object.get("dispatched").and_then(Value::as_bool) == Some(true)
        {
            object.insert("dispatch".into(), json!({"dispatched": true}));
        }
        if object.get("observation").is_none_or(Value::is_null) {
            object.insert(
                "observation".into(),
                json!({"kind": "screenshot", "ok": false, "error": error}),
            );
        }
        object.entry("verification").or_insert(Value::Null);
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
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[test]
    fn helper_launch_injects_android_companion_service_env() {
        let env_of = |command: &std::process::Command| -> HashMap<
            std::ffi::OsString,
            Option<std::ffi::OsString>,
        > {
            command
                .get_envs()
                .map(|(key, value)| (key.to_os_string(), value.map(|v| v.to_os_string())))
                .collect()
        };
        let service_env = |command: &std::process::Command| -> Option<std::ffi::OsString> {
            env_of(command)
                .get(std::ffi::OsStr::new(ANDROID_SERVICE_ENV))
                .cloned()
                .flatten()
        };

        let mut android_default = std::process::Command::new("helper");
        configure_helper_launch_env(&mut android_default, true, None);
        assert_eq!(
            service_env(&android_default),
            Some("127.0.0.1:17331".into()),
            "Android helper launch must point at the loopback companion service"
        );

        let mut android_explicit = std::process::Command::new("helper");
        configure_helper_launch_env(&mut android_explicit, true, Some("10.0.0.2:9999"));
        assert_eq!(
            service_env(&android_explicit),
            Some("10.0.0.2:9999".into()),
            "an explicit endpoint must be preserved"
        );

        let mut other_platform = std::process::Command::new("helper");
        configure_helper_launch_env(&mut other_platform, false, None);
        assert_eq!(
            service_env(&other_platform),
            None,
            "non-Android launches must not gain the Android env var"
        );
    }

    #[test]
    fn computer_use_is_available_in_this_build() {
        assert!(std::hint::black_box(super::AVAILABLE));
        assert!(super::platform_supported());
        // Passive status must not spawn a helper; its enabled flag depends on
        // the machine's settings and is deliberately not asserted here.
        let status = super::status(false);
        assert!(status.platform_supported);
    }

    #[test]
    fn helper_status_accepts_fractional_last_request_ms() {
        let parsed: ComputerUseHelperStatus = serde_json::from_value(json!({
            "ok": true,
            "protocol": 1,
            "version": "1.5.0",
            "platform": "macos",
            "permissions": {
                "accessibility": true,
                "screenRecording": true,
                "secureInput": false
            },
            "lastRequestMs": 0.66
        }))
        .expect("fractional macOS timing must not discard the whole status");
        assert!(parsed.permissions.accessibility);
        assert!(parsed.permissions.screen_recording);
        assert_eq!(parsed.last_request_ms, Some(0.66));
    }

    #[test]
    fn console_login_probe_treats_root_owner_as_login_window() {
        assert!(!console_owner_means_login(0));
        assert!(console_owner_means_login(501));
    }

    #[test]
    fn prerequisites_report_required_and_optional_gaps() {
        let input = PrerequisiteInput {
            os: "macos",
            platform_supported: true,
            helper_installed: false,
            helper_path: "/missing/helper".into(),
            running: false,
            helper_version: String::new(),
            installed_helper_version: None,
            permissions_required: true,
            permissions: ComputerUsePermissions::default(),
            environment_ok: false,
            environment_detail: "missing: open".into(),
            future_cli: None,
        };
        let checks = build_prerequisites(&input);
        let check = |id: &str| {
            checks
                .iter()
                .find(|check| check.id == id)
                .unwrap_or_else(|| panic!("missing prerequisite {id}: {checks:?}"))
        };
        assert!(check("platform").ok && check("platform").required);
        assert!(!check("platform").detail.is_empty());
        assert!(!check("helper").ok && check("helper").required);
        assert!(!check("helper_running").ok && !check("helper_running").required);
        assert!(check("permissions").ok && check("permissions").required);
        assert!(
            check("permissions").detail.contains("not checked"),
            "{}",
            check("permissions").detail
        );
        assert!(!check("environment").ok && check("environment").required);
        assert!(!check("future_cli").ok && !check("future_cli").required);

        let ready = PrerequisiteInput {
            platform_supported: true,
            helper_installed: true,
            helper_path: "/installed/helper".into(),
            running: true,
            helper_version: "1.5.1".into(),
            installed_helper_version: Some("1.5.1".into()),
            permissions_required: true,
            permissions: ComputerUsePermissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            environment_ok: true,
            environment_detail: "ok".into(),
            future_cli: Some("/usr/local/bin/future".into()),
            ..input
        };
        let checks = build_prerequisites(&ready);
        assert!(
            checks.iter().all(|check| check.ok),
            "ready prerequisites should all pass: {checks:?}"
        );
    }

    #[test]
    fn prerequisites_report_missing_permissions_only_while_helper_runs() {
        let input = PrerequisiteInput {
            os: "macos",
            platform_supported: true,
            helper_installed: true,
            helper_path: "/installed/helper".into(),
            running: true,
            helper_version: "1.5.1".into(),
            installed_helper_version: Some("1.5.1".into()),
            permissions_required: true,
            permissions: ComputerUsePermissions::default(),
            environment_ok: true,
            environment_detail: "ok".into(),
            future_cli: None,
        };
        let checks = build_prerequisites(&input);
        let permissions = checks
            .iter()
            .find(|check| check.id == "permissions")
            .expect("permissions check");
        assert!(!permissions.ok && permissions.required);
        assert!(permissions.detail.contains("screenRecording"));
        assert!(permissions.detail.contains("accessibility"));
    }

    #[test]
    fn prerequisites_flag_a_stale_running_helper_version() {
        let input = PrerequisiteInput {
            os: "macos",
            platform_supported: true,
            helper_installed: true,
            helper_path: "/installed/helper".into(),
            running: true,
            helper_version: "1.5.0".into(),
            installed_helper_version: Some("1.5.1".into()),
            permissions_required: true,
            permissions: ComputerUsePermissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            environment_ok: true,
            environment_detail: "ok".into(),
            future_cli: Some("/usr/local/bin/future".into()),
        };
        let checks = build_prerequisites(&input);
        let version = checks
            .iter()
            .find(|check| check.id == "helper_version")
            .expect("version check");
        assert!(!version.ok);
        assert!(!version.required);
        assert!(version.detail.contains("restart the helper"));
    }

    #[test]
    fn installed_helper_version_reads_the_bundle_plist() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            "<plist><dict><key>CFBundleShortVersionString</key><string>1.5.1</string></dict></plist>",
        )
        .unwrap();
        assert_eq!(
            installed_helper_version(&dir.path().display().to_string()),
            Some("1.5.1".into())
        );
    }

    #[test]
    fn observation_slot_enforces_image_count_and_byte_budget_with_omitted_marker() {
        let slot = ObservationSlot::default();
        slot.store_with_limits(
            "caption".to_string(),
            vec!["a".repeat(10), "b".repeat(10), "c".repeat(10)],
            2,
            100,
        );
        let observation = slot.latest().expect("observation");
        assert_eq!(observation.image_data_urls.len(), 2);
        assert_eq!(observation.image_data_urls[0], "b".repeat(10));
        assert_eq!(observation.image_data_urls[1], "c".repeat(10));
        assert!(
            observation
                .caption
                .contains("1 screenshot(s) omitted to stay within the 2-image / 100-byte"),
            "{}",
            observation.caption
        );

        // Byte budget evicts the oldest images and leaves an explicit marker.
        slot.store_with_limits(
            "caption".to_string(),
            vec!["x".repeat(40), "y".repeat(40), "z".repeat(40)],
            4,
            50,
        );
        let observation = slot.latest().expect("observation");
        assert_eq!(observation.image_data_urls, vec!["z".repeat(40)]);
        assert!(
            observation
                .caption
                .contains("2 screenshot(s) omitted to stay within the 4-image / 50-byte"),
            "{}",
            observation.caption
        );

        // A single image larger than the cap is omitted rather than silently corrupted.
        slot.store_with_limits("caption".to_string(), vec!["q".repeat(80)], 4, 50);
        let observation = slot.latest().expect("observation");
        assert!(observation.image_data_urls.is_empty());
        assert!(observation.caption.contains("1 screenshot(s) omitted"));
        const { assert!(MAX_OBSERVATION_IMAGE_BYTES > 0) };
    }

    #[test]
    fn mutating_lost_response_queries_receipt_and_does_not_resend() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let receipts: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));
        let executions = Arc::new(Mutex::new(0usize));
        let mut launched = false;
        let sent_ref = sent.clone();
        let receipts_ref = receipts.clone();
        let executions_ref = executions.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            match request_command(request).as_str() {
                "click" => {
                    *executions_ref.lock().unwrap() += 1;
                    let request_id = request["requestId"]
                        .as_str()
                        .expect("requestId")
                        .to_string();
                    let response = json!({
                        "ok": true,
                        "text": "Clicked.",
                        "dispatched": true,
                        "requestId": request_id
                    });
                    receipts_ref
                        .lock()
                        .unwrap()
                        .insert(request_id, response.clone());
                    // Connection was established, then the response was lost.
                    Err(SendFailure {
                        connected: true,
                        message: "read response: timed out".into(),
                    })
                }
                "receipt" => {
                    let request_id = request["requestId"].as_str().unwrap_or("");
                    match receipts_ref.lock().unwrap().get(request_id).cloned() {
                        Some(response) => Ok(response),
                        None => Ok(json!({
                            "ok": false,
                            "code": "not_found",
                            "error": "missing"
                        })),
                    }
                }
                other => panic!("unexpected command {other}"),
            }
        };
        let mut launch = || {
            launched = true;
            Ok(())
        };
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response = request_with_launch_via(
            &json!({"command": "click", "x": 10, "y": 20}),
            true,
            &mut runtime,
        )
        .expect("cached receipt response");
        assert_eq!(response["ok"], true);
        assert_eq!(response["dispatched"], true);
        assert!(response["requestId"].is_string());
        assert!(!launched, "receipt resolution must not relaunch the helper");
        assert_eq!(*executions.lock().unwrap(), 1, "click must execute once");
        let requests = sent.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "click then receipt: {requests:?}");
        assert_eq!(requests[0]["command"], "click");
        assert_eq!(requests[1]["command"], "receipt");
        assert_eq!(requests[1]["requestId"], requests[0]["requestId"]);
    }

    #[test]
    fn mutating_lost_response_without_receipt_returns_explicit_unknown_error() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let executions = Arc::new(Mutex::new(0usize));
        let sent_ref = sent.clone();
        let executions_ref = executions.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            match request_command(request).as_str() {
                "type" => {
                    *executions_ref.lock().unwrap() += 1;
                    Err(SendFailure {
                        connected: true,
                        message: "helper closed the connection without a response".into(),
                    })
                }
                "receipt" => Ok(json!({"ok": false, "code": "not_found", "error": "missing"})),
                other => panic!("unexpected command {other}"),
            }
        };
        let mut launch = || Ok(());
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let error = request_with_launch_via(
            &json!({"command": "type", "text": "hello"}),
            true,
            &mut runtime,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("dispatched may be unknown; re-observe before retrying"),
            "{error}"
        );
        assert_eq!(*executions.lock().unwrap(), 1);
        assert_eq!(sent.lock().unwrap().len(), 2);
    }

    #[test]
    fn mutating_lost_response_receipt_query_error_without_request_id_is_unknown() {
        let mut send = |request: &Value| match request_command(request).as_str() {
            "click" => Err(SendFailure {
                connected: true,
                message: "read response: timed out".into(),
            }),
            "receipt" => Ok(json!({
                "ok": false,
                "code": "unknown_command",
                "error": "unknown command: receipt"
            })),
            other => panic!("unexpected command {other}"),
        };
        let mut launch = || Ok(());
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let error = request_with_launch_via(
            &json!({"command": "click", "x": 1, "y": 2}),
            true,
            &mut runtime,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("dispatched may be unknown; re-observe before retrying")
                && error.contains("unknown_command"),
            "{error}"
        );
    }

    #[test]
    fn mutating_lost_response_cached_action_error_with_request_id_is_returned() {
        let mut send = |request: &Value| match request_command(request).as_str() {
            "click" => Err(SendFailure {
                connected: true,
                message: "read response: timed out".into(),
            }),
            "receipt" => {
                let id = request["requestId"].as_str().unwrap().to_string();
                Ok(json!({
                    "ok": false,
                    "code": "coords_out_of_bounds",
                    "error": "outside",
                    "requestId": id
                }))
            }
            other => panic!("unexpected command {other}"),
        };
        let mut launch = || Ok(());
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response = request_with_launch_via(
            &json!({"command": "click", "x": 1, "y": 2}),
            true,
            &mut runtime,
        )
        .expect("cached action error receipt");
        assert_eq!(response["ok"], false);
        assert_eq!(response["code"], "coords_out_of_bounds");
        assert!(response["requestId"].is_string());
    }

    #[test]
    fn read_only_startup_launches_and_sends_once_without_request_id() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let running = Arc::new(Mutex::new(false));
        let mut launches = 0usize;
        let sent_ref = sent.clone();
        let running_ref = running.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            if *running_ref.lock().unwrap() {
                Ok(json!({"ok": true, "protocol": 1}))
            } else {
                Err(SendFailure {
                    connected: false,
                    message: "connect: not found".into(),
                })
            }
        };
        let running_launch = running.clone();
        let mut launch = || {
            launches += 1;
            *running_launch.lock().unwrap() = true;
            Ok(())
        };
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response = request_with_launch_via(&json!({"command": "status"}), true, &mut runtime)
            .expect("status after launch");
        assert_eq!(response["ok"], true);
        assert_eq!(launches, 1);
        let requests = sent.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "one failed connect then one success");
        assert!(requests[0].get("requestId").is_none(), "{:?}", requests[0]);
        assert!(requests[1].get("requestId").is_none(), "{:?}", requests[1]);

        // launch=false never spawns and sends once, preserving status(false).
        let mut send = |_request: &Value| {
            Err(SendFailure {
                connected: false,
                message: "connect: refused".into(),
            })
        };
        let mut launch = || {
            panic!("launch=false must not launch");
            #[allow(unreachable_code)]
            Ok(())
        };
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let error = request_with_launch_via(&json!({"command": "status"}), false, &mut runtime)
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not running"), "{error}");
    }

    #[test]
    fn mutating_startup_waits_for_helper_then_sends_once() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let executions = Arc::new(Mutex::new(0usize));
        let running = Arc::new(Mutex::new(false));
        let sent_ref = sent.clone();
        let executions_ref = executions.clone();
        let running_ref = running.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            if *running_ref.lock().unwrap() {
                *executions_ref.lock().unwrap() += 1;
                Ok(json!({"ok": true, "text": "Invoked."}))
            } else {
                Err(SendFailure {
                    connected: false,
                    message: "connect: refused".into(),
                })
            }
        };
        let mut launches = 0usize;
        let running_launch = running.clone();
        let mut launch = || {
            launches += 1;
            *running_launch.lock().unwrap() = true;
            Ok(())
        };
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response =
            request_with_launch_via(&json!({"command": "invoke", "id": "0"}), true, &mut runtime)
                .expect("invoke after launch");
        assert_eq!(response["ok"], true);
        assert_eq!(launches, 1);
        assert_eq!(*executions.lock().unwrap(), 1);
        let requests = sent.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests[0]["requestId"].is_string());
        assert_eq!(requests[0]["requestId"], requests[1]["requestId"]);
    }

    #[test]
    fn strict_read_only_request_classification_excludes_observations() {
        for command in [
            "status",
            "list_apps",
            "list_windows",
            "find_apps",
            "state",
            "get_state",
            "capabilities",
            "receipt",
            "frontmost",
        ] {
            assert!(
                is_read_only_request(&json!({"command": command})),
                "{command} must be strictly read-only"
            );
        }
        for command in [
            "tree",
            "screenshot",
            "zoom",
            "click",
            "type",
            "key",
            "batch",
            "image",
            "cancel",
            "release_held",
        ] {
            assert!(
                !is_read_only_request(&json!({"command": command})),
                "{command} must not be blindly resent"
            );
        }
    }

    #[test]
    fn observation_request_is_treated_as_mutating_for_uncertain_retry() {
        // `tree` may launch or switch the target app, so a connected transport
        // failure must resolve through the receipt cache (same requestId)
        // instead of resending the observation.
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let sent_ref = sent.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            match request_command(request).as_str() {
                "tree" => Err(SendFailure {
                    connected: true,
                    message: "read response: timed out".into(),
                }),
                "receipt" => Ok(json!({
                    "ok": true,
                    "text": "tree from receipt",
                    "treeRevision": 4,
                    "requestId": request["requestId"]
                })),
                other => panic!("unexpected command {other}"),
            }
        };
        let mut launch = || Ok(());
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response = request_with_launch_via(
            &json!({"command": "tree", "app": "Notes", "sessionId": "s-1"}),
            true,
            &mut runtime,
        )
        .expect("tree receipt");
        assert_eq!(response["treeRevision"], 4);
        let requests = sent.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "tree must be sent once");
        assert_eq!(requests[0]["command"], "tree");
        assert!(requests[0]["requestId"].is_string());
        assert_eq!(requests[1]["command"], "receipt");
        assert_eq!(requests[1]["requestId"], requests[0]["requestId"]);
        assert_eq!(requests[1]["sessionId"], "s-1");
        assert_eq!(requests[0]["deadlineMs"], DEFAULT_REQUEST_DEADLINE_MS);
        assert_eq!(requests[0]["target"]["app"], "Notes");
    }

    #[test]
    fn strictly_read_only_request_is_resent_after_connected_failure() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let attempts = Arc::new(Mutex::new(0usize));
        let sent_ref = sent.clone();
        let attempts_ref = attempts.clone();
        let mut send = move |request: &Value| {
            sent_ref.lock().unwrap().push(request.clone());
            let mut count = attempts_ref.lock().unwrap();
            *count += 1;
            if *count == 1 {
                Err(SendFailure {
                    connected: true,
                    message: "read response: reset".into(),
                })
            } else {
                Ok(json!({"ok": true, "windows": []}))
            }
        };
        let mut launches = 0usize;
        let mut launch = || {
            launches += 1;
            Ok(())
        };
        let mut sleep = |_duration: Duration| {};
        let mut runtime = RequestRuntime {
            send: &mut send,
            launch: &mut launch,
            sleep: &mut sleep,
            deadline: Duration::from_millis(200),
        };
        let response =
            request_with_launch_via(&json!({"command": "list_windows"}), true, &mut runtime)
                .expect("read-only resend");
        assert_eq!(response["ok"], true);
        let requests = sent.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|req| req["command"] == "list_windows"));
        assert!(requests.iter().all(|req| req.get("requestId").is_none()));
    }

    #[test]
    fn enrich_request_context_injects_session_deadline_target_and_epoch() {
        reset_helper_epoch_cache_for_test();
        let enriched = enrich_request_context(
            &json!({"command": "click", "x": 1, "y": 2, "app": "Calculator", "windowId": 42, "display": 1}),
            Some("session-abc"),
            Some(1234),
        );
        assert_eq!(enriched["sessionId"], "session-abc");
        assert_eq!(enriched["deadlineMs"], 1234);
        assert_eq!(enriched["target"]["app"], "Calculator");
        assert_eq!(enriched["target"]["windowId"], "42");
        assert_eq!(enriched["target"]["display"], 1);
        // Model-written fields are preserved; the agent only fills defaults.
        let explicit = enrich_request_context(
            &json!({"command": "wait", "ms": 1, "deadlineMs": 777}),
            Some("session-abc"),
            Some(999),
        );
        assert_eq!(explicit["deadlineMs"], 777);
        assert!(explicit.get("target").is_none());

        remember_helper_epoch(&json!({"ok": true, "helperEpoch": "epoch-2"}));
        let with_epoch = enrich_request_context(&json!({"command": "tree"}), None, None);
        assert_eq!(with_epoch["helperEpoch"], "epoch-2");
        assert_eq!(with_epoch["deadlineMs"], DEFAULT_REQUEST_DEADLINE_MS);
        assert!(with_epoch.get("sessionId").is_none());
        reset_helper_epoch_cache_for_test();
    }

    #[test]
    fn owned_observation_moves_base64_without_keeping_raw_response_field() {
        let response = json!({
            "ok": true,
            "text": "Screenshot attached",
            "image": "aGVsbG8=",
            "imageWidth": 10,
            "imageHeight": 20,
            "frontmost": {"app": "Notes"}
        });
        let observation = observation_from_response_owned(3, response).expect("observation");
        assert_eq!(observation.seq, 3);
        assert_eq!(
            observation.image_data_urls,
            vec!["data:image/jpeg;base64,aGVsbG8="]
        );
        assert!(observation.caption.contains("Screenshot attached"));
        assert!(observation.caption.contains("10x20"));
        assert!(observation.caption.contains("Frontmost application: Notes"));
        assert!(observation_from_response_owned(0, json!({"ok": true})).is_none());
    }

    #[test]
    fn observation_slot_reports_per_slot_image_stats() {
        let slot = ObservationSlot::default();
        assert_eq!(slot.stats(), ObservationImageStats::default());
        slot.store_with_limits(
            "first".to_string(),
            vec!["aa".repeat(5), "bb".repeat(5)],
            4,
            100,
        );
        let stats = slot.stats();
        assert_eq!(stats.images, 2);
        assert_eq!(stats.bytes, 20);
        assert_eq!(stats.omitted_total, 0);
        assert_eq!(stats.max_images, 4);
        slot.store_with_limits(
            "second".to_string(),
            vec!["cc".repeat(10), "dd".repeat(10), "ee".repeat(10)],
            2,
            100,
        );
        let stats = slot.stats();
        assert_eq!(stats.omitted_total, 1);
        assert_eq!(stats.images, 2);
        assert_eq!(stats.bytes, 40);
        assert_eq!(stats.max_images, 2);
        assert_eq!(slot.latest().unwrap().image_data_urls.len(), 2);
        slot.clear();
        assert!(slot.latest().is_none());
        assert_eq!(
            slot.stats().omitted_total,
            1,
            "clear keeps cumulative omitted stats"
        );
    }
    #[test]
    fn helper_failure_keeps_structured_action_receipt() {
        let error = ensure_helper_ok(json!({
            "ok": false,
            "code": "batch_failed",
            "error": "action 1 failed",
            "requestId": "b-1",
            "completedSteps": 1,
            "failedStep": 1,
            "dispatch": {"dispatched": true}
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("[batch_failed] action 1 failed"), "{error}");
        assert!(error.contains("\"completedSteps\":1"), "{error}");
        assert!(
            error.contains("\"dispatch\":{\"dispatched\":true}"),
            "{error}"
        );
    }
}
