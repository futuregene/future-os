use crate::protocol::{HelperError, Permissions};
use image::RgbaImage;
use std::time::Duration;

#[cfg(target_os = "android")]
pub mod android;
pub mod android_service;
#[cfg(target_os = "windows")]
pub mod dxgi;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
pub mod linux_ax;
#[cfg(target_os = "linux")]
pub mod linux_wayland_portal;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub mod stub;
#[cfg(target_os = "windows")]
pub mod windows;
#[cfg(target_os = "windows")]
pub mod windows_wgc;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct CapturedFrame {
    pub image: RgbaImage,
    pub bounds: ScreenBounds,
}

/// A screenshot already scaled to the requested maximum edge. Backends that
/// can scale straight from their native surface return this through
/// [`Backend::capture_scaled`] to avoid building a full-resolution RGBA image
/// only to downsample it.
pub struct ScaledCapture {
    pub image: RgbaImage,
    pub bounds: ScreenBounds,
}

/// Output dimensions used by screenshot scaling. Shared by the generic
/// `scale_to_max_edge` path and platform fast paths so they agree exactly.
pub fn scaled_dimensions(
    width: u32,
    height: u32,
    max_edge: u32,
    allow_upscale: bool,
) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let longest = width.max(height) as f64;
    let scale = if allow_upscale {
        max_edge as f64 / longest
    } else {
        (max_edge as f64 / longest).min(1.0)
    };
    let nw = ((width as f64 * scale).round() as u32).max(1);
    let nh = ((height as f64 * scale).round() as u32).max(1);
    (nw, nh)
}

#[derive(Debug, Clone, Copy)]
pub struct StatusInfo {
    pub permissions: Permissions,
    pub screen_width: i32,
    pub screen_height: i32,
}

/// One formatted accessibility-tree node. `id` is present only for controls
/// the caller can address with `invoke` / `select` (or type into).
#[derive(Debug, Clone)]
pub struct AxNode {
    pub id: Option<String>,
    pub depth: usize,
    pub role: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub value: Option<String>,
    /// Stable platform automation id (Windows UI Automation AutomationId).
    pub automation_id: Option<String>,
    /// Platform class name (Windows UI Automation ClassName).
    pub class_name: Option<String>,
    /// UIA patterns advertised by the control (Display names such as Value,
    /// Invoke, Toggle, RangeValue, Text).
    pub patterns: Vec<String>,
    /// For Value-pattern controls, whether set_value may write the control.
    pub value_writable: Option<bool>,
    pub focused: bool,
    pub selected: bool,
    pub enabled: bool,
}

impl AxNode {
    pub fn new(depth: usize, role: impl Into<String>) -> Self {
        Self {
            id: None,
            depth,
            role: role.into(),
            title: None,
            description: None,
            value: None,
            automation_id: None,
            class_name: None,
            patterns: Vec::new(),
            value_writable: None,
            focused: false,
            selected: false,
            enabled: true,
        }
    }
}

/// Platform-neutral accessibility snapshot returned by every native backend.
#[derive(Debug, Clone)]
pub struct AxTree {
    pub app: Value,
    pub window_title: String,
    pub lines: Vec<String>,
    pub element_count: usize,
    pub actionable_count: usize,
    pub truncated: bool,
}

impl Default for AxTree {
    fn default() -> Self {
        Self {
            app: json!({"app": "", "bundleId": "", "pid": 0}),
            window_title: String::new(),
            lines: Vec::new(),
            element_count: 0,
            actionable_count: 0,
            truncated: false,
        }
    }
}

impl AxTree {
    pub fn render(&self) -> String {
        self.lines.join("\n")
    }
}

pub fn ax_quote(value: &str) -> String {
    let mut clean = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => clean.push_str("\\\\"),
            '"' => clean.push_str("\\\""),
            '\n' => clean.push_str("\\n"),
            '\r' => {}
            '\t' => clean.push(' '),
            c => clean.push(c),
        }
    }
    let trimmed = clean.trim().to_string();
    if trimmed.chars().count() > 240 {
        let mut cut: String = trimmed.chars().take(240).collect();
        cut.push('…');
        cut
    } else {
        trimmed
    }
}

