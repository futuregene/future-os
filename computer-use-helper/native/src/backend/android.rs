use crate::backend::{
    ax_line, AxNode, AxTree, Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo,
};
use crate::protocol::{HelperError, Permissions};
use image::imageops::crop_imm;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

/// Android helper backend. It runs on the device (Termux, adb shell, or a
/// rooted shell) and drives the phone through the platform's `screencap` and
/// `input` shell commands. No extra Android app or accessibility service is
/// required; when direct invocation lacks permission the helper falls back to
/// `su -c` if a root shell is available.
pub struct AndroidBackend {
    probe: Option<Result<(u32, u32), String>>,
    ax_elements: HashMap<String, AndroidAxTarget>,
    packages: Option<Vec<String>>,
    window_title: String,
}

#[derive(Debug, Clone)]
struct AndroidAxTarget {
    center_x: i64,
    center_y: i64,
    role: String,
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
        }
    }

    fn probe_display(&mut self) -> Result<(u32, u32), HelperError> {
        if let Some(cached) = &self.probe {
            return cached
                .clone()
                .map_err(|e| HelperError::new("permission_denied", e));
        }
        let result = self.screencap_png().and_then(|bytes| {
            let image = image::load_from_memory(&bytes)
                .map_err(|e| format!("could not decode screencap PNG: {e}"))?;
            Ok((image.width(), image.height()))
        });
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

    fn screencap_png(&self) -> Result<Vec<u8>, String> {
        let out = run_android_command("screencap", &["-p"]).map_err(|e| e.to_string())?;
        if out.stdout.is_empty() {
            return Err("screencap returned no image data".into());
        }
        Ok(out.stdout)
    }

    fn screen_size(&mut self) -> (f64, f64) {
        match self.probe_display() {
            Ok((w, h)) => (w as f64, h as f64),
            Err(_) => (1080.0, 2400.0),
        }
    }
}

