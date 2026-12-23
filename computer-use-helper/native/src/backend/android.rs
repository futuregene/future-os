use crate::backend::android_service::{
    select_android_route, AndroidRoute, AndroidServiceClient, AndroidServiceEndpoint,
    ANDROID_SERVICE_DEFAULT_PORT,
};
use crate::backend::{
    ax_line, AxNode, AxTree, Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo,
};
use crate::protocol::{HelperError, Permissions};
use image::imageops::crop_imm;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Android helper backend. It runs on the device (Termux, adb shell, or a
/// rooted shell) and drives the phone through the platform's `screencap` and
/// `input` shell commands. No extra Android app or accessibility service is
/// required; when direct invocation lacks permission the helper falls back to
/// `su -c` if a root shell is available.
///
/// All input (including `ax_invoke` / `ax_select` / `ax_set_value`) goes through
/// the shell's foreground `input` command; this backend has no background or
/// accessibility-node action channel, so directed input reports the `system`
/// route rather than claiming background delivery.
pub struct AndroidBackend {
    probe: Option<Result<(u32, u32), String>>,
    ax_elements: HashMap<String, AndroidAxTarget>,
    packages: Option<Vec<String>>,
    window_title: String,
    home_package: Option<String>,
    pointer: Option<(f64, f64)>,
    /// Per-observation cache of `dumpsys` output (keyed by args), cleared on
    /// every input action, launch and failed foreground parse so state is never
    /// reused across a UI transition.
    dumpsys_cache: HashMap<String, String>,
    /// Per-observation package -> pid cache, cleared with `dumpsys_cache`.
    pid_cache: HashMap<String, i64>,
    /// Optional accessibility companion service (`FUTURE_CUA_ANDROID_SERVICE`).
    service: Option<AndroidServiceClient>,
    /// Cached service probe: `None` retries on the next operation,
    /// `Some(true)` uses the native service until an operation fails.
    service_reachable: Option<bool>,
    /// Last rotation reported by the companion service, used to invalidate
    /// cached dimensions/trees when the device rotates (180° keeps the same
    /// screen size, so dimensions alone cannot detect it).
    service_rotation: Option<i32>,
    /// Shared-protocol request context set by the app scheduler and forwarded
    /// to the Android companion service so node caches stay session-scoped.
    request_session_id: String,
    request_request_id: Option<String>,
    /// Epoch advertised by the running Android accessibility service. Passed
    /// back on every call so a restarted service reports `stale_epoch`.
    service_epoch: Option<String>,
}

#[derive(Debug, Clone)]
struct AndroidAxTarget {
    center_x: i64,
    center_y: i64,
    role: String,
    /// Node id in the companion service's latest tree, when the tree came from
    /// the native accessibility service. `None` for the shell/uiautomator path.
    service_id: Option<String>,
}

impl Default for AndroidBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AndroidBackend {
    pub fn new() -> Self {
        Self {
            probe: None,
            ax_elements: HashMap::new(),
            packages: None,
            window_title: String::new(),
            home_package: None,
            pointer: None,
            dumpsys_cache: HashMap::new(),
            pid_cache: HashMap::new(),
            // On-device helpers can reach the optional accessibility companion
            // on loopback without any environment setup. When it is not
            // running the bounded ping fails once and we stay on the shell
            // (screencap/uiautomator/input) route.
            service: Some(AndroidServiceClient::new(
                AndroidServiceEndpoint::from_env().unwrap_or_else(|| {
                    AndroidServiceEndpoint::new("127.0.0.1", ANDROID_SERVICE_DEFAULT_PORT)
                }),
            )),
            service_reachable: None,
            service_rotation: None,
            request_session_id: String::new(),
            request_request_id: None,
            service_epoch: None,
        }
    }

    /// Returns a ready service client: probes once with a bounded ping and
    /// selects the native route only when configured and reachable. Any later
    /// operation error resets the probe so the next call can retry or fall
    /// back to the shell path.
    fn service_client(&mut self) -> Option<AndroidServiceClient> {
        let client = self.service.clone()?;
        match self.service_reachable {
            Some(true) => Some(client.with_context(
                &self.request_session_id,
                self.request_request_id.as_deref(),
                self.service_epoch.as_deref(),
            )),
            Some(false) => None,
            None => {
                let endpoint = client.endpoint().address();
                let ping = client.ping();
                if let Ok(value) = &ping {
                    self.service_epoch = value
                        .get("helperEpoch")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                let reachable = ping.is_ok();
                let route = select_android_route(Some(&endpoint), reachable);
                let active = route == AndroidRoute::NativeService;
                // Cache both outcomes so a missing companion does not add a
                // connect timeout to every shell observation.
                self.service_reachable = Some(active);
                active.then(|| {
                    client.with_context(
                        &self.request_session_id,
                        self.request_request_id.as_deref(),
                        self.service_epoch.as_deref(),
                    )
                })
            }
        }
    }

    fn invalidate_observation_cache(&mut self) {
        self.dumpsys_cache.clear();
        self.pid_cache.clear();
    }

    /// Any service error drops the cached route and all observation/tree state
    /// so a stale node map or cached dumpsys/frontmost data is never reused
    /// after a failed call.
    fn invalidate_after_service_error(&mut self) {
        self.service_reachable = None;
        self.service_epoch = None;
        self.invalidate_observation_cache();
        self.ax_elements.clear();
    }

    /// Records the current screen size, invalidating per-observation state and
    /// the AX target map when the size changed (rotation or split-screen
    /// resize) so stale coordinates are not reused.
    fn note_capture_size(&mut self, width: u32, height: u32) {
        let changed = matches!(
            &self.probe,
            Some(Ok((old_w, old_h))) if *old_w != width || *old_h != height
        );
        if changed {
            self.invalidate_observation_cache();
            self.ax_elements.clear();
        }
        self.probe = Some(Ok((width, height)));
    }

    /// Records rotation/dimensions reported by the service, invalidating state
    /// when either changed.
    fn note_service_state(&mut self, rotation: Option<i32>, dimensions: Option<(u32, u32)>) {
        let mut changed = false;
        if let Some(rotation) = rotation {
            if self
                .service_rotation
                .is_some_and(|previous| previous != rotation)
            {
                changed = true;
            }
            self.service_rotation = Some(rotation);
        }
        if let Some((width, height)) = dimensions {
            if matches!(
                &self.probe,
                Some(Ok((old_w, old_h))) if *old_w != width || *old_h != height
            ) {
                changed = true;
            }
            self.probe = Some(Ok((width, height)));
        }
        if changed {
            self.invalidate_observation_cache();
            self.ax_elements.clear();
        }
    }

    fn cached_dumpsys(&mut self, args: &[&str]) -> Result<String, HelperError> {
        let key = args.join(" ");
        if let Some(text) = self.dumpsys_cache.get(&key) {
            if !text.trim().is_empty() {
                return Ok(text.clone());
            }
        }
        let output = run_android_command("dumpsys", args)?;
        let text = String::from_utf8_lossy(&output.stdout).to_string();
        if !text.trim().is_empty() {
            self.dumpsys_cache.insert(key, text.clone());
        }
        Ok(text)
    }

    fn pid_for_package(&mut self, package: &str) -> i64 {
        let package = package.trim();
        if package.is_empty() {
            return 0;
        }
        if let Some(pid) = self.pid_cache.get(package).copied() {
            if pid > 0 {
                return pid;
            }
        }
        let pid = pid_of_package(package);
        if pid > 0 {
            self.pid_cache.insert(package.to_string(), pid);
        }
        pid
    }

    fn fresh_active_package(&mut self) -> String {
        self.dumpsys_cache.remove("window");
        self.dumpsys_cache.remove("activity activities");
        self.active_package()
    }

    fn probe_display(&mut self) -> Result<(u32, u32), HelperError> {
        if let Some(cached) = &self.probe {
            return cached
                .clone()
                .map_err(|e| HelperError::new("permission_denied", e));
        }
        let result = self.probe_display_uncached();
        self.probe = Some(result.clone());
        result.map_err(|e| {
            HelperError::new(
                "permission_denied",
                format!(
                    "Android screen capture is not permitted for this process ({e}). Run the helper as the shell user (adb shell), grant root/su access, or run from a rooted shell."
                ),
            )
        })
    }

    fn probe_display_uncached(&self) -> Result<(u32, u32), String> {
        let raw_error = match self.screencap_raw() {
            Ok(bytes) => match parse_raw_screencap_header(&bytes) {
                Ok(header) => return Ok((header.width, header.height)),
                Err(error) => error,
            },
            Err(error) => error,
        };
        self.screencap_png()
            .and_then(|bytes| {
                let image = image::load_from_memory(&bytes)
                    .map_err(|e| format!("could not decode screencap PNG: {e}"))?;
                Ok((image.width(), image.height()))
            })
            .map_err(|png_error| format!("{raw_error}; PNG fallback: {png_error}"))
    }

    fn screencap_raw(&self) -> Result<Vec<u8>, String> {
        let out = run_android_command("screencap", &[]).map_err(|e| e.to_string())?;
        if out.stdout.is_empty() {
            return Err("raw screencap returned no data".into());
        }
        Ok(out.stdout)
    }

    fn screencap_png(&self) -> Result<Vec<u8>, String> {
        let out = run_android_command("screencap", &["-p"]).map_err(|e| e.to_string())?;
        if out.stdout.is_empty() {
            return Err("screencap returned no image data".into());
        }
        Ok(out.stdout)
    }

    /// Raw `screencap` (width/height/format header + RGBA pixels) avoids the
    /// PNG encode on the device and decode/re-encode in the helper. Falls back
    /// to `screencap -p` when the raw header or pixel format is unexpected.
    fn capture_rgba(&self) -> Result<image::RgbaImage, String> {
        let raw_error = match self.screencap_raw() {
            Ok(bytes) => match decode_raw_screencap(&bytes) {
                Ok(image) => return Ok(image),
                Err(error) => error,
            },
            Err(error) => error,
        };
        let bytes = self
            .screencap_png()
            .map_err(|png_error| format!("{raw_error}; PNG fallback: {png_error}"))?;
        image::load_from_memory(&bytes)
            .map(|image| image.to_rgba8())
            .map_err(|e| format!("decode screencap PNG: {e}"))
    }

    /// Preferred capture path: the companion service's
    /// `AccessibilityService.takeScreenshot` (API 30+) avoids spawning a
    /// `screencap` shell process per screenshot. Returns `Err` so the caller
    /// falls back to `screencap` without an error reaching the user.
    fn capture_service_rgba(&mut self) -> Result<image::RgbaImage, String> {
        let client = self
            .service_client()
            .ok_or_else(|| "companion service is not configured or reachable".to_string())?;
        let shot = match client.screenshot() {
            Ok(shot) => shot,
            Err(error) => {
                self.invalidate_after_service_error();
                return Err(error);
            }
        };
        let decoded = image::load_from_memory(&shot.png)
            .map_err(|error| format!("decode service screenshot PNG: {error}"))?;
        if decoded.width() != shot.width || decoded.height() != shot.height {
            let message = format!(
                "service screenshot dimensions {}x{} do not match decoded PNG {}x{}",
                shot.width,
                shot.height,
                decoded.width(),
                decoded.height()
            );
            self.invalidate_after_service_error();
            return Err(message);
        }
        let image = decoded.to_rgba8();
        self.note_service_state(shot.rotation, Some((image.width(), image.height())));
        Ok(image)
    }

    fn screen_size(&mut self) -> (f64, f64) {
        match self.probe_display() {
            Ok((w, h)) => (w as f64, h as f64),
            Err(_) => (1080.0, 2400.0),
        }
    }
}

impl Backend for AndroidBackend {
    fn set_request_context(&mut self, session_id: Option<&str>, request_id: Option<&str>) {
        self.request_session_id = session_id.map(str::trim).unwrap_or("").to_string();
        self.request_request_id = request_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
    }

    fn platform(&self) -> &'static str {
        "android"
    }

    /// Android "directed" input is still the shell's foreground `input`
    /// command, so receipts must report the system route, not background.
    fn directed_input_route(&self) -> &'static str {
        "system"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        if let Some(client) = self.service_client() {
            match client.status() {
                Ok(service_status) => {
                    let width = service_status.screen_width.max(0) as u32;
                    let height = service_status.screen_height.max(0) as u32;
                    self.note_service_state(service_status.rotation, Some((width, height)));
                    return Ok(StatusInfo {
                        permissions: Permissions {
                            screen_recording: true,
                            accessibility: true,
                            secure_input: false,
                        },
                        screen_width: width as i32,
                        screen_height: height as i32,
                    });
                }
                Err(_) => self.invalidate_after_service_error(),
            }
        }
        // Probe fresh on the shell path so rotation/split-screen resizes are
        // observed instead of returning a stale cached display size.
        let (w, h) = match self.probe_display_uncached() {
            Ok(dims) => {
                self.note_capture_size(dims.0, dims.1);
                dims
            }
            Err(error) => {
                self.probe = Some(Err(error.clone()));
                return Err(HelperError::new(
                    "permission_denied",
                    format!(
                        "Android screen capture is not permitted for this process ({error}). Run the helper as the shell user (adb shell), grant root/su access, or run from a rooted shell."
                    ),
                ));
            }
        };
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: w as i32,
            screen_height: h as i32,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        if let Some(client) = self.service_client() {
            match client.frontmost() {
                Ok(front) => {
                    let package = front
                        .app
                        .get("app")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let mut app = front.app;
                    let pid = app.get("pid").and_then(Value::as_i64).unwrap_or(0);
                    if pid <= 0 {
                        let resolved = self.pid_for_package(&package);
                        app["pid"] = json!(resolved);
                    }
                    self.window_title = front.window_title;
                    self.note_service_state(front.rotation, None);
                    return Ok(app);
                }
                Err(_) => self.invalidate_after_service_error(),
            }
        }
        let mut component = None;
        let mut package = String::new();
        for attempt in 0..5 {
            let text = self
                .cached_dumpsys(&["window"])
                .or_else(|_| self.cached_dumpsys(&["activity", "activities"]))
                .map_err(|e| HelperError::new("frontmost_failed", e.to_string()))?;
            component = parse_active_component(&text);
            package = component
                .as_ref()
                .map(|(pkg, _)| pkg.clone())
                .or_else(|| parse_active_package(&text))
                .unwrap_or_default();
            if !package.is_empty() {
                break;
            }
            // A transition (or lock screen) may report no package; drop the
            // cached text so the bounded retry issues a fresh dumpsys.
            self.dumpsys_cache.remove("window");
            self.dumpsys_cache.remove("activity activities");
            if attempt < 4 {
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        }
        self.window_title = component
            .as_ref()
            .map(|(_, activity)| activity_simple_name(activity))
            .unwrap_or_default();
        let pid = self.pid_for_package(&package);
        Ok(json!({
            "app": package,
            "bundleId": package,
            "pid": pid,
        }))
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        // Prefer the companion service's system screenshot when configured and
        // available; any error falls back to the shell `screencap` path.
        let image = match self.capture_service_rgba() {
            Ok(image) => image,
            Err(_) => self
                .capture_rgba()
                .map_err(|e| HelperError::new("capture_failed", e))?,
        };
        let width = image.width();
        let height = image.height();
        if width == 0 || height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "screencap returned an empty image",
            ));
        }
        self.note_capture_size(width, height);
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        let xi = x.round().max(0.0) as i64;
        let yi = y.round().max(0.0) as i64;
        match button {
            MouseButton::Right => {
                // Android has no right click; a long press is the closest
                // touchscreen equivalent and opens context menus.
                run_android_command(
                    "input",
                    &[
                        "swipe",
                        &xi.to_string(),
                        &yi.to_string(),
                        &xi.to_string(),
                        &yi.to_string(),
                        "700",
                    ],
                )
                .map_err(cmd_error)?;
            }
            // A touchscreen has no middle button; a tap is the closest
            // equivalent, same as a left click.
            MouseButton::Left | MouseButton::Middle => {
                for i in 0..count.max(1) {
                    if i > 0 {
                        std::thread::sleep(Duration::from_millis(90));
                    }
                    run_android_command("input", &["tap", &xi.to_string(), &yi.to_string()])
                        .map_err(cmd_error)?;
                }
            }
        }
        Ok(())
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        run_android_command(
            "input",
            &[
                "swipe",
                &x1.round().max(0.0).to_string(),
                &y1.round().max(0.0).to_string(),
                &x2.round().max(0.0).to_string(),
                &y2.round().max(0.0).to_string(),
                "300",
            ],
        )
        .map_err(cmd_error)?;
        Ok(())
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        let (w, h) = self.screen_size();
        let (cx, cy) = point.unwrap_or((w / 2.0, h / 2.0));
        if dy != 0 {
            // Positive dy scrolls up: the finger drags downwards so content
            // moves down.
            let dist = (dy.abs() as f64).clamp(120.0, h * 0.6);
            let (start_y, end_y) = if dy > 0 {
                ((cy - dist / 2.0).max(1.0), (cy + dist / 2.0).min(h - 1.0))
            } else {
                ((cy + dist / 2.0).min(h - 1.0), (cy - dist / 2.0).max(1.0))
            };
            let cx_s = cx.round().max(0.0).to_string();
            let sx = cx.round().max(0.0).to_string();
            run_android_command(
                "input",
                &[
                    "swipe",
                    &sx,
                    &start_y.round().to_string(),
                    &cx_s,
                    &end_y.round().to_string(),
                    "250",
                ],
            )
            .map_err(cmd_error)?;
        }
        if dx != 0 {
            let dist = (dx.abs() as f64).clamp(120.0, w * 0.6);
            let (start_x, end_x) = if dx > 0 {
                // Positive dx scrolls right: finger moves left so content moves left.
                ((cx + dist / 2.0).min(w - 1.0), (cx - dist / 2.0).max(1.0))
            } else {
                ((cx - dist / 2.0).max(1.0), (cx + dist / 2.0).min(w - 1.0))
            };
            let cy_s = cy.round().max(0.0).to_string();
            run_android_command(
                "input",
                &[
                    "swipe",
                    &start_x.round().to_string(),
                    &cy_s,
                    &end_x.round().to_string(),
                    &cy_s,
                    "250",
                ],
            )
            .map_err(cmd_error)?;
        }
        Ok(())
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        let selector = app.trim();
        if !selector.is_empty() {
            self.ensure_android_app(selector)?;
        }
        let full = self.capture()?;
        let active = self
            .frontmost()
            .ok()
            .and_then(|v| v.get("app").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        let target = if !selector.is_empty()
            && selector.contains('.')
            && !active.eq_ignore_ascii_case(selector)
            && !active
                .to_ascii_lowercase()
                .contains(&selector.to_ascii_lowercase())
        {
            selector.to_string()
        } else {
            active.clone()
        };
        let dump = self
            .cached_dumpsys(&["window", "windows"])
            .or_else(|_| self.cached_dumpsys(&["window"]))
            .ok();
        let Some(frame) = dump
            .as_deref()
            .and_then(|text| parse_active_window_frame(text, &target))
        else {
            return Ok(full);
        };
        let img_w = full.image.width() as i32;
        let img_h = full.image.height() as i32;
        let x = frame.0.clamp(0, img_w.saturating_sub(1));
        let y = frame.1.clamp(0, img_h.saturating_sub(1));
        let w = (frame.2 - frame.0).min(img_w - x).max(1) as u32;
        let h = (frame.3 - frame.1).min(img_h - y).max(1) as u32;
        let cropped = crop_imm(&full.image, x as u32, y as u32, w, h).to_image();
        Ok(CapturedFrame {
            image: cropped,
            bounds: ScreenBounds {
                x: x as f64,
                y: y as f64,
                width: w as f64,
                height: h as f64,
            },
        })
    }

    fn click_directed(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        if let Some(sel) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(sel)?;
        }
        self.click(x, y, button, count)?;
        Ok(true)
    }

    fn drag_directed(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        if let Some(sel) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(sel)?;
        }
        self.drag(x1, y1, x2, y2)?;
        Ok(true)
    }

    fn scroll_directed(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        if let Some(sel) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(sel)?;
        }
        self.scroll(point, dy, dx)?;
        Ok(true)
    }

    fn type_directed(&mut self, text: &str, app: Option<&str>) -> Result<bool, HelperError> {
        if let Some(sel) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(sel)?;
        }
        self.type_text(text)?;
        Ok(true)
    }

    fn key_directed(&mut self, combo: &str, app: Option<&str>) -> Result<bool, HelperError> {
        if let Some(sel) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(sel)?;
        }
        self.key(combo)?;
        Ok(true)
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        if text.is_empty() {
            return Ok(());
        }
        if text.is_ascii() {
            return type_android_ascii(text);
        }
        if self.type_via_adb_keyboard(text)? {
            return Ok(());
        }
        if try_android_clipboard_paste(text) {
            return Ok(());
        }
        type_android_ascii(text).map_err(|error| {
            HelperError::new(
                "unicode_input_unavailable",
                format!(
                    "Android Unicode input failed on `input text`; install and enable ADBKeyboard (com.android.adbkeyboard/.AdbIME) for reliable non-ASCII text: {}",
                    error.message
                ),
            )
        })
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        let codes = parse_android_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        if codes.len() == 1 {
            run_android_command("input", &["keyevent", &codes[0]]).map_err(cmd_error)?;
        } else {
            let args: Vec<&str> = std::iter::once("keycombination")
                .chain(codes.iter().map(String::as_str))
                .collect();
            run_android_command("input", &args).map_err(cmd_error)?;
        }
        Ok(())
    }

    fn ax_available(&self) -> bool {
        true
    }

    fn ax_tree(
        &mut self,
        app: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        let target_package = if let Some(selector) = app.map(str::trim).filter(|s| !s.is_empty()) {
            let package = self.resolve_android_package(selector)?;
            self.ensure_android_app(&package)?;
            Some(package)
        } else {
            None
        };
        if let Some(client) = self.service_client() {
            let mut retried_target = false;
            loop {
                match client.tree(max_elements, max_depth) {
                    Ok(parsed) => {
                        let package = parsed
                            .tree
                            .app
                            .get("app")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let mismatched = target_package.as_deref().is_some_and(|target| {
                            !package.is_empty() && !app_matches_selector(&package, target)
                        });
                        if mismatched && !retried_target {
                            retried_target = true;
                            if let Some(target) = target_package.as_deref() {
                                let _ = self.ensure_android_app(target);
                            }
                            std::thread::sleep(Duration::from_millis(120));
                            continue;
                        }
                        let mut targets = HashMap::new();
                        for (id, target) in parsed.targets {
                            targets.insert(
                                id,
                                AndroidAxTarget {
                                    center_x: target.center_x,
                                    center_y: target.center_y,
                                    role: target.role,
                                    service_id: Some(target.service_id),
                                },
                            );
                        }
                        self.ax_elements = targets;
                        let mut tree = parsed.tree;
                        // The service's ActivityManager only reliably reports its
                        // own process on recent Android releases; resolve the
                        // foreground package's pid with the shell helper when the
                        // service returned 0 so tree metadata matches frontmost().
                        let package = tree
                            .app
                            .get("app")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let pid = tree.app.get("pid").and_then(Value::as_i64).unwrap_or(0);
                        if pid <= 0 && !package.is_empty() {
                            let resolved = self.pid_for_package(&package);
                            tree.app["pid"] = json!(resolved);
                        }
                        return Ok(tree);
                    }
                    Err(_) => {
                        self.invalidate_after_service_error();
                        break;
                    }
                }
            }
        }
        // Dump first: uiautomator waits for the UI to settle after input/navigation, so
        // asking for the foreground app afterwards avoids empty transition metadata.
        // Keep one retry when the requested app was not actually in front (the
        // phone can briefly return to launcher/FutureOS under concurrent use), and
        // never surface a stale/other-package hierarchy as the requested app.
        let mut dump_error: Option<HelperError> = None;
        let mut dump_retried = false;
        let (xml, app_info, tree_window_title) = loop {
            let xml = match self.dump_ui_xml() {
                Ok(xml) => xml,
                Err(error) => {
                    if !dump_retried {
                        dump_retried = true;
                        dump_error = Some(error);
                        if let Some(target) = target_package.as_deref() {
                            let _ = self.ensure_android_app(target);
                        }
                        std::thread::sleep(Duration::from_millis(150));
                        continue;
                    }
                    return Err(dump_error.take().unwrap_or(error));
                }
            };
            let front_info = self
                .frontmost()
                .unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0}));
            let front_package = front_info
                .get("app")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let xml_package = package_from_ui_xml(&xml);
            let tree_package = if xml_package.is_empty() {
                front_package.clone()
            } else {
                xml_package
            };
            let mismatched = target_package.as_deref().is_some_and(|target| {
                !tree_package.is_empty() && !app_matches_selector(&tree_package, target)
            });
            if mismatched && !dump_retried {
                dump_retried = true;
                dump_error = Some(HelperError::new(
                    "ax_unavailable",
                    format!(
                        "uiautomator hierarchy package {tree_package} did not match requested app {}",
                        target_package.as_deref().unwrap_or("")
                    ),
                ));
                if let Some(target) = target_package.as_deref() {
                    let _ = self.ensure_android_app(target);
                }
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            let (app_info, tree_window_title) = if tree_package == front_package {
                (front_info, self.window_title.clone())
            } else {
                let pid = self.pid_for_package(&tree_package);
                (
                    json!({"app": tree_package, "bundleId": tree_package, "pid": pid}),
                    String::new(),
                )
            };
            break (xml, app_info, tree_window_title);
        };
        let mut nodes = Vec::new();
        let mut targets = HashMap::new();
        let mut next_id = 0usize;
        let mut visited = 0usize;
        let mut element_count = 0usize;
        let mut truncated = false;
        let mut stack: Vec<usize> = Vec::new();
        let mut reader = Reader::from_str(&xml);
        reader.config_mut().trim_text(false);
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) if e.name().as_ref() == b"node" => {
                    let depth = *stack.last().unwrap_or(&0);
                    visited += 1;
                    if visited > max_elements {
                        truncated = true;
                        break;
                    }
                    let mut node = parse_android_node(&e, depth);
                    let printed = node.depth <= max_depth && !node.transparent();
                    if node.depth > max_depth {
                        truncated = true;
                    }
                    if printed {
                        element_count += 1;
                        if let Some((cx, cy)) = node.center {
                            if node.actionable && node.node.id.is_none() {
                                let id = next_id.to_string();
                                next_id += 1;
                                let role = node.node.role.clone();
                                targets.insert(
                                    id.clone(),
                                    AndroidAxTarget {
                                        center_x: cx,
                                        center_y: cy,
                                        role,
                                        service_id: None,
                                    },
                                );
                                node.node.id = Some(id);
                            }
                        }
                        nodes.push(node.node);
                    }
                    stack.push(depth + usize::from(printed));
                }
                Ok(Event::Empty(e)) if e.name().as_ref() == b"node" => {
                    let depth = *stack.last().unwrap_or(&0);
                    visited += 1;
                    if visited > max_elements {
                        truncated = true;
                        break;
                    }
                    let mut node = parse_android_node(&e, depth);
                    let printed = node.depth <= max_depth && !node.transparent();
                    if node.depth > max_depth {
                        truncated = true;
                    }
                    if printed {
                        element_count += 1;
                        if let Some((cx, cy)) = node.center {
                            if node.actionable && node.node.id.is_none() {
                                let id = next_id.to_string();
                                next_id += 1;
                                let role = node.node.role.clone();
                                targets.insert(
                                    id.clone(),
                                    AndroidAxTarget {
                                        center_x: cx,
                                        center_y: cy,
                                        role,
                                        service_id: None,
                                    },
                                );
                                node.node.id = Some(id);
                            }
                        }
                        nodes.push(node.node);
                    }
                }
                Ok(Event::End(e)) if e.name().as_ref() == b"node" => {
                    stack.pop();
                }
                Ok(Event::Eof) => break,
                Err(error) => {
                    return Err(HelperError::new(
                        "ax_unavailable",
                        format!("could not parse uiautomator XML: {error}"),
                    ))
                }
                _ => {}
            }
        }
        self.ax_elements = targets;
        let lines = nodes.iter().map(ax_line).collect();
        let actionable_count = self.ax_elements.len();
        Ok(AxTree {
            app: app_info,
            window_title: tree_window_title,
            lines,
            element_count,
            actionable_count,
            truncated,
        })
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        let target = self.android_ax_target(id)?;
        if let Some(service_id) = target.service_id.clone() {
            if let Some(client) = self.service_client() {
                match client.invoke(&service_id) {
                    Ok(message) => {
                        self.invalidate_observation_cache();
                        self.ax_elements.clear();
                        return Ok(format!("{} [{}] {}", target.role, id, message));
                    }
                    Err(error)
                        if crate::backend::android_service::action_outcome_unknown(&error) =>
                    {
                        self.invalidate_after_service_error();
                        return Err(HelperError::new("action_outcome_unknown", error));
                    }
                    Err(_) => self.invalidate_after_service_error(),
                }
            }
        }
        self.invalidate_observation_cache();
        // uiautomator only gives us node bounds; there is no accessibility
        // node action, so activation is a foreground `input tap` at its center.
        run_android_command(
            "input",
            &[
                "tap",
                &target.center_x.to_string(),
                &target.center_y.to_string(),
            ],
        )
        .map_err(cmd_error)?;
        Ok(format!("{} [{}] with foreground tap", target.role, id))
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        let target = self.android_ax_target(id)?;
        if let Some(service_id) = target.service_id.clone() {
            if let Some(client) = self.service_client() {
                match client.select(&service_id) {
                    Ok(message) => {
                        self.invalidate_observation_cache();
                        self.ax_elements.clear();
                        return Ok(format!("{} [{}] {}", target.role, id, message));
                    }
                    Err(error)
                        if crate::backend::android_service::action_outcome_unknown(&error) =>
                    {
                        self.invalidate_after_service_error();
                        return Err(HelperError::new("action_outcome_unknown", error));
                    }
                    Err(_) => self.invalidate_after_service_error(),
                }
            }
        }
        self.invalidate_observation_cache();
        // Selection is also a foreground `input tap` at the node center, not a
        // background accessibility selection.
        run_android_command(
            "input",
            &[
                "tap",
                &target.center_x.to_string(),
                &target.center_y.to_string(),
            ],
        )
        .map_err(cmd_error)?;
        Ok(format!("{} [{}] with foreground tap", target.role, id))
    }

    fn ax_perform_action(
        &mut self,
        id: &str,
        action: &str,
        _argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        if matches!(
            action.trim().to_ascii_lowercase().as_str(),
            "tap" | "click" | "invoke"
        ) {
            self.ax_invoke(id)
        } else {
            Err(HelperError::new(
                "unsupported_action",
                format!(
                    "Android UI automation only supports tap (foreground input); got `{action}`"
                ),
            ))
        }
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        self.android_ax_target(id)?;
        Ok(vec!["tap".to_string()])
    }

    fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
        let target = self.android_ax_target(id)?;
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if let Some(service_id) = target.service_id.clone() {
            if let Some(client) = self.service_client() {
                match client.set_value(&service_id, &text) {
                    Ok(message) => {
                        self.invalidate_observation_cache();
                        self.ax_elements.clear();
                        return Ok(format!("{} [{}] {}", target.role, id, message));
                    }
                    Err(error)
                        if crate::backend::android_service::action_outcome_unknown(&error) =>
                    {
                        self.invalidate_after_service_error();
                        return Err(HelperError::new("action_outcome_unknown", error));
                    }
                    Err(_) => self.invalidate_after_service_error(),
                }
            }
        }
        self.invalidate_observation_cache();
        run_android_command(
            "input",
            &[
                "tap",
                &target.center_x.to_string(),
                &target.center_y.to_string(),
            ],
        )
        .map_err(cmd_error)?;
        std::thread::sleep(Duration::from_millis(120));
        // Capture the field's pre-clear text so the post-clear hierarchy can
        // distinguish an emptied field (which may surface its hint as the
        // uiautomator `text` attribute) from a residual old value.
        let pre_xml = self.dump_ui_xml().map_err(|error| {
            HelperError::new(
                "set_value_failed",
                format!(
                    "Could not read Android text field before clearing; refusing to type: {}",
                    error.message
                ),
            )
        })?;
        let previous = focused_editable_field(&pre_xml)
            .map(|(field_text, _)| field_text)
            .ok_or_else(|| {
                HelperError::new(
                    "set_value_failed",
                    "Could not locate the focused editable field before clearing; refusing to type",
                )
            })?;
        // Clearing must be confirmed before typing: an unverified select-all
        // or delete could leave the old text in place and append to it.
        run_android_command(
            "input",
            &["keycombination", "KEYCODE_CTRL_LEFT", "KEYCODE_A"],
        )
        .map_err(|error| {
            HelperError::new(
                "set_value_failed",
                format!(
                    "Could not select all text in Android control before replacing it: {}",
                    error.message
                ),
            )
        })?;
        run_android_command("input", &["keyevent", "KEYCODE_DEL"]).map_err(|error| {
            HelperError::new(
                "set_value_failed",
                format!(
                    "Could not clear selected text in Android control; refusing to type into uncleared text: {}",
                    error.message
                ),
            )
        })?;
        // Extra move-to-end + delete: if select-all silently missed, a real
        // value shrinks here while an empty field's hint stays unchanged.
        let _ = run_android_command("input", &["keyevent", "KEYCODE_MOVE_END"]);
        let _ = run_android_command("input", &["keyevent", "KEYCODE_DEL"]);
        std::thread::sleep(Duration::from_millis(80));
        let cleared_xml = self.dump_ui_xml().map_err(|error| {
            HelperError::new(
                "set_value_failed",
                format!(
                    "Could not verify Android text field was cleared; refusing to type: {}",
                    error.message
                ),
            )
        })?;
        let cleared = focused_editable_field(&cleared_xml)
            .map(|(field_text, _)| field_text)
            .ok_or_else(|| {
                HelperError::new(
                    "set_value_failed",
                    "Could not locate the focused editable field after clearing; refusing to type into unconfirmed text",
                )
            })?;
        if !android_field_cleared(&previous, &cleared) {
            return Err(HelperError::new(
                "set_value_failed",
                format!(
                    "Android text field still contains {cleared:?} after select-all + delete (previous {previous:?}); refusing to append/type"
                ),
            ));
        }
        if !text.is_empty() {
            self.type_text(&text)?;
            std::thread::sleep(Duration::from_millis(120));
            let after_xml = self.dump_ui_xml().map_err(|error| {
                HelperError::new(
                    "set_value_failed",
                    format!(
                        "Could not verify written text on Android control: {}",
                        error.message
                    ),
                )
            })?;
            let (actual, password) = focused_editable_field(&after_xml).ok_or_else(|| {
                HelperError::new(
                    "set_value_failed",
                    "Could not locate the focused editable field after typing to verify the written text",
                )
            })?;
            let matches = actual == text
                || (password && !text.is_empty() && actual.chars().count() == text.chars().count());
            if !matches {
                return Err(HelperError::new(
                    "set_value_failed",
                    format!(
                        "Android text field verification failed after typing: expected {text:?}, got {actual:?}"
                    ),
                ));
            }
        }
        Ok(format!("{} [{}] with foreground tap", target.role, id))
    }

    fn list_apps(&mut self) -> Result<Value, HelperError> {
        let front = self.frontmost()?;
        let front_package = front
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let front_pid = front.get("pid").and_then(Value::as_i64).unwrap_or(0);
        let mut packages: BTreeMap<String, i64> = BTreeMap::new();
        for window in self.window_entries() {
            if !window.package.is_empty() {
                packages.entry(window.package).or_insert(0);
            }
        }
        if !front_package.is_empty() {
            packages.insert(front_package.clone(), front_pid);
        }
        let mut entries: Vec<(String, i64)> = packages
            .into_iter()
            .map(|(package, pid)| {
                let pid = if pid > 0 {
                    pid
                } else {
                    self.pid_for_package(&package)
                };
                (package, pid)
            })
            .collect();
        entries.sort_by(|(left, _), (right, _)| {
            let lf = *left == front_package;
            let rf = *right == front_package;
            rf.cmp(&lf).then_with(|| left.cmp(right))
        });
        Ok(Value::Array(
            entries
                .into_iter()
                .map(|(package, pid)| android_app_entry(&package, pid, true))
                .collect(),
        ))
    }

    fn find_apps(&mut self, query: &str) -> Result<Value, HelperError> {
        let query_raw = query.trim().to_lowercase();
        let query_alnum = selector_alnum(query);
        let front = self.frontmost().unwrap_or_else(|_| json!({}));
        let front_package = front
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let front_pid = front.get("pid").and_then(Value::as_i64).unwrap_or(0);
        let mut packages = self.installed_packages();
        if query_raw.is_empty() && query_alnum.is_empty() {
            let mut running: Vec<String> = self
                .window_entries()
                .into_iter()
                .map(|window| window.package)
                .filter(|package| !package.is_empty())
                .collect();
            running.push(front_package.clone());
            packages.extend(running);
            packages.sort();
            packages.dedup();
        } else {
            packages.retain(|package| {
                let lower = package.to_lowercase();
                lower.contains(&query_raw)
                    || (!query_alnum.is_empty() && selector_alnum(package).contains(&query_alnum))
            });
        }
        packages.sort_by(|left, right| {
            let lf = *left == front_package;
            let rf = *right == front_package;
            rf.cmp(&lf)
                .then_with(|| left.len().cmp(&right.len()))
                .then_with(|| left.cmp(right))
        });
        packages.truncate(200);
        Ok(Value::Array(
            packages
                .into_iter()
                .map(|package| {
                    let pid = if package == front_package {
                        front_pid
                    } else {
                        self.pid_for_package(&package)
                    };
                    android_app_entry(&package, pid, pid > 0 || package == front_package)
                })
                .collect(),
        ))
    }

    fn list_windows(&mut self, app: Option<&str>) -> Result<Value, HelperError> {
        let selector = app.map(str::trim).filter(|value| !value.is_empty());
        let active_package = self.active_package();
        let (screen_width, screen_height) = self.screen_size();
        let mut windows = Vec::new();
        for (index, entry) in self.window_entries().into_iter().enumerate() {
            if let Some(selector) = selector {
                if !app_matches_selector(&entry.package, selector)
                    && !app_matches_selector(&entry.activity, selector)
                {
                    continue;
                }
            }
            let frame = entry.frame;
            let width = (frame.2 - frame.0).max(0);
            let height = (frame.3 - frame.1).max(0);
            let title = activity_simple_name(&entry.activity);
            windows.push(json!({
                "windowId": if entry.id.is_empty() {
                    format!("android-{}", index + 1)
                } else {
                    entry.id
                },
                "appName": entry.package,
                "app": entry.package,
                "bundleId": entry.package,
                "pid": self.pid_for_package(&entry.package),
                "title": title,
                "bounds": {
                    "x": frame.0,
                    "y": frame.1,
                    "width": width,
                    "height": height,
                },
                "isOnScreen": width > 0 && height > 0,
                "onCurrentSpace": true,
                "isActive": entry.package == active_package,
            }));
        }
        if windows.is_empty()
            && !active_package.is_empty()
            && selector.is_none_or(|selector| {
                app_matches_selector(&active_package, selector)
                    || app_matches_selector(selector, &active_package)
            })
        {
            let pid = self.pid_for_package(&active_package);
            windows.push(json!({
                "windowId": "android-current",
                "appName": active_package,
                "app": active_package,
                "bundleId": active_package,
                "pid": pid,
                "title": if self.window_title.is_empty() {
                    active_package.clone()
                } else {
                    self.window_title.clone()
                },
                "bounds": {
                    "x": 0,
                    "y": 0,
                    "width": screen_width as i64,
                    "height": screen_height as i64,
                },
                "isOnScreen": true,
                "onCurrentSpace": true,
                "isActive": true,
            }));
        }
        Ok(Value::Array(windows))
    }

    fn activate_app(&mut self, app: &str) -> Result<Value, HelperError> {
        let package = self.resolve_android_package(app)?;
        if !app_matches_selector(&self.active_package(), &package) {
            self.launch_android_package(&package)?;
        }
        let info = self.frontmost()?;
        if info
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            let pid = self.pid_for_package(&package);
            return Ok(json!({"app": package, "bundleId": package, "pid": pid}));
        }
        Ok(info)
    }

    fn launch_app(&mut self, app: &str) -> Result<Value, HelperError> {
        let package = self.resolve_android_package(app)?;
        self.launch_android_package(&package)?;
        let info = self.frontmost()?;
        if info
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            let pid = self.pid_for_package(&package);
            return Ok(json!({"app": package, "bundleId": package, "pid": pid}));
        }
        Ok(info)
    }

    fn show_window(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<Value, HelperError> {
        if let Some(selector) = app.map(str::trim).filter(|value| !value.is_empty()) {
            self.ensure_android_app(selector)?;
        }
        let info = self.frontmost()?;
        let package = info
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let windows = self.list_windows(if package.is_empty() {
            None
        } else {
            Some(package.as_str())
        })?;
        if let Some(window) = windows.as_array().and_then(|entries| entries.first()) {
            let mut payload = json!({
                "shown": true,
                "app": info,
                "windowId": window.get("windowId").cloned().unwrap_or(Value::Null),
                "windowTitle": window.get("title").cloned().unwrap_or(Value::Null),
            });
            if let Some(requested) = window_id {
                payload["windowId"] = json!(requested);
            }
            return Ok(payload);
        }
        Ok(json!({"shown": true, "app": info}))
    }

    fn mouse_move(&mut self, x: f64, y: f64) -> Result<(), HelperError> {
        self.pointer = Some((x, y));
        Ok(())
    }

    fn toggle_mouse(&mut self, down: bool, _button: MouseButton) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        let (x, y) = self.pointer.ok_or_else(|| {
            HelperError::new(
                "bad_request",
                "Android toggle_mouse needs a prior mouse_move position",
            )
        })?;
        let action = if down { "DOWN" } else { "UP" };
        run_android_command(
            "input",
            &[
                "motionevent",
                action,
                &x.round().to_string(),
                &y.round().to_string(),
            ],
        )
        .map_err(cmd_error)?;
        Ok(())
    }

    fn send_key_event(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
    ) -> Result<(), HelperError> {
        if let Some(selector) = app.map(str::trim).filter(|value| !value.is_empty()) {
            self.ensure_android_app(selector)?;
        }
        let trimmed = key.trim();
        let code = if trimmed.to_ascii_uppercase().starts_with("KEYCODE_") {
            trimmed.to_ascii_uppercase()
        } else {
            android_keycode(&trimmed.to_ascii_lowercase())
                .map(str::to_string)
                .ok_or_else(|| {
                    HelperError::new("bad_request", format!("Unknown Android key: {key}"))
                })?
        };
        if down {
            self.invalidate_observation_cache();
            run_android_command("input", &["keyevent", &code]).map_err(cmd_error)?;
        }
        Ok(())
    }
}