pub fn ax_line(node: &AxNode) -> String {
    let mut out = "  ".repeat(node.depth.min(32));
    if let Some(id) = node.id.as_deref() {
        if !id.is_empty() {
            out.push('[');
            out.push_str(id);
            out.push_str("] ");
        }
    }
    let role = if node.role.is_empty() {
        "element"
    } else {
        node.role.as_str()
    };
    out.push_str(role);
    if let Some(title) = node.title.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(" \"{}\"", ax_quote(title)));
    }
    if let Some(desc) = node.description.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(" desc \"{}\"", ax_quote(desc)));
    }
    if let Some(value) = node.value.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(" = \"{}\"", ax_quote(value)));
    }
    if node.focused {
        out.push_str(" (focused)");
    }
    if node.selected {
        out.push_str(" (selected)");
    }
    if !node.enabled {
        out.push_str(" (disabled)");
    }
    if let Some(writable) = node.value_writable {
        out.push_str(&format!(" valueWritable={writable}"));
    }
    if let Some(automation_id) = node
        .automation_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        out.push_str(&format!(" automationId=\"{}\"", ax_quote(automation_id)));
    }
    if let Some(class_name) = node.class_name.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(" class=\"{}\"", ax_quote(class_name)));
    }
    if !node.patterns.is_empty() {
        let patterns = node
            .patterns
            .iter()
            .map(|p| format!("\"{}\"", ax_quote(p)))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(" patterns=[{patterns}]"));
    }
    out
}

pub fn ax_tree_header(
    app: &Value,
    window_title: &str,
    element_count: usize,
    truncated: bool,
) -> String {
    let name = app.get("app").and_then(Value::as_str).unwrap_or("");
    let bundle = app.get("bundleId").and_then(Value::as_str).unwrap_or("");
    let pid = app.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let mut header = if bundle.is_empty() || bundle == name {
        format!("Accessibility tree for {name} pid {pid}")
    } else {
        format!("Accessibility tree for {name} ({bundle}) pid {pid}")
    };
    if !window_title.trim().is_empty() {
        header.push_str(&format!(", window \"{}\"", ax_quote(window_title)));
    }
    header.push_str(&format!(" — {element_count} elements"));
    if truncated {
        header.push_str(", truncated");
    }
    header.push(':');
    header
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Held modifier keys plus the window/app target for a pointer gesture.
///
/// The modifier click/drag methods take these together with the pointer
/// coordinates so window-directed and system-input paths share one parameter
/// shape.
#[derive(Debug, Clone, Copy)]
pub struct ModifierGesture<'a> {
    pub modifiers: &'a [String],
    pub app: Option<&'a str>,
    pub window_id: Option<&'a str>,
}

/// Platform-specific screen and input backend.
///
/// Coordinates passed to the action methods are in the backend's screen
/// coordinate space (the same one reported through [`CapturedFrame::bounds`]),
/// never screenshot pixels.  The shared [`crate::app::App`] performs the
/// screenshot-pixel to screen-coordinate mapping.
pub trait Backend {
    fn platform(&self) -> &'static str;

    /// Optional per-request session/request identity supplied by the app
    /// scheduler. Backends that proxy another service (for example the
    /// Android accessibility companion) forward it so node caches and
    /// receipts stay isolated across helper sessions.
    fn set_request_context(&mut self, _session_id: Option<&str>, _request_id: Option<&str>) {}

    /// Permission state and physical screen size.  Returning an error means
    /// the backend cannot operate at all (for example no X11 DISPLAY).
    fn status(&mut self) -> Result<StatusInfo, HelperError>;

    /// Trigger any OS permission prompts.  Platforms without per-process
    /// permissions just succeed.
    fn request_permissions(&mut self) -> Result<(), HelperError> {
        Ok(())
    }

    /// Open the OS settings pane for a permission, when one exists.
    fn open_settings(&mut self, _pane: &str) -> Result<Value, HelperError> {
        Ok(json!({"opened": "none"}))
    }

    fn frontmost(&mut self) -> Result<Value, HelperError>;

    /// Capture the full screen at native pixel resolution.
    fn capture(&mut self) -> Result<CapturedFrame, HelperError>;

    /// Optional fast path for a full-screen screenshot at `max_edge`.
    ///
    /// Return `None` (the default) to use `capture` followed by the generic
    /// scaler. A backend that can scale straight from its native surface
    /// returns `Some(Ok(...))` to skip the full-resolution RGBA copy.
    fn capture_scaled(&mut self, _max_edge: u32) -> Option<Result<ScaledCapture, HelperError>> {
        None
    }