impl Backend for AndroidBackend {
    fn platform(&self) -> &'static str {
        "android"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let (w, h) = self.probe_display()?;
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
        let mut component = None;
        let mut package = String::new();
        for attempt in 0..5 {
            let output = run_android_command("dumpsys", &["window"])
                .or_else(|_| run_android_command("dumpsys", &["activity", "activities"]))
                .map_err(|e| HelperError::new("frontmost_failed", e.to_string()))?;
            let text = String::from_utf8_lossy(&output.stdout);
            component = parse_active_component(&text);
            package = component
                .as_ref()
                .map(|(pkg, _)| pkg.clone())
                .or_else(|| parse_active_package(&text))
                .unwrap_or_default();
            if !package.is_empty() {
                break;
            }
            if attempt < 4 {
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        }
        self.window_title = component
            .as_ref()
            .map(|(_, activity)| activity_simple_name(activity))
            .unwrap_or_default();
        Ok(json!({
            "app": package,
            "bundleId": package,
            "pid": 0,
        }))
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        let bytes = self
            .screencap_png()
            .map_err(|e| HelperError::new("capture_failed", e))?;
        let image = image::load_from_memory(&bytes)
            .map_err(|e| HelperError::new("capture_failed", format!("decode screencap: {e}")))?
            .to_rgba8();
        let width = image.width();
        let height = image.height();
        if width == 0 || height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "screencap returned an empty image",
            ));
        }
        self.probe = Some(Ok((width, height)));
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
        let target = if selector.is_empty() {
            active.clone()
        } else if active.eq_ignore_ascii_case(selector)
            || active
                .to_ascii_lowercase()
                .contains(&selector.to_ascii_lowercase())
        {
            active.clone()
        } else if selector.contains('.') {
            selector.to_string()
        } else {
            active.clone()
        };
        let dump = run_android_command("dumpsys", &["window", "windows"])
            .or_else(|_| run_android_command("dumpsys", &["window"]))
            .ok();
        let Some(frame) = dump.as_ref().and_then(|out| {
            let text = String::from_utf8_lossy(&out.stdout);
            parse_active_window_frame(&text, &target)
        }) else {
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
        if let Some(selector) = app.map(str::trim).filter(|s| !s.is_empty()) {
            self.ensure_android_app(selector)?;
        }
        // Dump first: uiautomator waits for the UI to settle after input/navigation, so
        // asking for the foreground app afterwards avoids empty transition metadata.
        let xml = self.dump_ui_xml()?;
        let app_info = self
            .frontmost()
            .unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0}));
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
            window_title: self.window_title.clone(),
            lines,
            element_count,
            actionable_count,
            truncated,
        })
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        let target = self.android_ax_target(id)?;
        run_android_command(
            "input",
            &[
                "tap",
                &target.center_x.to_string(),
                &target.center_y.to_string(),
            ],
        )
        .map_err(cmd_error)?;
        Ok(format!("{} [{}] with tap", target.role, id))
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        let target = self.android_ax_target(id)?;
        run_android_command(
            "input",
            &[
                "tap",
                &target.center_x.to_string(),
                &target.center_y.to_string(),
            ],
        )
        .map_err(cmd_error)?;
        Ok(format!("{} [{}]", target.role, id))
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
                format!("Android accessibility only supports tap; got `{action}`"),
            ))
        }
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        self.android_ax_target(id)?;
        Ok(vec!["tap".to_string()])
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
        if switching {
            let _ = run_android_command("ime", &["enable", "com.android.adbkeyboard/.AdbIME"]);
            let _ = run_android_command("ime", &["set", "com.android.adbkeyboard/.AdbIME"]);
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(100));
                if adb_keyboard_connected() {
                    break;
                }
            }
            // Give the new input connection a moment to become fully active
            // before the broadcast commits text into the focused field.
            std::thread::sleep(Duration::from_millis(120));
        }
        let active_adb = adb_keyboard_connected();
        if !active_adb {
            if switching && !previous.is_empty() && previous != "null" {
                let _ = run_android_command("ime", &["set", &previous]);
            }
            return Ok(false);
        }
        let broadcast = run_android_command(
            "am",
            &["broadcast", "-a", "ADB_INPUT_TEXT", "--es", "msg", text],
        );
        std::thread::sleep(Duration::from_millis(180));
        if switching && !previous.is_empty() && previous != "null" {
            let _ = run_android_command("ime", &["set", &previous]);
        }
        let out = broadcast?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(stdout.contains("Broadcast completed"))
    }

    fn ensure_android_app(&mut self, selector: &str) -> Result<(), HelperError> {
        let current = self.active_package();
        if app_matches_selector(&current, selector) {
            return Ok(());
        }
        let pkg = self.resolve_android_package(selector)?;
        if app_matches_selector(&current, &pkg) {
            return Ok(());
        }
        let monkey_result = run_android_command(
            "monkey",
            &["-p", &pkg, "-c", "android.intent.category.LAUNCHER", "1"],
        );
        for _ in 0..24 {
            std::thread::sleep(Duration::from_millis(150));
            let now = self.active_package();
            if app_matches_selector(&now, &pkg) {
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
                &pkg,
            ],
        );
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(150));
            let now = self.active_package();
            if app_matches_selector(&now, &pkg) {
                return Ok(());
            }
        }
        let active = self.active_package();
        Err(HelperError::new(
            "app_not_found",
            format!(
                "Could not launch Android app {selector} (package {pkg}); active package is {active}{}",
                monkey_result
                    .err()
                    .map(|e| format!(" ({})", e.message))
                    .unwrap_or_default()
            ),
        ))
    }

    fn dump_ui_xml(&self) -> Result<String, HelperError> {
        let path = "/data/local/tmp/futureos_ui.xml";
        let dump = run_android_command("uiautomator", &["dump", path]).map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("uiautomator dump failed: {}", error.message),
            )
        })?;
        let _ = dump;
        if let Ok(out) = run_android_command("cat", &[path]) {
            let xml = String::from_utf8_lossy(&out.stdout).to_string();
            if xml.contains("<hierarchy") {
                return Ok(xml);
            }
        }
        let _ = run_android_command("uiautomator", &["dump"]);
        let out = run_android_command("cat", &["/sdcard/window_dump.xml"]).map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("could not read uiautomator dump: {}", error.message),
            )
        })?;
        let xml = String::from_utf8_lossy(&out.stdout).to_string();
        if !xml.contains("<hierarchy") {
            return Err(HelperError::new(
                "ax_unavailable",
                "uiautomator dump returned no hierarchy XML",
            ));
        }
        Ok(xml)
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
        other if other.is_empty() => "node".into(),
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
    for args in [
        ["clipboard", "set-primary-clip", text],
        ["clipboard", "set", text],
    ] {
        let Ok(set) = run_android_command("cmd", &args) else {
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
