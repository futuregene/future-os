use crate::backend::{
    ax_tree_header, scaled_dimensions, AxTree, Backend, MouseButton, ScaledCapture, ScreenBounds,
};
use crate::protocol::{HelperError, HELPER_VERSION, PROTOCOL_VERSION};
use base64::Engine;
use image::imageops::{crop_imm, resize, FilterType};
use image::RgbaImage;
use jpeg_encoder::{ColorType, Encoder as JpegEncoder};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

const JPEG_QUALITY: u8 = 85;
const MAX_SCREENSHOT_CACHE_ENTRIES: usize = 4;
const MAX_WAIT_FOR_NEW_FRAME_MS: u32 = 1_000;
/// Upper bound on the actions in one `batch` request. Each action is a full
/// helper command; keeping the list short bounds the wall time of the single
/// blocking request (and the coordinate staleness a caller can accumulate).
const MAX_BATCH_ACTIONS: usize = 32;
/// Cumulative `wait` time allowed inside one batch, so a batch can never
/// outlive the transport's response deadline.
const MAX_BATCH_WAIT_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy)]
struct Frame {
    image_width: f64,
    image_height: f64,
    bounds: ScreenBounds,
}

struct CachedScreenshot {
    generation: u64,
    image_b64: String,
    frame: Frame,
}

pub struct App<B: Backend> {
    backend: B,
    frame: Option<Frame>,
    /// Application captured by the current frame, when it came from
    /// `screenshot app=...` rather than the full display.
    frame_app: Option<String>,
    /// Last encoded screenshot per `maxWidth` for the current desktop frame.
    /// Unchanged screens reuse it instead of rescaling and re-encoding.
    screenshot_cache: HashMap<u32, CachedScreenshot>,
    ax_app: Option<String>,
    ax_max_elements: usize,
    ax_max_depth: usize,
    pub exit_requested: bool,
}