    /// Wait up to `timeout_ms` for the desktop to present a new frame.
    ///
    /// Backends that can observe frame presentation return as soon as a new
    /// frame is available. The default has no way to detect repaints and
    /// sleeps for the requested timeout, preserving the previous fixed
    /// post-action settle behaviour.
    fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
        if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        }
        false
    }

    /// Observe whether the desktop changed since the last capture without
    /// waiting, updating [`Backend::frame_generation`] when a new frame is
    /// available. Called before serving the screenshot cache so a cached
    /// image is never returned after the screen changed.
    fn poll_frame(&mut self) {}

    /// Current frame generation after the last capture, wait, or poll, when
    /// the backend can distinguish unchanged desktop frames.
    fn frame_generation(&self) -> Option<u64> {
        None
    }

    fn click(&mut self, x: f64, y: f64, button: MouseButton, count: u32)
        -> Result<(), HelperError>;

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError>;

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError>;

    fn type_text(&mut self, text: &str) -> Result<(), HelperError>;

    fn key(&mut self, combo: &str) -> Result<(), HelperError>;

    /// Capture one application's main window at native pixel resolution.
    /// Backends that cannot isolate a window fall back to the full display.
    fn capture_window(&mut self, _app: &str) -> Result<CapturedFrame, HelperError> {
        self.capture()
    }

    /// Capture a specific window when the caller passes a platform window id,
    /// falling back to the app selector or full display on backends without
    /// explicit window targeting.
    fn capture_window_target(
        &mut self,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<CapturedFrame, HelperError> {
        match app.map(str::trim).filter(|s| !s.is_empty()) {
            Some(app) => self.capture_window(app),
            None => self.capture(),
        }
    }

    /// Title of the window a targeted capture/AX request resolved to, when
    /// the platform can report it (used to annotate window screenshots).
    fn window_title_for_target(
        &mut self,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Option<String> {
        None
    }

    /// Route label reported on action receipts for directed input
    /// (`click_directed` and the other `*_directed*` methods). Backends whose
    /// directed path actually delivers input through the foreground/system
    /// route (for example Android, which taps with `input`) override this to
    /// `"system"` so the shared layer reports the real route instead of
    /// duplicating the input through the fallback path.
    fn directed_input_route(&self) -> &'static str {
        "background"
    }

    /// Best-effort window-directed input. Return `Ok(true)` when the event was
    /// delivered to the resolved window without moving the system pointer or
    /// requiring foreground focus; `Ok(false)` asks the shared layer to fall
    /// back to the foreground input path.
    fn click_directed(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn drag_directed(
        &mut self,
        _x1: f64,
        _y1: f64,
        _x2: f64,
        _y2: f64,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn scroll_directed(
        &mut self,
        _point: Option<(f64, f64)>,
        _dy: i32,
        _dx: i32,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn type_directed(&mut self, _text: &str, _app: Option<&str>) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn key_directed(&mut self, _combo: &str, _app: Option<&str>) -> Result<bool, HelperError> {
        Ok(false)
    }

    /// Window-aware directed input variants. Backends that track explicit
    /// window handles (windowId) override these and prefer the window id over
    /// the app selector; the defaults ignore the id and keep the app-level
    /// behaviour.
    fn click_directed_window(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.click_directed(x, y, button, count, app)
    }

    fn drag_directed_window(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.drag_directed(x1, y1, x2, y2, app)
    }

    fn scroll_directed_window(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.scroll_directed(point, dy, dx, app)
    }

    fn type_directed_window(
        &mut self,
        text: &str,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.type_directed(text, app)
    }

    fn key_directed_window(
        &mut self,
        combo: &str,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.key_directed(combo, app)
    }

    /// Window-directed click with held modifiers. Backends that can preserve
    /// modifier state on the directed route override this; the default asks
    /// the shared layer to use system input for any non-empty modifier list.
    fn click_directed_modifiers_window(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
        _gesture: &ModifierGesture<'_>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    /// System-input mouse click with modifiers held for the whole gesture.
    /// The default brackets `click` with key down/up events through the
    /// backend's key-event path.
    fn click_system_modifiers_window(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        gesture: &ModifierGesture<'_>,
    ) -> Result<(), HelperError> {
        for modifier in gesture.modifiers {
            self.send_key_event_window(modifier, true, gesture.app, gesture.window_id)?;
        }
        let clicked = self.click(x, y, button, count);
        for modifier in gesture.modifiers.iter().rev() {
            let _ = self.send_key_event_window(modifier, false, gesture.app, gesture.window_id);
        }
        clicked
    }

    fn drag_directed_modifiers_window(
        &mut self,
        _x1: f64,
        _y1: f64,
        _x2: f64,
        _y2: f64,
        _gesture: &ModifierGesture<'_>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn drag_system_modifiers_window(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        gesture: &ModifierGesture<'_>,
    ) -> Result<(), HelperError> {
        for modifier in gesture.modifiers {
            self.send_key_event_window(modifier, true, gesture.app, gesture.window_id)?;
        }
        let dragged = self.drag(x1, y1, x2, y2);
        for modifier in gesture.modifiers.iter().rev() {
            let _ = self.send_key_event_window(modifier, false, gesture.app, gesture.window_id);
        }
        dragged
    }

    /// Whether this backend implements the accessibility-tree commands.
    fn ax_available(&self) -> bool {
        false
    }

    /// Read the accessibility tree of `app` (or the frontmost app when None).
    /// Implementations assign ids only to controls that can actually be acted on.
    fn ax_tree(
        &mut self,
        _app: Option<&str>,
        _max_elements: usize,
        _max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        Err(HelperError::new(
            "ax_unavailable",
            "Accessibility tree is not available on this platform",
        ))
    }

    /// Activate an element by the id from the latest [`Backend::ax_tree`].
    /// Returns a short description such as `button [3] with AXPress`.
    /// Window-aware accessibility tree: override on backends that can target
    /// an explicit window id (so background windows of the same app stay
    /// distinguishable). Defaults to the app-level tree.
    fn ax_tree_window(
        &mut self,
        app: Option<&str>,
        _window_id: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        self.ax_tree(app, max_elements, max_depth)
    }

    fn ax_invoke(&mut self, _id: &str) -> Result<String, HelperError> {
        Err(HelperError::new(
            "ax_unavailable",
            "Accessibility actions are not available on this platform",
        ))
    }

    /// Select an element by the id from the latest [`Backend::ax_tree`].
    /// Returns a short description such as `row [4]`.
    fn ax_select(&mut self, _id: &str) -> Result<String, HelperError> {
        Err(HelperError::new(
            "ax_unavailable",
            "Accessibility selection is not available on this platform",
        ))
    }

    /// Write a value to an element from the latest accessibility tree.
    /// Returns a short description of the element, e.g. `textfield [3]`.
    fn ax_set_value(&mut self, _id: &str, _value: &Value) -> Result<String, HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "set_value is not implemented on this platform; use click/type or key instead.",
        ))
    }

    /// Perform an observed accessibility action by name, with an optional JSON
    /// argument. Returns a short description of the element.
    fn ax_perform_action(
        &mut self,
        _id: &str,
        _action: &str,
        _argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "perform_action is not implemented on this platform; use invoke or action=list_actions.",
        ))
    }

    /// Select a literal text occurrence (or place the caret beside it) inside
    /// a text control. Returns a short description of the element.
    fn ax_select_text(
        &mut self,
        _id: &str,
        _text: &str,
        _prefix: Option<&str>,
        _suffix: Option<&str>,
        _selection_type: &str,
    ) -> Result<String, HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "select_text is not implemented on this platform; use click/type or key instead.",
        ))
    }

    /// List the action names advertised by an element from the latest tree.
    fn ax_list_actions(&mut self, _id: &str) -> Result<Vec<String>, HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "list_actions is not implemented on this platform.",
        ))
    }

    /// Running applications as `[{id, bundleId, displayName, isRunning, pid, identity}]`.
    /// Backends with richer app enumeration override this; the default reports
    /// the frontmost application so `listApps`/`findApps` still work.
    fn list_apps(&mut self) -> Result<Value, HelperError> {
        let front = self.frontmost()?;
        let name = front.get("app").and_then(Value::as_str).unwrap_or("");
        let bundle = front.get("bundleId").and_then(Value::as_str).unwrap_or("");
        let id = if bundle.is_empty() { name } else { bundle };
        Ok(json!([{
            "id": id,
            "bundleId": bundle,
            "displayName": name,
            "name": name,
            "app": name,
            "pid": front.get("pid").cloned().unwrap_or(Value::Null),
            "isRunning": true,
            "identity": "",
        }]))
    }

    fn find_apps(&mut self, query: &str) -> Result<Value, HelperError> {
        let apps = self.list_apps()?;
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(apps);
        }
        let filtered: Vec<Value> = apps
            .as_array()
            .into_iter()
            .flatten()
            .filter(|app| {
                ["displayName", "name", "bundleId", "id", "identity"]
                    .iter()
                    .filter_map(|key| app.get(*key).and_then(Value::as_str))
                    .any(|value| value.to_lowercase().contains(&needle))
            })
            .cloned()
            .collect();
        Ok(Value::Array(filtered))
    }

    fn list_windows(&mut self, _app: Option<&str>) -> Result<Value, HelperError> {
        Ok(json!([]))
    }

    fn activate_app(&mut self, _app: &str) -> Result<Value, HelperError> {
        self.frontmost()
    }

    fn launch_app(&mut self, app: &str) -> Result<Value, HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            format!("launch_app({app}) is not implemented by this platform backend"),
        ))
    }

    fn show_window(
        &mut self,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<Value, HelperError> {
        Ok(json!({"shown": false}))
    }

    fn paste(&mut self, text: &str, app: Option<&str>) -> Result<(), HelperError> {
        if !self.type_directed(text, app)? {
            self.type_text(text)?;
        }
        Ok(())
    }

    fn paste_window(
        &mut self,
        text: &str,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<(), HelperError> {
        self.paste(text, app)
    }

    /// Paste `text` as plain text (`format == "text"`) or HTML (`"html"`).
    /// Backends that only implement plain-text paste reject HTML explicitly.
    fn paste_window_format(
        &mut self,
        text: &str,
        app: Option<&str>,
        window_id: Option<&str>,
        format: &str,
    ) -> Result<(), HelperError> {
        match format {
            "text" => self.paste_window(text, app, window_id),
            other => Err(HelperError::new(
                "unsupported_action",
                format!("paste format {other} is not supported by this platform backend"),
            )),
        }
    }

    fn mouse_move(&mut self, _x: f64, _y: f64) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "mouse_move is not implemented by this platform backend",
        ))
    }

    fn toggle_mouse(&mut self, _down: bool, _button: MouseButton) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "toggle_mouse is not implemented by this platform backend",
        ))
    }

    /// Whether the interactive desktop session is locked (`false` on
    /// platforms/backends that cannot determine it).
    fn session_locked(&self) -> bool {
        false
    }

    /// Whether the helper process runs with elevated privileges. `None` on
    /// platforms without an elevation concept.
    fn elevated(&self) -> Option<bool> {
        None
    }

    /// Whether screen capture is currently available. `None` on platforms
    /// without a platform-specific capture gate.
    fn capture_available(&self) -> Option<bool> {
        None
    }

    fn send_key_event(
        &mut self,
        _key: &str,
        _down: bool,
        _app: Option<&str>,
    ) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_action",
            "send_key_event is not implemented by this platform backend",
        ))
    }

    fn send_key_event_window(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<(), HelperError> {
        self.send_key_event(key, down, app)
    }

    /// Keyboard scopes the platform actually supports: `"app"` for
    /// app-directed input, `"window"` when an explicit window handle can
    /// receive directed key events without foreground focus.
    fn keyboard_scopes(&self) -> Vec<&'static str> {
        vec!["app"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ax_line_exposes_windows_identity_state_and_patterns() {
        let mut node = AxNode::new(2, "checkbox");
        node.id = Some("14".into());
        node.title = Some("Enable \"beta\"".into());
        node.value = Some("false".into());
        node.value_writable = Some(true);
        node.automation_id = Some("CheckMe".into());
        node.class_name = Some("Button".into());
        node.patterns = vec!["Toggle".into(), "Value".into()];
        node.focused = true;

        let line = ax_line(&node);
        assert!(
            line.starts_with("    [14] checkbox \"Enable \\\"beta\\\"\""),
            "{line}"
        );
        assert!(line.contains(" = \"false\""), "{line}");
        assert!(line.contains(" (focused) valueWritable=true"), "{line}");
        assert!(line.contains("automationId=\"CheckMe\""), "{line}");
        assert!(line.contains("class=\"Button\""), "{line}");
        assert!(line.contains("patterns=[\"Toggle\", \"Value\"]"), "{line}");

        let bare = AxNode::new(0, "textfield");
        assert_eq!(ax_line(&bare), "textfield");
    }
}