impl AndroidBackend {
    fn android_ax_target(&self, id: &str) -> Result<AndroidAxTarget, HelperError> {
        self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })
    }

    fn installed_packages(&mut self) -> Vec<String> {
        if let Some(packages) = &self.packages {
            return packages.clone();
        }
        let mut list = Vec::new();
        if let Ok(out) = run_android_command("pm", &["list", "packages"]) {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(pkg) = line.trim().strip_prefix("package:") {
                    if !pkg.is_empty() {
                        list.push(pkg.to_string());
                    }
                }
            }
        }
        if list.is_empty() {
            if let Ok(out) = run_android_command("cmd", &["package", "list", "packages"]) {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    if let Some(pkg) = line.trim().strip_prefix("package:") {
                        if !pkg.is_empty() {
                            list.push(pkg.to_string());
                        }
                    }
                }
            }
        }
        list.sort();
        list.dedup();
        self.packages = Some(list.clone());
        list
    }

    fn active_package(&mut self) -> String {
        self.frontmost()
            .ok()
            .and_then(|v| v.get("app").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default()
    }

    fn android_home_package(&mut self) -> Option<String> {
        if let Some(package) = &self.home_package {
            return Some(package.clone());
        }
        let out = run_android_command(
            "cmd",
            &[
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ],
        )
        .or_else(|_| {
            run_android_command(
                "pm",
                &[
                    "resolve-activity",
                    "--brief",
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.HOME",
                ],
            )
        })
        .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let package = parse_resolved_component_package(&text)?;
        self.home_package = Some(package.clone());
        Some(package)
    }

    fn resolve_launch_component(&self, package: &str) -> Option<String> {
        let out = run_android_command(
            "cmd",
            &[
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.LAUNCHER",
                package,
            ],
        )
        .or_else(|_| {
            run_android_command(
                "pm",
                &[
                    "resolve-activity",
                    "--brief",
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.LAUNCHER",
                    package,
                ],
            )
        })
        .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        parse_resolved_component(&text)
    }

    fn launch_android_package(&mut self, package: &str) -> Result<(), HelperError> {
        self.invalidate_observation_cache();
        let current = self.active_package();
        if app_matches_selector(&current, package) {
            return Ok(());
        }
        // Launching changes process state; do not reuse pids read before it.
        self.pid_cache.clear();
        let mut attempts: Vec<String> = Vec::new();
        if self
            .android_home_package()
            .as_deref()
            .is_some_and(|home| home.eq_ignore_ascii_case(package))
        {
            match run_android_command("input", &["keyevent", "KEYCODE_HOME"]) {
                Ok(_) => attempts.push("home key".to_string()),
                Err(error) => attempts.push(format!("home key: {}", error.message)),
            }
            for _ in 0..24 {
                std::thread::sleep(Duration::from_millis(120));
                let now = self.fresh_active_package();
                if app_matches_selector(&now, package) {
                    return Ok(());
                }
            }
        }
        if let Some(component) = self.resolve_launch_component(package) {
            match run_android_command("am", &["start", "-n", &component]) {
                Ok(out) => {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    if !android_launch_output_failed(&text) {
                        attempts.push(format!("am start -n {component}"));
                        for _ in 0..24 {
                            std::thread::sleep(Duration::from_millis(120));
                            let now = self.fresh_active_package();
                            if app_matches_selector(&now, package) {
                                return Ok(());
                            }
                        }
                    } else {
                        attempts.push(format!("am start -n {component}: {}", text.trim()));
                    }
                }
                Err(error) => attempts.push(format!("am start -n {component}: {}", error.message)),
            }
        } else {
            attempts.push("no launcher component resolved".to_string());
        }
        match run_android_command(
            "monkey",
            &["-p", package, "-c", "android.intent.category.LAUNCHER", "1"],
        ) {
            Ok(out) => {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                attempts.push(format!("monkey: {}", text.trim()));
            }
            Err(error) => attempts.push(format!("monkey: {}", error.message)),
        }
        for _ in 0..24 {
            std::thread::sleep(Duration::from_millis(120));
            let now = self.fresh_active_package();
            if app_matches_selector(&now, package) {
                return Ok(());
            }
        }
        let _ = run_android_command(
            "am",
            &[
                "start",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.LAUNCHER",
                "-p",
                package,
            ],
        );
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(120));
            let now = self.fresh_active_package();
            if app_matches_selector(&now, package) {
                return Ok(());
            }
        }
        let active = self.fresh_active_package();
        Err(HelperError::new(
            "app_not_found",
            format!(
                "Could not launch Android app {package}; active package is {active}; attempts: {}",
                attempts.join("; ")
            ),
        ))
    }

    fn window_entries(&mut self) -> Vec<AndroidWindowEntry> {
        let dump = self
            .cached_dumpsys(&["window", "windows"])
            .or_else(|_| self.cached_dumpsys(&["window"]))
            .ok();
        dump.map(|text| parse_android_windows(&text))
            .unwrap_or_default()
    }

    fn resolve_android_package(&mut self, selector: &str) -> Result<String, HelperError> {
        let sel = selector.trim();
        if sel.is_empty() {
            return Err(HelperError::new(
                "bad_request",
                "Empty Android app selector",
            ));
        }
        if sel.contains('.') {
            return Ok(sel.to_string());
        }
        let packages = self.installed_packages();
        if let Some(found) = resolve_package_from_list(sel, &packages) {
            return Ok(found);
        }
        Err(HelperError::new(
            "app_not_found",
            format!("No installed Android package matched app selector: {selector}"),
        ))
    }

    fn current_input_method(&self) -> String {
        run_android_command("settings", &["get", "secure", "default_input_method"])
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default()
    }

    fn type_via_adb_keyboard(&mut self, text: &str) -> Result<bool, HelperError> {
        if !self
            .installed_packages()
            .iter()
            .any(|pkg| pkg == "com.android.adbkeyboard")
        {
            return Ok(false);
        }
        let previous = self.current_input_method();
        let switching = !previous.contains("com.android.adbkeyboard");
        let restore_previous = |previous: &str| {
            if switching && !previous.is_empty() && previous != "null" {
                let _ = run_android_command("ime", &["set", previous]);
            }
        };
        if switching {
            let _ = run_android_command("ime", &["enable", "com.android.adbkeyboard/.AdbIME"]);
            if let Err(error) =
                run_android_command("ime", &["set", "com.android.adbkeyboard/.AdbIME"])
            {
                restore_previous(&previous);
                return Err(error);
            }
            // Some Android 16/OEM builds do not expose `mHaveConnection=true`
            // in `dumpsys input_method`, even after the IME is active. The
            // secure setting is authoritative for which IME is selected, and
            // the broadcast below does not require the old connection flag.
            let mut active = false;
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(100));
                if self
                    .current_input_method()
                    .contains("com.android.adbkeyboard")
                    || adb_keyboard_connected()
                {
                    active = true;
                    break;
                }
            }
            if !active {
                restore_previous(&previous);
                return Ok(false);
            }
            // Give the new input connection a moment to become fully active
            // before the broadcast commits text into the focused field.
            std::thread::sleep(Duration::from_millis(180));
        }
        let broadcast = run_android_command(
            "am",
            &["broadcast", "-a", "ADB_INPUT_TEXT", "--es", "msg", text],
        );
        std::thread::sleep(Duration::from_millis(180));
        restore_previous(&previous);
        let out = broadcast?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(stdout.contains("Broadcast completed"))
    }

    fn ensure_android_app(&mut self, selector: &str) -> Result<(), HelperError> {
        let package = self.resolve_android_package(selector)?;
        let current = self.active_package();
        if app_matches_selector(&current, &package) || app_matches_selector(&current, selector) {
            return Ok(());
        }
        self.launch_android_package(&package)
    }

    fn dump_ui_xml(&self) -> Result<String, HelperError> {
        let path = format!("/data/local/tmp/futureos_ui_{}.xml", std::process::id());
        let mut errors: Vec<String> = Vec::new();
        for (attempt, compressed) in [(1, false), (2, true)] {
            let _ = run_android_command("rm", &["-f", &path]);
            let mut args = vec!["dump"];
            if compressed {
                args.push("--compressed");
            }
            args.push(&path);
            match run_android_command_timeout("uiautomator", &args, Duration::from_millis(4000)) {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let xml = std::fs::read_to_string(&path).unwrap_or_else(|_| {
                        run_android_command("cat", &[&path])
                            .map(|cat| String::from_utf8_lossy(&cat.stdout).into_owned())
                            .unwrap_or_default()
                    });
                    if xml.contains("<hierarchy") {
                        return Ok(xml);
                    }
                    errors.push(format!(
                        "attempt {attempt} compressed={compressed}: empty hierarchy (stdout: {}, stderr: {})",
                        stdout.trim(),
                        stderr.trim()
                    ));
                }
                Err(error) => errors.push(format!(
                    "attempt {attempt} compressed={compressed}: {}",
                    error.message
                )),
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        let fallback = "/sdcard/window_dump.xml";
        let _ = run_android_command("rm", &["-f", fallback]);
        match run_android_command_timeout(
            "uiautomator",
            &["dump", fallback],
            Duration::from_millis(4000),
        ) {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let xml = std::fs::read_to_string(fallback).unwrap_or_else(|_| {
                    run_android_command("cat", &[fallback])
                        .map(|cat| String::from_utf8_lossy(&cat.stdout).into_owned())
                        .unwrap_or_default()
                });
                if xml.contains("<hierarchy") {
                    return Ok(xml);
                }
                errors.push(format!(
                    "fallback: empty hierarchy (stdout: {}, stderr: {})",
                    stdout.trim(),
                    stderr.trim()
                ));
            }
            Err(error) => errors.push(format!("fallback: {}", error.message)),
        }
        Err(HelperError::new(
            "ax_unavailable",
            format!(
                "uiautomator dump returned no fresh hierarchy XML: {}",
                errors.join("; ")
            ),
        ))
    }
}