impl<B: Backend> App<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            frame: None,
            frame_app: None,
            screenshot_cache: HashMap::new(),
            ax_app: None,
            ax_max_elements: 300,
            ax_max_depth: 12,
            exit_requested: false,
        }
    }

    /// Parse one JSON request line and return the response object.
    pub fn handle_line(&mut self, line: &str) -> Value {
        match serde_json::from_str::<Value>(line.trim()) {
            Ok(req) => self.handle_request(&req),
            Err(error) => json!({
                "ok": false,
                "code": "bad_json",
                "error": format!("Invalid JSON request: {error}"),
            }),
        }
    }

    pub fn handle_request(&mut self, req: &Value) -> Value {
        match self.dispatch(req) {
            Ok(value) => value,
            Err(error) => json!({
                "ok": false,
                "code": error.code,
                "error": error.message,
            }),
        }
    }

    fn dispatch(&mut self, req: &Value) -> Result<Value, HelperError> {
        let command = string_value(req, "command")
            .unwrap_or_default()
            .to_lowercase();
        match command.as_str() {
            "status" => self.status_payload(),
            "request_permissions" | "requestpermissions" => {
                self.backend.request_permissions()?;
                self.status_payload()
            }
            "open_settings" | "opensettings" => {
                let pane = string_value(req, "pane").unwrap_or_else(|| "screen_recording".into());
                let mut value = self.backend.open_settings(&pane)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.entry("ok").or_insert(Value::Bool(true));
                } else {
                    value = json!({"ok": true, "opened": value});
                }
                Ok(value)
            }
            "frontmost" => Ok(json!({"ok": true, "frontmost": self.backend.frontmost()?})),
            "wait" => {
                let ms = number_value(req, "ms")
                    .unwrap_or(500.0)
                    .clamp(0.0, 10_000.0);
                std::thread::sleep(Duration::from_millis(ms as u64));
                Ok(json!({"ok": true, "waitedMs": ms as i64}))
            }
            "screenshot" | "zoom" => self.capture_command(req, command == "zoom"),
            "tree" => self.tree_command(req),
            "invoke" => self.ax_action_command(req, false),
            "select" => self.ax_action_command(req, true),
            "click" | "double_click" | "right_click" => {
                let (x, y) = self.point_for_latest_frame(req, "x", "y")?;
                let button = if command == "right_click" {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                let count = if command == "double_click" { 2 } else { 1 };
                self.click_command(req, x, y, button, count)?;
                Ok(json!({"ok": true, "text": "ok"}))
            }
            "drag" => {
                let (x1, y1) = self.point_for_latest_frame(req, "x1", "y1")?;
                let (x2, y2) = self.point_for_latest_frame(req, "x2", "y2")?;
                self.drag_command(req, x1, y1, x2, y2)?;
                Ok(json!({"ok": true, "text": "ok"}))
            }
            "type" => {
                let text = string_value(req, "text").unwrap_or_default();
                self.type_command(req, &text)?;
                let count = text.chars().count();
                self.input_response(req, format!("Typed {count} characters."))
            }
            "key" => {
                let combo = string_value(req, "key").unwrap_or_default();
                self.key_command(req, &combo)?;
                self.input_response(req, format!("Pressed {combo}."))
            }
            "scroll" => {
                let dy = number_value(req, "dy")
                    .unwrap_or(0.0)
                    .clamp(-20000.0, 20000.0) as i32;
                let dx = number_value(req, "dx")
                    .unwrap_or(0.0)
                    .clamp(-20000.0, 20000.0) as i32;
                let point = if number_value(req, "x").is_some() && number_value(req, "y").is_some()
                {
                    Some(self.point_for_latest_frame(req, "x", "y")?)
                } else {
                    None
                };
                self.scroll_command(req, point, dy, dx)?;
                Ok(json!({"ok": true, "text": "ok"}))
            }
            "batch" => self.batch_command(req),
            "shutdown" => {
                self.exit_requested = true;
                Ok(json!({"ok": true, "text": "shutting down"}))
            }
            other => Err(HelperError::new(
                "unknown_command",
                format!("Unknown command: {other}"),
            )),
        }
    }

    /// Run an ordered list of input commands against the current coordinate
    /// frame in one request. `screenshot`/`zoom` would replace that frame and
    /// nesting a batch is pointless, so both are refused. The caller captures
    /// one fresh screenshot after the whole batch returns; on the first failure
    /// the error names the failing step, and earlier steps have already run.
    fn batch_command(&mut self, req: &Value) -> Result<Value, HelperError> {
        let actions = req
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                HelperError::new("bad_request", "Action=batch requires an `actions` array")
            })?;
        if actions.is_empty() {
            return Err(HelperError::new(
                "bad_request",
                "Action=batch requires at least one action",
            ));
        }
        if actions.len() > MAX_BATCH_ACTIONS {
            return Err(HelperError::new(
                "bad_request",
                format!("Action=batch accepts at most {MAX_BATCH_ACTIONS} actions"),
            ));
        }
        // Validate the whole list before running anything: a malformed later
        // item must not leave earlier actions already applied. `screenshot`,
        // `zoom`, `batch` and unknown commands are refused here.
        let mut total_wait_ms: u64 = 0;
        for (index, action) in actions.iter().enumerate() {
            let step = index + 1;
            if !action.is_object() {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Action=batch item {step} must be an object"),
                ));
            }
            let command = string_value(action, "command")
                .unwrap_or_default()
                .to_lowercase();
            if !matches!(
                command.as_str(),
                "click"
                    | "double_click"
                    | "right_click"
                    | "drag"
                    | "type"
                    | "key"
                    | "scroll"
                    | "invoke"
                    | "select"
                    | "wait"
            ) {
                return Err(HelperError::new(
                    "bad_request",
                    format!(
                        "Action=batch item {step}: `{}` is not allowed inside a batch",
                        if command.is_empty() {
                            "unknown"
                        } else {
                            command.as_str()
                        }
                    ),
                ));
            }
            if matches!(command.as_str(), "invoke" | "select")
                && string_value(action, "id").is_none_or(|id| id.trim().is_empty())
            {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Action=batch item {step}: `{command}` requires an `id`"),
                ));
            }
            if command == "wait" {
                let ms = number_value(action, "ms")
                    .unwrap_or(500.0)
                    .clamp(0.0, 10_000.0) as u64;
                total_wait_ms = total_wait_ms.saturating_add(ms);
                if total_wait_ms > MAX_BATCH_WAIT_MS {
                    return Err(HelperError::new(
                        "bad_request",
                        format!("Action=batch waits may total at most {MAX_BATCH_WAIT_MS} ms"),
                    ));
                }
            }
        }
        let all_ax_like = actions.iter().all(|action| {
            matches!(
                string_value(action, "command")
                    .unwrap_or_default()
                    .to_lowercase()
                    .as_str(),
                "invoke" | "select" | "type" | "key" | "wait"
            )
        });
        let want_refresh = req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(all_ax_like);
        for (index, action) in actions.iter().enumerate() {
            let step = index + 1;
            let mut step_action = action.clone();
            if let Some(obj) = step_action.as_object_mut() {
                let command = string_value(action, "command")
                    .unwrap_or_default()
                    .to_lowercase();
                if matches!(command.as_str(), "invoke" | "select" | "type" | "key")
                    && obj.get("refreshTree").is_none()
                {
                    obj.insert("refreshTree".into(), Value::Bool(false));
                }
            }
            if let Err(error) = self.dispatch(&step_action) {
                return Err(HelperError::new(
                    error.code,
                    format!("Action=batch item {step}: {}", error.message),
                ));
            }
        }
        let mut response = json!({"ok": true, "text": "ok", "actionsRun": actions.len()});
        if want_refresh {
            let app = string_value(req, "app").or_else(|| self.ax_app.clone());
            let max_elements = number_value(req, "maxElements")
                .unwrap_or(self.ax_max_elements as f64)
                .clamp(1.0, 2000.0) as usize;
            let max_depth = number_value(req, "maxDepth")
                .unwrap_or(self.ax_max_depth as f64)
                .clamp(0.0, 64.0) as usize;
            match self
                .backend
                .ax_tree(app.as_deref(), max_elements, max_depth)
            {
                Ok(tree) => {
                    response = self
                        .ax_tree_response(&tree, Some(&format!("ok ({} actions).", actions.len())));
                    response["actionsRun"] = json!(actions.len());
                }
                Err(error) => {
                    response["axUnavailable"] = json!(error.message);
                }
            }
        }
        Ok(response)
    }

    fn tree_command(&mut self, req: &Value) -> Result<Value, HelperError> {
        let app = string_value(req, "app");
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(300.0)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(12.0)
            .clamp(0.0, 64.0) as usize;
        let tree = self
            .backend
            .ax_tree(app.as_deref(), max_elements, max_depth)?;
        self.ax_app = app;
        self.ax_max_elements = max_elements;
        self.ax_max_depth = max_depth;
        Ok(self.ax_tree_response(&tree, None))
    }

    fn ax_action_command(&mut self, req: &Value, select: bool) -> Result<Value, HelperError> {
        let id = string_value(req, "id")
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    format!(
                        "Action={} requires an `id` from the latest tree",
                        if select { "select" } else { "invoke" }
                    ),
                )
            })?;
        let (verb, desc) = if select {
            ("Selected", self.backend.ax_select(&id)?)
        } else {
            ("Invoked", self.backend.ax_invoke(&id)?)
        };
        let prefix = format!("{verb} {desc}.");
        let refresh = req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !refresh {
            return Ok(json!({"ok": true, "text": prefix}));
        }
        let app = string_value(req, "app").or_else(|| self.ax_app.clone());
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(self.ax_max_elements as f64)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(self.ax_max_depth as f64)
            .clamp(0.0, 64.0) as usize;
        match self
            .backend
            .ax_tree(app.as_deref(), max_elements, max_depth)
        {
            Ok(tree) => Ok(self.ax_tree_response(&tree, Some(&prefix))),
            Err(error) => Ok(json!({
                "ok": true,
                "text": prefix,
                "axUnavailable": error.message,
            })),
        }
    }

    /// After type/key, optionally return the refreshed accessibility tree when
    /// the caller asked for AX observation (`refreshTree: true`).
    fn input_response(&mut self, req: &Value, action_text: String) -> Result<Value, HelperError> {
        if !req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(json!({"ok": true, "text": action_text}));
        }
        let req_app = string_value(req, "app");
        let app = req_app.clone().or_else(|| self.ax_app.clone());
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(self.ax_max_elements as f64)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(self.ax_max_depth as f64)
            .clamp(0.0, 64.0) as usize;
        match self
            .backend
            .ax_tree(app.as_deref(), max_elements, max_depth)
        {
            Ok(tree) => {
                if req_app.is_some() {
                    self.ax_app = req_app;
                }
                Ok(self.ax_tree_response(&tree, Some(&action_text)))
            }
            Err(error) => Ok(json!({
                "ok": true,
                "text": action_text,
                "axUnavailable": error.message,
            })),
        }
    }

    fn ax_tree_response(&self, tree: &AxTree, prefix: Option<&str>) -> Value {
        let mut text = String::new();
        if let Some(prefix) = prefix {
            text.push_str(prefix);
            text.push('\n');
        }
        text.push_str(&ax_tree_header(
            &tree.app,
            &tree.window_title,
            tree.element_count,
            tree.truncated,
        ));
        let body = tree.render();
        if !body.is_empty() {
            text.push('\n');
            text.push_str(&body);
        }
        json!({
            "ok": true,
            "text": text,
            "app": tree.app,
            "windowTitle": tree.window_title,
            "elementCount": tree.element_count,
            "actionableCount": tree.actionable_count,
            "truncated": tree.truncated,
        })
    }

    fn status_payload(&mut self) -> Result<Value, HelperError> {
        let status = self.backend.status()?;
        let mut payload = json!({
            "ok": true,
            "protocol": PROTOCOL_VERSION,
            "version": HELPER_VERSION,
            "platform": self.backend.platform(),
            "accessibility": self.backend.ax_available(),
            "permissions": status.permissions,
            "screen": {
                "width": status.screen_width,
                "height": status.screen_height,
            },
            "frontmost": self.backend.frontmost().unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0})),
        });
        if let Some(frame) = self.frame {
            payload["frame"] = json!({
                "width": frame.image_width as i64,
                "height": frame.image_height as i64,
            });
        }
        Ok(payload)
    }

    fn capture_command(&mut self, req: &Value, zoom: bool) -> Result<Value, HelperError> {
        let max_edge = number_value(req, "maxWidth")
            .unwrap_or(1280.0)
            .clamp(64.0, 1920.0)
            .round() as u32;
        let requested_window = if zoom {
            self.frame_app.clone()
        } else {
            string_value(req, "app")
                .map(|app| app.trim().to_string())
                .filter(|app| !app.is_empty())
        };
        if zoom {
            let base = self.frame.ok_or_else(|| {
                HelperError::new(
                    "no_screenshot",
                    "Action=zoom needs a previous screenshot. Call action=screenshot first.",
                )
            })?;
            let x = number_value(req, "x").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let y = number_value(req, "y").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let w = number_value(req, "w").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let h = number_value(req, "h").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            if w <= 0.0
                || h <= 0.0
                || x < 0.0
                || y < 0.0
                || x + w > base.image_width + 0.001
                || y + h > base.image_height + 0.001
            {
                return Err(HelperError::new(
                    "bad_request",
                    format!(
                        "zoom region x/y/w/h must lie inside the latest screenshot {}x{} pixels",
                        base.image_width as i64, base.image_height as i64
                    ),
                ));
            }
            let fresh = if let Some(app) = requested_window.as_deref() {
                self.backend.capture_window(app)?
            } else {
                self.backend.capture()?
            };
            let raw_w = fresh.image.width() as f64;
            let raw_h = fresh.image.height() as f64;
            let rx = (x / base.image_width * raw_w).round().max(0.0) as u32;
            let ry = (y / base.image_height * raw_h).round().max(0.0) as u32;
            let rw = ((w / base.image_width * raw_w).round() as u32).max(1);
            let rh = ((h / base.image_height * raw_h).round() as u32).max(1);
            let rx = rx.min(fresh.image.width().saturating_sub(1));
            let ry = ry.min(fresh.image.height().saturating_sub(1));
            let rw = rw.min(fresh.image.width() - rx);
            let rh = rh.min(fresh.image.height() - ry);
            let cropped = crop_imm(&fresh.image, rx, ry, rw, rh).to_image();
            let zoomed = scale_to_max_edge(cropped, max_edge, true);
            let screen_bounds = ScreenBounds {
                x: fresh.bounds.x + x / base.image_width * fresh.bounds.width,
                y: fresh.bounds.y + y / base.image_height * fresh.bounds.height,
                width: w / base.image_width * fresh.bounds.width,
                height: h / base.image_height * fresh.bounds.height,
            };
            let frame = Frame {
                image_width: zoomed.width() as f64,
                image_height: zoomed.height() as f64,
                bounds: screen_bounds,
            };
            let jpeg = encode_jpeg(&zoomed)?;
            let image_b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
            return Ok(self.capture_response(true, frame, image_b64));
        }

        let wait_ms = number_value(req, "waitForNewFrameMs")
            .unwrap_or(0.0)
            .clamp(0.0, MAX_WAIT_FOR_NEW_FRAME_MS as f64) as u32;
        if wait_ms > 0 {
            let _ = self.backend.wait_for_new_frame(wait_ms);
        }
        // Poll for a frame that arrived after the optional wait before
        // consulting the cache: a cached image must never mask a UI change
        // when the caller did not ask to wait for a new frame.
        self.backend.poll_frame();

        if let Some(app) = requested_window.clone() {
            let fresh = self.backend.capture_window(&app)?;
            let image = scale_to_max_edge(fresh.image, max_edge, false);
            let frame = Frame {
                image_width: image.width() as f64,
                image_height: image.height() as f64,
                bounds: fresh.bounds,
            };
            let jpeg = encode_jpeg(&image)?;
            let image_b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
            self.frame_app = Some(app.clone());
            if string_value(req, "app").is_some() {
                self.ax_app = Some(app);
            }
            return Ok(self.capture_response(false, frame, image_b64));
        }

        if let Some(generation) = self.backend.frame_generation() {
            if let Some(entry) = self.screenshot_cache.get(&max_edge) {
                if entry.generation == generation {
                    let frame = entry.frame;
                    let image_b64 = entry.image_b64.clone();
                    self.frame_app = None;
                    return Ok(self.capture_response(false, frame, image_b64));
                }
            }
        }

        let scaled = match self.backend.capture_scaled(max_edge) {
            Some(result) => result?,
            None => {
                let fresh = self.backend.capture()?;
                let image = scale_to_max_edge(fresh.image, max_edge, false);
                ScaledCapture {
                    image,
                    bounds: fresh.bounds,
                }
            }
        };
        let frame = Frame {
            image_width: scaled.image.width() as f64,
            image_height: scaled.image.height() as f64,
            bounds: scaled.bounds,
        };
        let jpeg = encode_jpeg(&scaled.image)?;
        let image_b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
        if let Some(generation) = self.backend.frame_generation() {
            self.screenshot_cache
                .retain(|_, entry| entry.generation == generation);
            if !self.screenshot_cache.contains_key(&max_edge)
                && self.screenshot_cache.len() >= MAX_SCREENSHOT_CACHE_ENTRIES
            {
                if let Some(key) = self.screenshot_cache.keys().next().copied() {
                    self.screenshot_cache.remove(&key);
                }
            }
            self.screenshot_cache.insert(
                max_edge,
                CachedScreenshot {
                    generation,
                    image_b64: image_b64.clone(),
                    frame,
                },
            );
        }
        self.frame_app = None;
        Ok(self.capture_response(false, frame, image_b64))
    }

    fn wants_directed_input(&self, req: &Value) -> bool {
        !matches!(
            string_value(req, "input")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase()
                .as_str(),
            "system" | "foreground" | "hid"
        )
    }

    fn input_target_app(&self, req: &Value) -> Option<String> {
        string_value(req, "app").or_else(|| self.ax_app.clone())
    }

    fn record_input_target(&mut self, req: &Value) {
        if let Some(app) = string_value(req, "app") {
            if !app.trim().is_empty() {
                self.ax_app = Some(app);
            }
        }
    }

    fn ensure_directed_controllable(
        &mut self,
        target_app: Option<&str>,
    ) -> Result<(), HelperError> {
        if let Some(app) = target_app {
            if !app_selector_is_futureos(app) {
                return Ok(());
            }
        }
        self.ensure_controllable()
    }

    fn click_command(
        &mut self,
        req: &Value,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self
                .backend
                .click_directed(x, y, button, count, app.as_deref())?
            {
                self.record_input_target(req);
                return Ok(());
            }
        }
        self.ensure_controllable()?;
        self.backend.click(x, y, button, count)?;
        self.record_input_target(req);
        Ok(())
    }

    fn drag_command(
        &mut self,
        req: &Value,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    ) -> Result<(), HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self.backend.drag_directed(x1, y1, x2, y2, app.as_deref())? {
                self.record_input_target(req);
                return Ok(());
            }
        }
        self.ensure_controllable()?;
        self.backend.drag(x1, y1, x2, y2)?;
        self.record_input_target(req);
        Ok(())
    }

    fn scroll_command(
        &mut self,
        req: &Value,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
    ) -> Result<(), HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self
                .backend
                .scroll_directed(point, dy, dx, app.as_deref())?
            {
                self.record_input_target(req);
                return Ok(());
            }
        }
        self.ensure_controllable()?;
        self.backend.scroll(point, dy, dx)?;
        self.record_input_target(req);
        Ok(())
    }

    fn type_command(&mut self, req: &Value, text: &str) -> Result<(), HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self.backend.type_directed(text, app.as_deref())? {
                self.record_input_target(req);
                return Ok(());
            }
        }
        self.ensure_controllable()?;
        self.backend.type_text(text)?;
        self.record_input_target(req);
        Ok(())
    }

    fn key_command(&mut self, req: &Value, combo: &str) -> Result<(), HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self.backend.key_directed(combo, app.as_deref())? {
                self.record_input_target(req);
                return Ok(());
            }
        }
        self.ensure_controllable()?;
        self.backend.key(combo)?;
        self.record_input_target(req);
        Ok(())
    }

    fn capture_response(&mut self, zoom: bool, frame: Frame, image_b64: String) -> Value {
        self.frame = Some(frame);
        let width = frame.image_width as u32;
        let height = frame.image_height as u32;
        let text = if zoom {
            format!(
                "Zoomed screenshot attached: {width}x{height} pixels. Coordinates for the next action are integer pixels in THIS zoomed image, origin (0,0) at the top-left. Action=screenshot returns the full-screen frame."
            )
        } else {
            format!(
                "Screenshot attached: {width}x{height} pixels. Coordinates for the next action are integer pixels in THIS image, origin (0,0) at the top-left."
            )
        };
        json!({
            "ok": true,
            "text": text,
            "image": image_b64,
            "imageWidth": width,
            "imageHeight": height,
            "frontmost": self.backend.frontmost().unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0})),
            "screenPoints": {
                "width": frame.bounds.width.round() as i64,
                "height": frame.bounds.height.round() as i64,
            },
        })
    }

    fn ensure_controllable(&mut self) -> Result<(), HelperError> {
        let frontmost = self.backend.frontmost()?;
        if let Some(reason) = blocked_frontmost_reason(&frontmost) {
            return Err(HelperError::new("blocked_app", reason));
        }
        Ok(())
    }

    fn point_for_latest_frame(
        &self,
        req: &Value,
        x_key: &str,
        y_key: &str,
    ) -> Result<(f64, f64), HelperError> {
        let frame = self.frame.ok_or_else(|| {
            HelperError::new(
                "no_screenshot",
                "No screenshot frame is active. Call action=screenshot before sending pointer coordinates.",
            )
        })?;
        let x = number_value(req, x_key).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("{x_key} and {y_key} are required pixels in the latest screenshot"),
            )
        })?;
        let y = number_value(req, y_key).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("{x_key} and {y_key} are required pixels in the latest screenshot"),
            )
        })?;
        if x < 0.0 || y < 0.0 || x > frame.image_width + 0.001 || y > frame.image_height + 0.001 {
            return Err(HelperError::new(
                "coords_out_of_bounds",
                format!(
                    "Coordinates ({},{}) are outside the latest screenshot {}x{} pixels.",
                    x as i64, y as i64, frame.image_width as i64, frame.image_height as i64
                ),
            ));
        }
        let sx = frame.bounds.x + x * frame.bounds.width / frame.image_width;
        let sy = frame.bounds.y + y * frame.bounds.height / frame.image_height;
        Ok((sx, sy))
    }
}

fn scale_to_max_edge(image: RgbaImage, max_edge: u32, allow_upscale: bool) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return image;
    }
    let (nw, nh) = scaled_dimensions(w, h, max_edge, allow_upscale);
    if nw == w && nh == h {
        image
    } else if nw <= w && nh <= h {
        // Screenshots are downscaled by an integer-ish factor. Area averaging
        // (thumbnail) is both faster than a Lanczos kernel and avoids aliasing
        // thin UI strokes; it is the common path for full-screen captures.
        image::imageops::thumbnail(&image, nw, nh)
    } else {
        // Zoom can upscale a small crop; use a smooth filter for that path.
        resize(&image, nw, nh, FilterType::CatmullRom)
    }
}

fn encode_jpeg(image: &RgbaImage) -> Result<Vec<u8>, HelperError> {
    let width = u16::try_from(image.width()).map_err(|_| {
        HelperError::new("capture_failed", "screenshot is too wide to encode as JPEG")
    })?;
    let height = u16::try_from(image.height()).map_err(|_| {
        HelperError::new("capture_failed", "screenshot is too tall to encode as JPEG")
    })?;
    let mut out = Vec::new();
    let encoder = JpegEncoder::new(&mut out, JPEG_QUALITY);
    // jpeg-encoder uses SIMD AVX2 when available and defaults to 4:2:0 at
    // this quality; it encodes RGBA directly roughly 2.5-3x faster than the
    // scalar image crate encoder that used to dominate screenshot latency.
    encoder
        .encode(image.as_raw(), width, height, ColorType::Rgba)
        .map_err(|e| {
            HelperError::new(
                "capture_failed",
                format!("could not encode screenshot as JPEG: {e}"),
            )
        })?;
    Ok(out)
}