struct ParsedAndroidNode {
    depth: usize,
    node: AxNode,
    center: Option<(i64, i64)>,
    actionable: bool,
}

impl ParsedAndroidNode {
    fn transparent(&self) -> bool {
        !self.actionable
            && self.node.id.is_none()
            && self.node.title.is_none()
            && self.node.description.is_none()
            && self.node.value.is_none()
            && !self.node.focused
            && !self.node.selected
            && matches!(
                self.node.role.as_str(),
                "group"
                    | "view"
                    | "framelayout"
                    | "linearlayout"
                    | "relativelayout"
                    | "constraintlayout"
                    | "coordinatorlayout"
                    | "scrollarea"
            )
    }
}

fn parse_android_node(e: &quick_xml::events::BytesStart<'_>, depth: usize) -> ParsedAndroidNode {
    let mut attrs: HashMap<String, String> = HashMap::new();
    for attr in e.attributes().with_checks(false).flatten() {
        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
        let value = attr
            .unescape_value()
            .map(|v| v.into_owned())
            .unwrap_or_default();
        attrs.insert(key, value);
    }
    let class = attrs.get("class").map(String::as_str).unwrap_or("");
    let role = android_role(class);
    let text = attrs
        .get("text")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let desc = attrs
        .get("content-desc")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let clickable = attrs.get("clickable").map(String::as_str) == Some("true");
    let long_clickable = attrs.get("long-clickable").map(String::as_str) == Some("true");
    let checkable = attrs.get("checkable").map(String::as_str) == Some("true");
    let actionable = clickable || long_clickable || checkable || role == "textfield";
    let focused = attrs.get("focused").map(String::as_str) == Some("true");
    let selected = attrs.get("selected").map(String::as_str) == Some("true");
    let enabled = attrs.get("enabled").map(String::as_str) != Some("false");
    let center = attrs.get("bounds").and_then(|b| parse_bounds_center(b));
    let mut node = AxNode::new(depth, role);
    node.description = desc;
    match node.role.as_str() {
        "textview" | "textfield" => node.value = text,
        _ => node.title = text,
    }
    node.focused = focused;
    node.selected = selected;
    node.enabled = enabled;
    ParsedAndroidNode {
        depth,
        node,
        center,
        actionable,
    }
}