fn number_value(req: &Value, key: &str) -> Option<f64> {
    match req.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn string_value(req: &Value, key: &str) -> Option<String> {
    match req.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Whether a frontmost-application payload identifies FutureOS or this helper,
/// which must never be controlled by Computer Use.
fn app_selector_is_futureos(app: &str) -> bool {
    let lower = app.to_ascii_lowercase();
    lower.contains("futureos") || lower.contains("future-computer-use")
}

pub fn blocked_frontmost_reason(frontmost: &Value) -> Option<String> {
    let app = frontmost.get("app").and_then(Value::as_str).unwrap_or("");
    let bundle = frontmost
        .get("bundleId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let app_lower = app.to_ascii_lowercase();
    let bundle_lower = bundle.to_ascii_lowercase();
    let blocked = bundle_lower.starts_with("com.futureos.")
        || bundle_lower.starts_with("cn.futureos.")
        || bundle_lower == "futureos"
        || bundle_lower == "futureos.exe"
        || bundle_lower.starts_with("future-computer-use-helper")
        || bundle_lower.starts_with("future-computer-")
        || app_lower == "futureos"
        || app_lower == "futureos.exe"
        || app_lower.starts_with("futureos computer use")
        || app_lower.starts_with("future-computer-use-helper")
        || app_lower.starts_with("future-computer-");
    if blocked {
        let name = if app.is_empty() { bundle } else { app };
        return Some(format!(
            "Computer Use will not control FutureOS itself ({name}). Bring the target application to the front first."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
    use crate::protocol::Permissions;
    use image::RgbaImage;

    struct FakeBackend {
        width: u32,
        height: u32,
        color: [u8; 4],
        front: Value,
        clicks: Vec<(f64, f64, MouseButton, u32)>,
        typed: String,
        fail_front: bool,
        generation: u64,
        captures: usize,
        window_captures: usize,
        waits: Vec<u32>,
        ax_invoked: Vec<String>,
        ax_selected: Vec<String>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                width: 400,
                height: 200,
                color: [255, 0, 0, 255],
                front: json!({"app": "TextEdit", "bundleId": "com.apple.TextEdit", "pid": 7}),
                clicks: Vec::new(),
                typed: String::new(),
                fail_front: false,
                generation: 1,
                captures: 0,
                window_captures: 0,
                waits: Vec::new(),
                ax_invoked: Vec::new(),
                ax_selected: Vec::new(),
            }
        }
    }

    impl Backend for FakeBackend {
        fn platform(&self) -> &'static str {
            "fake"
        }

        fn status(&mut self) -> Result<StatusInfo, HelperError> {
            Ok(StatusInfo {
                permissions: Permissions {
                    screen_recording: true,
                    accessibility: true,
                    secure_input: false,
                },
                screen_width: self.width as i32,
                screen_height: self.height as i32,
            })
        }

        fn frontmost(&mut self) -> Result<Value, HelperError> {
            if self.fail_front {
                Err(HelperError::new("front_failed", "no foreground"))
            } else {
                Ok(self.front.clone())
            }
        }

        fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
            self.captures += 1;
            let image = RgbaImage::from_pixel(self.width, self.height, image::Rgba(self.color));
            Ok(CapturedFrame {
                image,
                bounds: ScreenBounds {
                    x: 0.0,
                    y: 0.0,
                    width: self.width as f64,
                    height: self.height as f64,
                },
            })
        }

        fn capture_window(&mut self, _app: &str) -> Result<CapturedFrame, HelperError> {
            self.window_captures += 1;
            let image = RgbaImage::from_pixel(120, 80, image::Rgba(self.color));
            Ok(CapturedFrame {
                image,
                bounds: ScreenBounds {
                    x: 10.0,
                    y: 20.0,
                    width: 120.0,
                    height: 80.0,
                },
            })
        }

        fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
            self.waits.push(timeout_ms);
            false
        }

        fn frame_generation(&self) -> Option<u64> {
            Some(self.generation)
        }

        fn click(
            &mut self,
            x: f64,
            y: f64,
            button: MouseButton,
            count: u32,
        ) -> Result<(), HelperError> {
            self.clicks.push((x, y, button, count));
            Ok(())
        }

        fn drag(&mut self, _x1: f64, _y1: f64, _x2: f64, _y2: f64) -> Result<(), HelperError> {
            Ok(())
        }

        fn scroll(
            &mut self,
            _point: Option<(f64, f64)>,
            _dy: i32,
            _dx: i32,
        ) -> Result<(), HelperError> {
            Ok(())
        }

        fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
            self.typed.push_str(text);
            Ok(())
        }

        fn key(&mut self, _combo: &str) -> Result<(), HelperError> {
            Ok(())
        }

        fn ax_available(&self) -> bool {
            true
        }

        fn ax_tree(
            &mut self,
            _app: Option<&str>,
            _max_elements: usize,
            _max_depth: usize,
        ) -> Result<AxTree, HelperError> {
            Ok(AxTree {
                app: json!({"app": "Fake", "bundleId": "fake", "pid": 7}),
                window_title: "Fake Window".into(),
                lines: vec![
                    "window \"Fake Window\"".into(),
                    "  [0] button \"OK\"".into(),
                ],
                element_count: 2,
                actionable_count: 1,
                truncated: false,
            })
        }

        fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
            self.ax_invoked.push(id.to_string());
            Ok(format!("button [{id}] with AXPress"))
        }

        fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
            self.ax_selected.push(id.to_string());
            Ok(format!("row [{id}]"))
        }
    }

    #[test]
    fn screenshot_scales_and_click_maps_back_to_screen_coordinates() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(shot["ok"], true);
        assert_eq!(shot["imageWidth"], 200);
        assert_eq!(shot["imageHeight"], 100);
        assert!(shot["image"].as_str().unwrap().starts_with("/9j/"));

        let click = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        assert_eq!(click["ok"], true);
        // 200x100 screenshot of 400x200 screen: center maps back to (200, 100).
        let (x, y, button, count) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
        assert_eq!(button, MouseButton::Left);
        assert_eq!(count, 1);
    }

    #[test]
    fn coordinates_require_a_screenshot_and_must_be_in_bounds() {
        let mut app = App::new(FakeBackend::new());
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["code"], "no_screenshot");

        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({"command": "click", "x": 999, "y": 10}));
        assert_eq!(out["code"], "coords_out_of_bounds");
    }

    #[test]
    fn zoom_replaces_the_coordinate_frame_with_zoomed_pixels() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let zoom = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 400
        }));
        assert_eq!(zoom["ok"], true);
        assert_eq!(zoom["imageWidth"], 400);
        assert_eq!(zoom["imageHeight"], 200);

        let _ = app.handle_request(&json!({"command": "click", "x": 200, "y": 100}));
        let (x, y, _, _) = app.backend.clicks[0];
        // Region (0..100, 0..50) of the 200x100 frame maps to (0..200, 0..100)
        // screen coordinates; the zoomed center is its center.
        assert_eq!((x, y), (100.0, 50.0));
    }

    #[test]
    fn futureos_and_helper_windows_are_blocked() {
        let mut app = App::new(FakeBackend::new());
        app.backend.front =
            json!({"app": "FutureOS", "bundleId": "com.futureos.desktop", "pid": 1});
        let out = app.handle_request(&json!({"command": "screenshot"}));
        assert_eq!(out["ok"], true);
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["ok"], false);
        assert_eq!(click["code"], "blocked_app");
        assert!(click["error"].as_str().unwrap().contains("FutureOS itself"));

        app.backend.front =
            json!({"app": "cn.futureos.mobile", "bundleId": "cn.futureos.mobile", "pid": 2});
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["code"], "blocked_app");
    }

    #[test]
    fn status_and_unknown_commands_keep_protocol_shape() {
        let mut app = App::new(FakeBackend::new());
        let status = app.handle_request(&json!({"command": "status"}));
        assert_eq!(status["ok"], true);
        assert_eq!(status["protocol"], 1);
        assert_eq!(status["platform"], "fake");
        assert_eq!(status["permissions"]["screenRecording"], true);
        assert_eq!(status["screen"]["width"], 400);

        let unknown = app.handle_request(&json!({"command": "nope"}));
        assert_eq!(unknown["ok"], false);
        assert_eq!(unknown["code"], "unknown_command");

        let bad = app.handle_line("not json");
        assert_eq!(bad["code"], "bad_json");
    }

    #[test]
    fn tree_invoke_select_and_input_refresh_share_ax_protocol() {
        let mut app = App::new(FakeBackend::new());
        let tree = app.handle_request(&json!({"command": "tree"}));
        assert_eq!(tree["ok"], true, "{tree}");
        assert_eq!(tree["actionableCount"], 1);
        assert!(tree["text"].as_str().unwrap().contains("[0] button"));
        assert!(tree["text"]
            .as_str()
            .unwrap()
            .contains("Accessibility tree for Fake"));

        let invoked = app.handle_request(&json!({"command": "invoke", "id": "0"}));
        assert_eq!(invoked["ok"], true, "{invoked}");
        assert_eq!(app.backend.ax_invoked, vec!["0"]);
        assert!(invoked["text"]
            .as_str()
            .unwrap()
            .starts_with("Invoked button [0] with AXPress."));
        assert!(invoked["text"]
            .as_str()
            .unwrap()
            .contains("Accessibility tree"));

        let quiet = app.handle_request(&json!({
            "command": "invoke", "id": "0", "refreshTree": false
        }));
        assert_eq!(quiet["text"], "Invoked button [0] with AXPress.");

        let selected = app.handle_request(&json!({"command": "select", "id": "0"}));
        assert_eq!(selected["ok"], true, "{selected}");
        assert_eq!(app.backend.ax_selected, vec!["0"]);
        assert!(selected["text"]
            .as_str()
            .unwrap()
            .starts_with("Selected row [0]."));

        let typed = app.handle_request(&json!({
            "command": "type", "text": "hi", "refreshTree": true
        }));
        assert_eq!(typed["ok"], true, "{typed}");
        assert!(typed["text"]
            .as_str()
            .unwrap()
            .starts_with("Typed 2 characters."));
        assert!(typed["text"].as_str().unwrap().contains("[0] button"));

        let pressed = app.handle_request(&json!({
            "command": "key", "key": "return", "refreshTree": true
        }));
        assert_eq!(pressed["ok"], true, "{pressed}");
        assert!(pressed["text"]
            .as_str()
            .unwrap()
            .starts_with("Pressed return."));
        assert!(pressed["text"].as_str().unwrap().contains("[0] button"));
    }

    #[test]
    fn batch_supports_invoke_select_and_final_ax_refresh() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "refreshTree": true,
            "actions": [
                {"command": "invoke", "id": "0"},
                {"command": "select", "id": "0"},
                {"command": "wait", "ms": 1}
            ]
        }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["actionsRun"], 3);
        assert_eq!(app.backend.ax_invoked, vec!["0"]);
        assert_eq!(app.backend.ax_selected, vec!["0"]);
        assert!(out["text"].as_str().unwrap().contains("ok (3 actions)."));
        assert!(out["text"].as_str().unwrap().contains("[0] button"));

        let bad = app.handle_request(&json!({
            "command": "batch",
            "actions": [{"command": "invoke"}]
        }));
        assert_eq!(bad["code"], "bad_request");
        assert!(bad["error"].as_str().unwrap().contains("requires an `id`"));
    }

    #[test]
    fn wait_is_bounded_and_shutdown_sets_flag() {
        let mut app = App::new(FakeBackend::new());
        let waited = app.handle_request(&json!({"command": "wait", "ms": 1}));
        assert_eq!(waited["ok"], true);
        assert_eq!(waited["waitedMs"], 1);
        let shutdown = app.handle_request(&json!({"command": "shutdown"}));
        assert_eq!(shutdown["ok"], true);
        assert!(app.exit_requested);
    }

    #[test]
    fn screenshot_waits_for_new_frame_and_reuses_cached_jpeg() {
        let mut app = App::new(FakeBackend::new());
        let first = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "waitForNewFrameMs": 50
        }));
        assert_eq!(first["ok"], true);
        assert_eq!(app.backend.waits, vec![50]);
        assert_eq!(app.backend.captures, 1);

        let second = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "waitForNewFrameMs": 50
        }));
        assert_eq!(second["ok"], true);
        assert_eq!(second["image"], first["image"]);
        assert_eq!(app.backend.waits, vec![50, 50]);
        // Same generation and size: returned from cache, no capture/encode.
        assert_eq!(app.backend.captures, 1);

        // Different maxWidth needs its own scaled capture and cache entry.
        let small = app.handle_request(&json!({"command": "screenshot", "maxWidth": 100}));
        assert_eq!(small["ok"], true);
        assert_eq!(small["imageWidth"], 100);
        assert_eq!(app.backend.captures, 2);

        let again = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(again["ok"], true);
        assert_eq!(again["image"], first["image"]);
        assert_eq!(app.backend.captures, 2);

        // A new desktop frame invalidates the cached bytes.
        app.backend.generation += 1;
        app.backend.color = [0, 255, 0, 255];
        let changed = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(changed["ok"], true);
        assert_ne!(changed["image"], first["image"]);
        assert_eq!(app.backend.captures, 3);
    }

    #[test]
    fn cached_screenshot_restores_full_frame_after_zoom() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let zoom = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 200
        }));
        assert_eq!(zoom["ok"], true);
        assert_eq!(zoom["imageWidth"], 200);

        let cached = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(cached["ok"], true);
        assert_eq!(cached["imageWidth"], 200);
        assert_eq!(cached["imageHeight"], 100);

        let _ = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        let (x, y, _, _) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
    }

    #[test]
    fn batch_runs_actions_in_order_against_one_frame() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 100, "y": 50},
                {"command": "type", "text": "hi"},
                {"command": "wait", "ms": 1},
                {"command": "key", "key": "pageup"}
            ]
        }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["actionsRun"], 4);
        assert_eq!(app.backend.clicks.len(), 1);
        let (x, y, button, count) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
        assert_eq!(button, MouseButton::Left);
        assert_eq!(count, 1);
        assert_eq!(app.backend.typed, "hi");
        // No screenshot is captured per sub-action.
        assert_eq!(app.backend.captures, 1);
    }

    #[test]
    fn batch_requires_frame_and_names_the_failing_step() {
        let mut app = App::new(FakeBackend::new());
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [{"command": "click", "x": 10, "y": 10}]
        }));
        assert_eq!(out["ok"], false);
        assert_eq!(out["code"], "no_screenshot");
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("Action=batch item 1"),
            "{out}"
        );

        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 10, "y": 10},
                {"command": "click", "x": 999, "y": 10}
            ]
        }));
        assert_eq!(out["ok"], false);
        assert_eq!(out["code"], "coords_out_of_bounds");
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("Action=batch item 2"),
            "{out}"
        );
    }

    #[test]
    fn batch_refuses_bad_shape_nested_capture_and_wait_overflow_before_running() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));

        for bad in [
            json!({"command": "batch"}),
            json!({"command": "batch", "actions": []}),
            json!({"command": "batch", "actions": ["click"]}),
        ] {
            let out = app.handle_request(&bad);
            assert_eq!(out["ok"], false, "{bad} -> {out}");
            assert_eq!(out["code"], "bad_request");
        }

        let too_many: Vec<Value> = (0..33)
            .map(|_| json!({"command": "click", "x": 10, "y": 10}))
            .collect();
        let out = app.handle_request(&json!({"command": "batch", "actions": too_many}));
        assert_eq!(out["code"], "bad_request");
        assert!(
            out["error"].as_str().unwrap().contains("at most 32"),
            "{out}"
        );

        for forbidden in ["screenshot", "zoom", "batch", "nope"] {
            let out = app.handle_request(&json!({
                "command": "batch",
                "actions": [
                    {"command": "click", "x": 10, "y": 10},
                    {"command": forbidden}
                ]
            }));
            assert_eq!(out["ok"], false, "{forbidden}");
            assert_eq!(out["code"], "bad_request");
            let error = out["error"].as_str().unwrap();
            assert!(error.contains("Action=batch item 2"), "{error}");
            assert!(error.contains("not allowed inside a batch"), "{error}");
        }
        // Validation is upfront: the valid first item must not have run.
        assert!(app.backend.clicks.is_empty());
        assert!(app.backend.typed.is_empty());

        let started = std::time::Instant::now();
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "wait", "ms": 9000},
                {"command": "wait", "ms": 9000}
            ]
        }));
        assert_eq!(out["code"], "bad_request");
        assert!(out["error"].as_str().unwrap().contains("15000"), "{out}");
        assert!(started.elapsed().as_millis() < 1000);
    }

    #[test]
    fn window_screenshot_and_zoom_reuse_window_source() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({
            "command": "screenshot",
            "app": "Calculator",
            "maxWidth": 60
        }));
        assert_eq!(shot["ok"], true, "{shot}");
        assert_eq!(app.backend.window_captures, 1);
        assert_eq!(app.backend.captures, 0);
        assert_eq!(shot["screenPoints"]["width"], 120);
        assert_eq!(shot["screenPoints"]["height"], 80);

        let zoom = app.handle_request(&json!({
            "command": "zoom",
            "x": 0,
            "y": 0,
            "w": 30,
            "h": 20,
            "maxWidth": 120
        }));
        assert_eq!(zoom["ok"], true, "{zoom}");
        assert_eq!(app.backend.window_captures, 2);
        assert_eq!(app.backend.captures, 0);

        let full = app.handle_request(&json!({"command": "screenshot", "maxWidth": 100}));
        assert_eq!(full["ok"], true, "{full}");
        assert_eq!(app.backend.captures, 1);
        assert_eq!(full["screenPoints"]["width"], 400);
    }
}