/// Returns `(text, password)` for the focused editable field in a
/// `uiautomator dump` hierarchy. Used to confirm an Android text field really
/// cleared before typing and actually holds the requested value afterwards.
fn focused_editable_field(xml: &str) -> Option<(String, bool)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.name().as_ref() == b"node" => {
                let mut attrs: HashMap<String, String> = HashMap::new();
                for attr in e.attributes().with_checks(false).flatten() {
                    let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                    let value = attr
                        .unescape_value()
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    attrs.insert(key, value);
                }
                let class = attrs.get("class").map(String::as_str).unwrap_or("");
                let focused = attrs.get("focused").map(String::as_str) == Some("true");
                if focused && android_role(class) == "textfield" {
                    let text = attrs.get("text").cloned().unwrap_or_default();
                    let password = attrs.get("password").map(String::as_str) == Some("true");
                    return Some((text, password));
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// Decides whether a shell-path Android text field is confirmed empty after
/// select-all + delete. An empty EditText can surface its hint as the
/// uiautomator `text` attribute, so a non-empty post-clear value is accepted
/// only when it is not a residual fragment of the previous value: unchanged
/// (hint stayed after the extra delete) or a different text not contained in
/// the previous value (hint replaced the old value).
fn android_field_cleared(previous: &str, after: &str) -> bool {
    if after.is_empty() {
        return true;
    }
    if after == previous {
        return true;
    }
    !previous.contains(after)
}

fn android_role(class: &str) -> String {
    let simple = class.rsplit('.').next().unwrap_or(class);
    match simple {
        "Button" | "ImageButton" | "MaterialButton" => "button".into(),
        "TextView" => "textview".into(),
        "EditText" | "AutoCompleteTextView" => "textfield".into(),
        "CheckBox" => "checkbox".into(),
        "RadioButton" => "radio".into(),
        "Switch" | "SwitchCompat" => "switch".into(),
        "ImageView" => "image".into(),
        "RecyclerView" | "ListView" | "GridView" => "list".into(),
        "ScrollView" | "HorizontalScrollView" | "NestedScrollView" => "scrollarea".into(),
        "FrameLayout" | "LinearLayout" | "RelativeLayout" | "ConstraintLayout"
        | "CoordinatorLayout" | "ViewGroup" => "group".into(),
        "View" => "view".into(),
        "" => "node".into(),
        other => simple_role(other),
    }
}

fn simple_role(name: &str) -> String {
    let mut out = String::new();
    for (i, ch) in name.chars().enumerate() {
        if i > 0 && ch.is_uppercase() {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

fn parse_bounds_center(bounds: &str) -> Option<(i64, i64)> {
    let numbers: Vec<i64> = bounds
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<i64>().ok())
        .collect();
    if numbers.len() < 4 {
        return None;
    }
    let (x1, y1, x2, y2) = (numbers[0], numbers[1], numbers[2], numbers[3]);
    if x2 <= x1 || y2 <= y1 {
        return None;
    }
    Some(((x1 + x2) / 2, (y1 + y2) / 2))
}

fn cmd_error(error: HelperError) -> HelperError {
    error
}

fn android_program(name: &str) -> String {
    let system = Path::new("/system/bin").join(name);
    if system.is_file() {
        system.to_string_lossy().to_string()
    } else {
        name.to_string()
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn adb_keyboard_connected() -> bool {
    run_android_command("dumpsys", &["input_method"])
        .map(|out| {
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines().any(|line| {
                line.contains("mCurId=")
                    && line.contains("com.android.adbkeyboard")
                    && line.contains("mHaveConnection=true")
            })
        })
        .unwrap_or(false)
}

fn try_android_clipboard_paste(text: &str) -> bool {
    let variants: [&[&str]; 4] = [
        &["clipboard", "set-primary-clip", "--user", "0", text],
        &["clipboard", "set-primary-clip", text],
        &["clipboard", "set", "--user", "0", text],
        &["clipboard", "set", text],
    ];
    for args in variants {
        let Ok(set) = run_android_command("cmd", args) else {
            continue;
        };
        let output = format!(
            "{}{}",
            String::from_utf8_lossy(&set.stdout),
            String::from_utf8_lossy(&set.stderr)
        );
        // Some Android builds register `cmd clipboard` but exit 0 while printing
        // "No shell command implementation." — that would paste stale clipboard data.
        if output
            .to_ascii_lowercase()
            .contains("no shell command implementation")
        {
            continue;
        }
        if run_android_command("input", &["keyevent", "KEYCODE_PASTE"]).is_ok() {
            return true;
        }
    }
    false
}

fn type_android_ascii(text: &str) -> Result<(), HelperError> {
    let parts = text.split('\n');
    let mut first = true;
    for part in parts {
        if !first {
            run_android_command("input", &["keyevent", "KEYCODE_ENTER"]).map_err(cmd_error)?;
        }
        first = false;
        let cleaned = part.trim_end_matches('\r');
        let mut first_segment = true;
        for segment in cleaned.split('\t') {
            if !first_segment {
                run_android_command("input", &["keyevent", "KEYCODE_TAB"]).map_err(cmd_error)?;
            }
            first_segment = false;
            if !segment.is_empty() {
                let encoded = segment.replace(' ', "%s");
                run_android_command("input", &["text", &encoded]).map_err(cmd_error)?;
            }
        }
    }
    Ok(())
}

fn run_android_command(program: &str, args: &[&str]) -> Result<Output, HelperError> {
    let program_path = android_program(program);
    let direct = Command::new(&program_path).args(args).output();
    let direct_error = match direct {
        Ok(out) if out.status.success() => return Ok(out),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            format!(
                "{} exited with {}: {}",
                program,
                out.status.code().unwrap_or(-1),
                stderr.trim()
            )
        }
        Err(error) => format!("could not run {program}: {error}"),
    };

    // Termux/app processes do not hold the shell UID needed by screencap/input.
    // On rooted devices fall back to `su -c`, preserving exact arguments with
    // shell quoting. A denied su prompt exits non-zero and we report the
    // original direct error.
    let command_line = std::iter::once(shell_quote(&program_path))
        .chain(args.iter().map(|a| shell_quote(a)))
        .collect::<Vec<_>>()
        .join(" ");
    for su in ["su", "/system/xbin/su", "/system/bin/su"] {
        if let Ok(out) = Command::new(su).args(["-c", &command_line]).output() {
            if out.status.success() {
                return Ok(out);
            }
        }
    }
    Err(HelperError::new("command_failed", direct_error))
}

/// Run a command whose child is bounded by `timeout`. Both pipes are drained
/// on background threads so a chatty child cannot block on a full pipe buffer
/// before `try_wait` observes its exit (important for `uiautomator dump`,
/// which can otherwise hang waiting for an idle animation).
fn run_command_with_timeout(
    mut command: Command,
    label: &str,
    timeout: Duration,
) -> Result<Output, HelperError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            HelperError::new("command_failed", format!("could not run {label}: {error}"))
        })?;
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(HelperError::new(
                        "command_timeout",
                        format!("{label} timed out after {}ms", timeout.as_millis()),
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HelperError::new(
                    "command_failed",
                    format!("could not wait for {label}: {error}"),
                ));
            }
        }
    };
    let stdout = stdout_reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn run_android_command_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Output, HelperError> {
    let program_path = android_program(program);
    let mut direct = Command::new(&program_path);
    direct.args(args);
    let direct_error = match run_command_with_timeout(direct, program, timeout) {
        Ok(out) if out.status.success() => return Ok(out),
        Ok(out) => format!(
            "{} exited with {}: {}",
            program,
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(error) if error.code == "command_timeout" => return Err(error),
        Err(error) => format!("could not run {program}: {}", error.message),
    };

    let command_line = std::iter::once(shell_quote(&program_path))
        .chain(args.iter().map(|a| shell_quote(a)))
        .collect::<Vec<_>>()
        .join(" ");
    for su in ["su", "/system/xbin/su", "/system/bin/su"] {
        let mut command = Command::new(su);
        command.args(["-c", &command_line]);
        match run_command_with_timeout(command, su, timeout) {
            Ok(out) if out.status.success() => return Ok(out),
            Err(error) if error.code == "command_timeout" => return Err(error),
            _ => {}
        }
    }
    Err(HelperError::new("command_failed", direct_error))
}

/// Pixel formats emitted by `screencap` raw output (Android `PixelFormat`).
const RAW_FORMAT_RGBA_8888: u32 = 1;
const RAW_FORMAT_RGBX_8888: u32 = 2;
const RAW_FORMAT_BGRA_8888: u32 = 5;
const MAX_RAW_SCREENCAP_DIMENSION: u32 = 16384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawScreencapHeader {
    width: u32,
    height: u32,
    format: u32,
    header_len: usize,
    big_endian: bool,
}

impl RawScreencapHeader {
    fn pixel_bytes(&self) -> Option<usize> {
        let bpp = match self.format {
            RAW_FORMAT_RGBA_8888 | RAW_FORMAT_RGBX_8888 | RAW_FORMAT_BGRA_8888 => 4usize,
            _ => return None,
        };
        let pixels = (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(bpp)?;
        self.header_len.checked_add(pixels)
    }
}

fn read_header_u32(bytes: &[u8], offset: usize, big_endian: bool) -> Option<u32> {
    let raw = bytes.get(offset..offset + 4)?;
    let arr = [raw[0], raw[1], raw[2], raw[3]];
    Some(if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    })
}

/// Parse the raw `screencap` header: width, height, format and optional trailing
/// colorspace word (12- or 16-byte header depending on Android version). The
/// total byte length disambiguates the header size, and little-endian is tried
/// before big-endian (all supported Android devices are little-endian, but
/// reading both keeps the format check honest).
fn parse_raw_screencap_header(bytes: &[u8]) -> Result<RawScreencapHeader, String> {
    if bytes.len() < 12 {
        return Err(format!("raw screencap too short ({} bytes)", bytes.len()));
    }
    let mut unsupported_format = false;
    let mut partial: Option<RawScreencapHeader> = None;
    for big_endian in [false, true] {
        let width = read_header_u32(bytes, 0, big_endian);
        let height = read_header_u32(bytes, 4, big_endian);
        let format = read_header_u32(bytes, 8, big_endian);
        let (Some(width), Some(height), Some(format)) = (width, height, format) else {
            continue;
        };
        if width == 0
            || height == 0
            || width > MAX_RAW_SCREENCAP_DIMENSION
            || height > MAX_RAW_SCREENCAP_DIMENSION
        {
            continue;
        }
        if !matches!(
            format,
            RAW_FORMAT_RGBA_8888 | RAW_FORMAT_RGBX_8888 | RAW_FORMAT_BGRA_8888
        ) {
            unsupported_format = true;
            continue;
        }
        let Some(pixels) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
        else {
            continue;
        };
        for header_len in [16usize, 12usize] {
            let Some(expected) = header_len.checked_add(pixels) else {
                continue;
            };
            if bytes.len() == expected {
                return Ok(RawScreencapHeader {
                    width,
                    height,
                    format,
                    header_len,
                    big_endian,
                });
            }
            if bytes.len() > expected && partial.is_none() {
                partial = Some(RawScreencapHeader {
                    width,
                    height,
                    format,
                    header_len,
                    big_endian,
                });
            }
        }
    }
    if let Some(header) = partial {
        return Ok(header);
    }
    if unsupported_format {
        return Err("raw screencap uses an unsupported pixel format".into());
    }
    Err("raw screencap header is not a valid width/height/format".into())
}

/// Convert raw `screencap` bytes to RGBA. Accepts RGBA_8888, RGBX_8888
/// (opaque alpha) and BGRA_8888; anything else returns an error so the caller
/// can fall back to `screencap -p`.
fn decode_raw_screencap(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let header = parse_raw_screencap_header(bytes)?;
    let total = header
        .pixel_bytes()
        .ok_or_else(|| "unsupported raw screencap format".to_string())?;
    if bytes.len() < total {
        return Err(format!(
            "raw screencap truncated: {} bytes, expected at least {total}",
            bytes.len()
        ));
    }
    let payload = &bytes[header.header_len..total];
    if header.format == RAW_FORMAT_RGBA_8888 && !header.big_endian {
        return image::RgbaImage::from_raw(header.width, header.height, payload.to_vec())
            .ok_or_else(|| "invalid raw screencap dimensions".to_string());
    }
    let mut rgba = Vec::with_capacity(header.width as usize * header.height as usize * 4);
    let (chunks, _) = payload.as_chunks::<4>();
    for chunk in chunks {
        let pixel = match (header.format, header.big_endian) {
            (RAW_FORMAT_RGBA_8888, false) => [chunk[0], chunk[1], chunk[2], chunk[3]],
            (RAW_FORMAT_RGBA_8888, true) => [chunk[3], chunk[2], chunk[1], chunk[0]],
            (RAW_FORMAT_RGBX_8888, false) => [chunk[0], chunk[1], chunk[2], 255],
            (RAW_FORMAT_RGBX_8888, true) => [chunk[3], chunk[2], chunk[1], 255],
            (RAW_FORMAT_BGRA_8888, false) => [chunk[2], chunk[1], chunk[0], chunk[3]],
            (RAW_FORMAT_BGRA_8888, true) => [chunk[1], chunk[2], chunk[3], chunk[0]],
            _ => return Err("unsupported raw screencap format".into()),
        };
        rgba.extend_from_slice(&pixel);
    }
    image::RgbaImage::from_raw(header.width, header.height, rgba)
        .ok_or_else(|| "invalid raw screencap dimensions".to_string())
}

/// Extract the foreground `(package, activity)` from `dumpsys window` or
/// `dumpsys activity activities`.
pub fn parse_active_component(output: &str) -> Option<(String, String)> {
    for needles in [
        ["mCurrentFocus="].as_slice(),
        ["topResumedActivity=", "mResumedActivity="].as_slice(),
    ] {
        for needle in needles {
            for line in output.lines() {
                if let Some(pos) = line.find(needle) {
                    let rest = &line[pos + needle.len()..];
                    if let Some(brace) = rest.find('{') {
                        let inside = &rest[brace + 1..];
                        for token in inside.split_whitespace() {
                            if let Some((pkg, activity)) = token.split_once('/') {
                                let activity = activity.trim_end_matches('}');
                                if pkg.contains('.') && pkg != "null" {
                                    return Some((pkg.to_string(), activity.to_string()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Extract the foreground package from `dumpsys window` or
/// `dumpsys activity activities`.
pub fn parse_active_package(output: &str) -> Option<String> {
    parse_active_component(output).map(|(pkg, _)| pkg)
}

fn activity_simple_name(activity: &str) -> String {
    let trimmed = activity.trim_start_matches('.');
    trimmed.rsplit('.').next().unwrap_or(trimmed).to_string()
}

fn selector_alnum(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn app_matches_selector(active: &str, selector: &str) -> bool {
    let a = active.trim().to_ascii_lowercase();
    let s = selector.trim().to_ascii_lowercase();
    if a.is_empty() || s.is_empty() {
        return false;
    }
    if a == s || a.contains(&s) || s.contains(&a) {
        return true;
    }
    let an = selector_alnum(&a);
    let sn = selector_alnum(&s);
    !sn.is_empty() && an.contains(&sn)
}

fn resolve_package_from_list(selector: &str, packages: &[String]) -> Option<String> {
    let norm = selector_alnum(selector);
    if norm.is_empty() {
        return None;
    }
    let mut matches: Vec<&String> = packages
        .iter()
        .filter(|pkg| selector_alnum(pkg).contains(&norm))
        .collect();
    matches.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    matches
        .into_iter()
        .find(|pkg| selector_alnum(pkg).contains(&norm))
        .cloned()
}

fn android_keycode(key: &str) -> Option<&'static str> {
    Some(match key {
        "a" => "KEYCODE_A",
        "b" => "KEYCODE_B",
        "c" => "KEYCODE_C",
        "d" => "KEYCODE_D",
        "e" => "KEYCODE_E",
        "f" => "KEYCODE_F",
        "g" => "KEYCODE_G",
        "h" => "KEYCODE_H",
        "i" => "KEYCODE_I",
        "j" => "KEYCODE_J",
        "k" => "KEYCODE_K",
        "l" => "KEYCODE_L",
        "m" => "KEYCODE_M",
        "n" => "KEYCODE_N",
        "o" => "KEYCODE_O",
        "p" => "KEYCODE_P",
        "q" => "KEYCODE_Q",
        "r" => "KEYCODE_R",
        "s" => "KEYCODE_S",
        "t" => "KEYCODE_T",
        "u" => "KEYCODE_U",
        "v" => "KEYCODE_V",
        "w" => "KEYCODE_W",
        "x" => "KEYCODE_X",
        "y" => "KEYCODE_Y",
        "z" => "KEYCODE_Z",
        "0" => "KEYCODE_0",
        "1" => "KEYCODE_1",
        "2" => "KEYCODE_2",
        "3" => "KEYCODE_3",
        "4" => "KEYCODE_4",
        "5" => "KEYCODE_5",
        "6" => "KEYCODE_6",
        "7" => "KEYCODE_7",
        "8" => "KEYCODE_8",
        "9" => "KEYCODE_9",
        "return" | "enter" => "KEYCODE_ENTER",
        "tab" => "KEYCODE_TAB",
        "paste" => "KEYCODE_PASTE",
        "copy" => "KEYCODE_COPY",
        "cut" => "KEYCODE_CUT",
        "undo" => "KEYCODE_UNDO",
        "redo" => "KEYCODE_REDO",
        "refresh" => "KEYCODE_REFRESH",
        "escape" | "esc" => "KEYCODE_ESCAPE",
        "delete" | "backspace" => "KEYCODE_DEL",
        "forward_delete" => "KEYCODE_FORWARD_DEL",
        "left" => "KEYCODE_DPAD_LEFT",
        "right" => "KEYCODE_DPAD_RIGHT",
        "up" => "KEYCODE_DPAD_UP",
        "down" => "KEYCODE_DPAD_DOWN",
        "home" => "KEYCODE_HOME",
        "back" => "KEYCODE_BACK",
        "recents" | "app_switch" | "overview" => "KEYCODE_APP_SWITCH",
        "search" => "KEYCODE_SEARCH",
        "menu" => "KEYCODE_MENU",
        "power" => "KEYCODE_POWER",
        "volume_up" => "KEYCODE_VOLUME_UP",
        "volume_down" => "KEYCODE_VOLUME_DOWN",
        "mute" => "KEYCODE_VOLUME_MUTE",
        "line_home" => "KEYCODE_MOVE_HOME",
        "end" => "KEYCODE_MOVE_END",
        "pageup" => "KEYCODE_PAGE_UP",
        "pagedown" => "KEYCODE_PAGE_DOWN",
        "space" => "KEYCODE_SPACE",
        "cmd" | "command" | "ctrl" | "control" => "KEYCODE_CTRL_LEFT",
        "super" | "win" | "meta" => "KEYCODE_META_LEFT",
        "shift" => "KEYCODE_SHIFT_LEFT",
        "alt" | "option" => "KEYCODE_ALT_LEFT",
        "f1" => "KEYCODE_F1",
        "f2" => "KEYCODE_F2",
        "f3" => "KEYCODE_F3",
        "f4" => "KEYCODE_F4",
        "f5" => "KEYCODE_F5",
        "f6" => "KEYCODE_F6",
        "f7" => "KEYCODE_F7",
        "f8" => "KEYCODE_F8",
        "f9" => "KEYCODE_F9",
        "f10" => "KEYCODE_F10",
        "f11" => "KEYCODE_F11",
        "f12" => "KEYCODE_F12",
        "-" => "KEYCODE_MINUS",
        "=" | "+" => "KEYCODE_EQUALS",
        "[" => "KEYCODE_LEFT_BRACKET",
        "]" => "KEYCODE_RIGHT_BRACKET",
        "\\" => "KEYCODE_BACKSLASH",
        ";" => "KEYCODE_SEMICOLON",
        "'" => "KEYCODE_APOSTROPHE",
        "," => "KEYCODE_COMMA",
        "." => "KEYCODE_PERIOD",
        "/" => "KEYCODE_SLASH",
        "`" => "KEYCODE_GRAVE",
        _ => return None,
    })
}

fn package_from_window_line(line: &str) -> Option<String> {
    let start = line.find("Window{")? + "Window{".len();
    let rest = &line[start..];
    let end = rest.find('}').unwrap_or(rest.len());
    let inside = &rest[..end];
    for token in inside.split_whitespace() {
        let token = token.trim_end_matches(',');
        if let Some((pkg, _)) = token.split_once('/') {
            if pkg.contains('.') {
                return Some(pkg.trim().to_string());
            }
        }
    }
    None
}

fn component_from_window_line(line: &str) -> Option<(String, String, String)> {
    let start = line.find("Window{")? + "Window{".len();
    let rest = &line[start..];
    let end = rest.find('}').unwrap_or(rest.len());
    let inside = &rest[..end];
    let mut hash = String::new();
    for token in inside.split_whitespace() {
        let token = token.trim_end_matches(',');
        if hash.is_empty() {
            hash = token.to_string();
        }
        if let Some((pkg, activity)) = token.split_once('/') {
            if pkg.contains('.') && !activity.is_empty() {
                return Some((hash, pkg.trim().to_string(), activity.trim().to_string()));
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
struct AndroidWindowEntry {
    id: String,
    package: String,
    activity: String,
    frame: (i32, i32, i32, i32),
}

fn push_android_window(
    entries: &mut Vec<AndroidWindowEntry>,
    current: &mut Option<(String, String, String)>,
    frame: Option<(i32, i32, i32, i32)>,
    bounds: Option<(i32, i32, i32, i32)>,
    app_bounds: Option<(i32, i32, i32, i32)>,
) {
    let Some((hash, package, activity)) = current.take() else {
        return;
    };
    let Some(frame) = choose_window_frame(frame, bounds, app_bounds) else {
        return;
    };
    let id = if hash.is_empty() {
        format!("android-window-{}", entries.len() + 1)
    } else {
        hash
    };
    if entries.iter().any(|entry| entry.id == id) {
        return;
    }
    entries.push(AndroidWindowEntry {
        id,
        package,
        activity,
        frame,
    });
}

fn parse_android_windows(text: &str) -> Vec<AndroidWindowEntry> {
    let mut entries = Vec::new();
    let mut current: Option<(String, String, String)> = None;
    let mut frame = None;
    let mut bounds = None;
    let mut app_bounds = None;
    for line in text.lines() {
        if line.contains("Window #") {
            push_android_window(&mut entries, &mut current, frame, bounds, app_bounds);
            current = component_from_window_line(line);
            frame = None;
            bounds = None;
            app_bounds = None;
        }
        if current.is_some() {
            if frame.is_none() {
                frame = parse_line_frame(line);
            }
            if bounds.is_none() {
                bounds = parse_rect_bounds(line, "mBounds=Rect(");
            }
            if app_bounds.is_none() {
                app_bounds = parse_rect_bounds(line, "mAppBounds=Rect(");
            }
        }
    }
    push_android_window(&mut entries, &mut current, frame, bounds, app_bounds);
    entries
}

fn package_from_ui_xml(xml: &str) -> String {
    let mut rest = xml;
    while let Some(pos) = rest.find("package=\"") {
        let value = &rest[pos + "package=\"".len()..];
        let end = value.find('"').unwrap_or(value.len());
        let package = value[..end].trim();
        if !package.is_empty() {
            return package.to_string();
        }
        rest = &value[end.min(value.len())..];
        if rest.is_empty() {
            break;
        }
    }
    String::new()
}

fn parse_resolved_component(text: &str) -> Option<String> {
    for line in text.lines() {
        for token in line.split_whitespace() {
            let token = token.trim_matches(|c: char| c == ',' || c == ';');
            if let Some((package, activity)) = token.split_once('/') {
                if package.contains('.') && !activity.is_empty() {
                    return Some(format!("{package}/{activity}"));
                }
            }
        }
    }
    None
}

fn parse_resolved_component_package(text: &str) -> Option<String> {
    parse_resolved_component(text).and_then(|component| {
        component
            .split_once('/')
            .map(|(package, _)| package.to_string())
    })
}

fn android_launch_output_failed(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("error")
        || lower.contains("does not exist")
        || lower.contains("unable to resolve intent")
        || lower.contains("no activities found")
        || lower.contains("activity not started")
}

fn android_app_entry(package: &str, pid: i64, running: bool) -> Value {
    let display = package.rsplit('.').next().unwrap_or(package);
    json!({
        "id": package,
        "bundleId": package,
        "displayName": display,
        "name": display,
        "app": package,
        "pid": pid,
        "isRunning": running,
        "identity": "",
    })
}

fn parse_ps_pid(text: &str, package: &str) -> Option<i64> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|value| value.parse::<i64>().ok()) else {
            continue;
        };
        let name = parts
            .last()
            .unwrap_or("")
            .trim_end_matches(',')
            .split(':')
            .next()
            .unwrap_or("");
        if name == package {
            return Some(pid);
        }
    }
    None
}

fn pid_of_package(package: &str) -> i64 {
    let package = package.trim();
    if package.is_empty() {
        return 0;
    }
    if let Ok(out) = run_android_command("pidof", &[package]) {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(pid) = text
            .split_whitespace()
            .find_map(|value| value.parse::<i64>().ok())
        {
            return pid;
        }
    }
    if let Ok(out) = run_android_command("ps", &["-A", "-o", "PID,NAME"]) {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(pid) = parse_ps_pid(&text, package) {
            return pid;
        }
    }
    0
}

fn scan_signed_ints(text: &str) -> Vec<i32> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() || (ch == '-' && cur.is_empty()) {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<i32>() {
                out.push(v);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(v) = cur.parse::<i32>() {
            out.push(v);
        }
    }
    out
}

fn parse_rect_bounds(line: &str, marker: &str) -> Option<(i32, i32, i32, i32)> {
    let pos = line.find(marker)?;
    let rest = &line[pos + marker.len()..];
    let end = rest.find(')').unwrap_or(rest.len());
    let content = rest[..end].replace(" - ", ",");
    let nums = scan_signed_ints(&content);
    (nums.len() >= 4).then(|| (nums[0], nums[1], nums[2], nums[3]))
}

fn parse_line_frame(line: &str) -> Option<(i32, i32, i32, i32)> {
    if let Some(pos) = line.find("mFrame=") {
        let nums = scan_signed_ints(&line[pos + "mFrame=".len()..]);
        if nums.len() >= 4 {
            return Some((nums[0], nums[1], nums[2], nums[3]));
        }
    }
    if let Some(pos) = line.find("frame=[") {
        let nums = scan_signed_ints(&line[pos + "frame=[".len()..]);
        if nums.len() >= 4 {
            return Some((nums[0], nums[1], nums[2], nums[3]));
        }
    }
    None
}

#[cfg(test)]
fn parse_frame_from_line(line: &str) -> Option<(i32, i32, i32, i32)> {
    parse_line_frame(line)
        .or_else(|| parse_rect_bounds(line, "mAppBounds=Rect("))
        .or_else(|| parse_rect_bounds(line, "mBounds=Rect("))
}

fn choose_window_frame(
    frame: Option<(i32, i32, i32, i32)>,
    bounds: Option<(i32, i32, i32, i32)>,
    app_bounds: Option<(i32, i32, i32, i32)>,
) -> Option<(i32, i32, i32, i32)> {
    let valid = |f: (i32, i32, i32, i32)| f.2 > f.0 && f.3 > f.1;
    let area = |f: (i32, i32, i32, i32)| i64::from(f.2 - f.0).saturating_mul(i64::from(f.3 - f.1));
    if let Some(frame) = frame.filter(|f| valid(*f)) {
        if let Some(bounds) = bounds.filter(|b| valid(*b)) {
            // On Android 14+ a full-screen app window reports frame == display bounds.
            // Prefer the smaller app-content bounds (excludes status/navigation bars).
            if frame == bounds {
                if let Some(app_bounds) =
                    app_bounds.filter(|a| valid(*a) && area(*a) > 0 && area(*a) < area(frame))
                {
                    return Some(app_bounds);
                }
            }
        }
        return Some(frame);
    }
    app_bounds
        .filter(|a| valid(*a))
        .or_else(|| bounds.filter(|b| valid(*b)))
}

fn parse_active_window_frame(text: &str, target_package: &str) -> Option<(i32, i32, i32, i32)> {
    let target = target_package.trim();
    if target.is_empty() {
        return None;
    }
    let mut current: Option<String> = None;
    let mut bounds = None;
    let mut app_bounds = None;
    let mut frame = None;
    let mut result = None;
    let is_target = |cur: &Option<String>| {
        cur.as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(target))
    };
    for line in text.lines() {
        if let Some(pkg) = package_from_window_line(line) {
            if is_target(&current) {
                result = choose_window_frame(frame, bounds, app_bounds);
                if result.is_some() {
                    break;
                }
            }
            current = Some(pkg);
            bounds = None;
            app_bounds = None;
            frame = None;
        }
        if is_target(&current) {
            if frame.is_none() {
                frame = parse_line_frame(line);
            }
            if bounds.is_none() {
                bounds = parse_rect_bounds(line, "mBounds=Rect(");
            }
            if app_bounds.is_none() {
                app_bounds = parse_rect_bounds(line, "mAppBounds=Rect(");
            }
        }
    }
    if result.is_none() && is_target(&current) {
        result = choose_window_frame(frame, bounds, app_bounds);
    }
    result
}

fn parse_android_combo(combo: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = combo
        .split('+')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_ascii_lowercase())
        .collect();
    if combo == "+" {
        parts = vec!["shift".into(), "=".into()];
    }
    if parts.is_empty() {
        return None;
    }
    let mut codes = Vec::new();
    for part in parts {
        codes.push(android_keycode(&part)?.to_string());
    }
    Some(codes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_focus_package_lines() {
        let out = "  mCurrentFocus=Window{719e8c4 u0 com.android.chrome/org.chromium.chrome.browser.ChromeTabbedActivity}\n";
        assert_eq!(
            parse_active_package(out).as_deref(),
            Some("com.android.chrome")
        );
        assert_eq!(
            parse_active_component(out),
            Some((
                "com.android.chrome".into(),
                "org.chromium.chrome.browser.ChromeTabbedActivity".into()
            ))
        );
        assert_eq!(
            activity_simple_name("org.chromium.chrome.browser.ChromeTabbedActivity"),
            "ChromeTabbedActivity"
        );
        let fallback = "  mCurrentFocus=null\n  topResumedActivity=ActivityRecord{3a6f5f1 u0 cn.futureos.mobile/.MainActivity t1}\n";
        assert_eq!(
            parse_active_package(fallback).as_deref(),
            Some("cn.futureos.mobile")
        );
        assert_eq!(parse_active_package("nothing"), None);
    }

    #[test]
    fn parses_android_window_frames() {
        let dump = "  mCurrentFocus=Window{1 u0 com.example.app/.MainActivity}\n  Window #2 Window{2 u0 com.other/.Activity}:\n    mFrame=[0,0][100,100]\n  Window #3 Window{3 u0 com.example.app/.MainActivity}:\n    mFrame=[0,120][1080,2200] last=[0,120][1080,2200]\n";
        assert_eq!(
            parse_active_window_frame(dump, "com.example.app"),
            Some((0, 120, 1080, 2200))
        );
        assert_eq!(
            parse_frame_from_line("    mBounds=Rect(0, 80 - 1080, 2400)"),
            Some((0, 80, 1080, 2400))
        );
        assert_eq!(
            package_from_window_line("Window #1 Window{abc u0 com.a/.B}:"),
            Some("com.a".into())
        );
        let android14 = "  Window #9 Window{672d576 u0 com.android.settings/com.android.settings.Settings}:\n    mFullConfiguration={1.0 winConfig={ mBounds=Rect(0, 0 - 1080, 2400) mAppBounds=Rect(0, 128 - 1080, 2337) mMaxBounds=Rect(0, 0 - 1080, 2400) }}\n    Frames: parent=[0,0][1080,2400] display=[0,0][1080,2400] frame=[0,0][1080,2400] last=[0,0][1080,2400]\n";
        assert_eq!(
            parse_active_window_frame(android14, "com.android.settings"),
            Some((0, 128, 1080, 2337))
        );
        let dialog = "  Window #4 Window{4 u0 com.example.app/.Dialog}:\n    mBounds=Rect(0, 0 - 1080, 2400) mAppBounds=Rect(0, 128 - 1080, 2337)\n    Frames: parent=[0,0][1080,2400] display=[0,0][1080,2400] frame=[120,300][960,1500] last=[120,300][960,1500]\n";
        assert_eq!(
            parse_active_window_frame(dialog, "com.example.app"),
            Some((120, 300, 960, 1500))
        );
    }

    #[test]
    fn parses_android_window_list_and_aux_helpers() {
        let dump = "  Window #0 Window{aaa111 u0 com.android.settings/com.android.settings.Settings}:\n    mBounds=Rect(0, 0 - 1080, 2400) mAppBounds=Rect(0, 128 - 1080, 2337)\n  Window #1 Window{bbb222 u0 com.android.launcher3/.QuickstepLauncher}:\n    Frames: frame=[0,0][1080,2400]\n";
        let windows = parse_android_windows(dump);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, "aaa111");
        assert_eq!(windows[0].package, "com.android.settings");
        assert_eq!(windows[0].frame, (0, 128, 1080, 2337));
        assert_eq!(windows[1].package, "com.android.launcher3");
        assert_eq!(
            package_from_ui_xml("<hierarchy><node package=\"com.android.settings\" /></hierarchy>"),
            "com.android.settings"
        );
        assert_eq!(
            parse_resolved_component("priority=0\ncom.android.launcher3/.QuickstepLauncher\n"),
            Some("com.android.launcher3/.QuickstepLauncher".into())
        );
        assert_eq!(
            parse_resolved_component_package("com.android.settings/.Settings"),
            Some("com.android.settings".into())
        );
        assert!(android_launch_output_failed("Error: Activity not started"));
        assert!(!android_launch_output_failed(
            "Starting: Intent { cmp=com.x/.Main }"
        ));
        assert_eq!(
            parse_ps_pid(
                "PID NAME\n1234 com.android.settings\n",
                "com.android.settings"
            ),
            Some(1234)
        );
    }

    #[test]
    fn resolves_android_app_selectors() {
        let packages = vec![
            "com.android.settings".to_string(),
            "com.google.android.settings.intelligence".to_string(),
            "com.android.chrome".to_string(),
        ];
        assert_eq!(
            resolve_package_from_list("settings", &packages),
            Some("com.android.settings".into())
        );
        assert_eq!(
            resolve_package_from_list("Chrome", &packages),
            Some("com.android.chrome".into())
        );
        assert!(app_matches_selector("com.android.settings", "Settings"));
        assert!(!app_matches_selector("com.android.settings", "Chrome"));
    }

    fn raw_header(width: u32, height: u32, format: u32, colorspace: bool, be: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [width, height, format] {
            if be {
                out.extend_from_slice(&value.to_be_bytes());
            } else {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        if colorspace {
            let extra = 0u32;
            let bytes = if be {
                extra.to_be_bytes()
            } else {
                extra.to_le_bytes()
            };
            out.extend_from_slice(&bytes);
        }
        out
    }

    #[test]
    fn parses_raw_screencap_headers() {
        let mut twelve = raw_header(1080, 2400, RAW_FORMAT_RGBA_8888, false, false);
        twelve.extend_from_slice(&vec![0u8; 1080 * 2400 * 4]);
        let header = parse_raw_screencap_header(&twelve).unwrap();
        assert_eq!(header.width, 1080);
        assert_eq!(header.height, 2400);
        assert_eq!(header.format, RAW_FORMAT_RGBA_8888);
        assert_eq!(header.header_len, 12);
        assert!(!header.big_endian);

        let mut sixteen = raw_header(720, 1280, RAW_FORMAT_RGBX_8888, true, false);
        sixteen.extend_from_slice(&vec![0u8; 720 * 1280 * 4]);
        let header = parse_raw_screencap_header(&sixteen).unwrap();
        assert_eq!(header.width, 720);
        assert_eq!(header.height, 1280);
        assert_eq!(header.header_len, 16);
        assert_eq!(header.pixel_bytes(), Some(16 + 720 * 1280 * 4));

        let mut big = raw_header(16, 8, RAW_FORMAT_BGRA_8888, true, true);
        big.extend_from_slice(&vec![0u8; 16 * 8 * 4]);
        let header = parse_raw_screencap_header(&big).unwrap();
        assert!(header.big_endian);
        assert_eq!(header.header_len, 16);

        // Unsupported format, short input, and PNG bytes are rejected so the
        // caller falls back to `screencap -p`.
        let mut unsupported = raw_header(4, 4, 4, false, false);
        unsupported.extend_from_slice(&[0u8; 4 * 4 * 4]);
        assert!(parse_raw_screencap_header(&unsupported).is_err());
        assert!(parse_raw_screencap_header(&[0u8; 8]).is_err());
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        assert!(parse_raw_screencap_header(&png).is_err());
    }

    #[test]
    fn decodes_raw_screencap_pixels_and_formats() {
        let mut rgba = raw_header(2, 1, RAW_FORMAT_RGBA_8888, false, false);
        rgba.extend_from_slice(&[255, 0, 0, 255, 0, 128, 255, 64]);
        let image = decode_raw_screencap(&rgba).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(image.get_pixel(1, 0).0, [0, 128, 255, 64]);

        let mut rgbx = raw_header(1, 1, RAW_FORMAT_RGBX_8888, false, false);
        rgbx.extend_from_slice(&[10, 20, 30, 0]);
        assert_eq!(
            decode_raw_screencap(&rgbx).unwrap().get_pixel(0, 0).0,
            [10, 20, 30, 255]
        );

        let mut bgra = raw_header(1, 1, RAW_FORMAT_BGRA_8888, false, false);
        bgra.extend_from_slice(&[30, 20, 10, 200]);
        assert_eq!(
            decode_raw_screencap(&bgra).unwrap().get_pixel(0, 0).0,
            [10, 20, 30, 200]
        );

        let mut rgba_be = raw_header(1, 1, RAW_FORMAT_RGBA_8888, false, true);
        rgba_be.extend_from_slice(&[255, 0, 0, 1]);
        assert_eq!(
            decode_raw_screencap(&rgba_be).unwrap().get_pixel(0, 0).0,
            [1, 0, 0, 255]
        );
    }

    #[test]
    fn android_reports_foreground_route_for_directed_input() {
        assert_eq!(AndroidBackend::new().directed_input_route(), "system");
    }

    #[test]
    fn finds_focused_editable_text_for_clear_and_write_verification() {
        let xml = r#"<hierarchy rotation="0">
            <node class="android.widget.EditText" text="old value" focused="true" password="false" bounds="[0,0][100,50]" />
            <node class="android.widget.EditText" text="other" focused="false" bounds="[0,60][100,100]" />
        </hierarchy>"#;
        assert_eq!(
            focused_editable_field(xml),
            Some(("old value".to_string(), false))
        );
        let cleared = r#"<hierarchy>
            <node class="android.widget.EditText" text="" focused="true" bounds="[0,0][100,50]" />
        </hierarchy>"#;
        assert_eq!(
            focused_editable_field(cleared),
            Some((String::new(), false))
        );
        let password = r#"<hierarchy>
            <node class="android.widget.EditText" text="••••" focused="true" password="true" bounds="[0,0][100,50]" />
        </hierarchy>"#;
        assert_eq!(
            focused_editable_field(password),
            Some(("••••".to_string(), true))
        );
        let entity = r#"<hierarchy>
            <node class="android.widget.EditText" text="a &amp; b" focused="true" bounds="[0,0][100,50]" />
        </hierarchy>"#;
        assert_eq!(
            focused_editable_field(entity),
            Some(("a & b".to_string(), false))
        );
        // Not focused or not editable: no field is reported.
        let unset = r#"<hierarchy>
            <node class="android.widget.EditText" text="draft" focused="false" bounds="[0,0][100,50]" />
            <node class="android.widget.TextView" text="label" focused="true" bounds="[0,60][100,100]" />
        </hierarchy>"#;
        assert_eq!(focused_editable_field(unset), None);
        assert_eq!(focused_editable_field("<hierarchy/>"), None);
    }

    #[test]
    fn android_field_clear_check_handles_hints_and_residual_fragments() {
        assert!(android_field_cleared("hello cua 3", ""));
        // Empty field whose hint is exposed as text and stayed unchanged.
        assert!(android_field_cleared("Test input", "Test input"));
        // Hint surfaced after the real value was cleared.
        assert!(android_field_cleared("hello cua 3", "Test input"));
        // Residual prefix/suffix after a failed clear must be rejected.
        assert!(!android_field_cleared("hello cua 3", "hello"));
        assert!(!android_field_cleared("hello cua 3", " cua 3"));
    }

    #[test]
    fn parses_android_key_combos() {
        assert_eq!(
            parse_android_combo("ctrl+a"),
            Some(vec!["KEYCODE_CTRL_LEFT".into(), "KEYCODE_A".into()])
        );
        assert_eq!(
            parse_android_combo("return"),
            Some(vec!["KEYCODE_ENTER".into()])
        );
        assert_eq!(
            parse_android_combo("home"),
            Some(vec!["KEYCODE_HOME".into()])
        );
        assert_eq!(parse_android_combo("cmd+nope"), None);
    }
}
