//! Deterministic component benchmark for the native Computer Use helper.
//!
//! Drives the real `App` request dispatcher with an in-process mock backend:
//! no desktop, display server, permissions or model are required.  Every
//! scenario prints raw per-iteration wall-clock samples (nanoseconds) plus
//! correctness checks as one JSON document on stdout.  `bench.py` turns that
//! into a summarized report and compares candidate/baseline runs.

use future_computer_use_helper::backend::{ax_line, scaled_dimensions, AxNode, AxTree};
use future_computer_use_helper::{
    App, Backend, CapturedFrame, HelperError, MouseButton, Permissions, ScreenBounds, StatusInfo,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

const ROLES: [&str; 8] = [
    "window",
    "group",
    "button",
    "textfield",
    "checkbox",
    "row",
    "static",
    "menu",
];

struct MockInner {
    width: u32,
    height: u32,
    nodes: Vec<AxNode>,
    image: Option<Arc<image::RgbaImage>>,
    generation: u64,
    advance_frames: bool,
    front: Value,
    clicks: usize,
    drags: usize,
    scrolls: usize,
    typed_chars: usize,
    keys: usize,
    invokes: usize,
    backend_actions: usize,
    fail_capture: bool,
}

#[derive(Clone)]
struct MockBackend {
    state: Rc<RefCell<MockInner>>,
}

impl MockBackend {
    fn from_state(state: Rc<RefCell<MockInner>>) -> Self {
        Self { state }
    }
}

fn make_nodes(count: usize) -> Vec<AxNode> {
    (0..count)
        .map(|i| {
            let depth = if i == 0 { 0 } else { ((i % 14) / 2).min(7) };
            let mut node = AxNode::new(depth, ROLES[i % ROLES.len()]);
            if i % 3 == 0 || i < 4 {
                node.id = Some((1000 + i).to_string());
            }
            node.title = Some(format!("Item {i}"));
            if i % 5 == 0 {
                node.value = Some(format!("value-{}", i % 17));
            }
            if i % 11 == 0 {
                node.description = Some(format!("description {i}"));
            }
            if i % 13 == 0 {
                node.focused = true;
            }
            if i % 17 == 0 {
                node.automation_id = Some(format!("Auto{i}"));
                node.class_name = Some("BenchControl".into());
                node.patterns = vec!["Invoke".into(), "Value".into()];
            }
            if i % 19 == 0 {
                node.enabled = false;
            }
            node
        })
        .collect()
}

fn ax_state(count: usize) -> Rc<RefCell<MockInner>> {
    Rc::new(RefCell::new(MockInner {
        width: 400,
        height: 200,
        nodes: make_nodes(count),
        image: None,
        generation: 1,
        advance_frames: false,
        front: json!({"app": "BenchApp", "bundleId": "com.future.bench", "pid": 4242}),
        clicks: 0,
        drags: 0,
        scrolls: 0,
        typed_chars: 0,
        keys: 0,
        invokes: 0,
        backend_actions: 0,
        fail_capture: false,
    }))
}

fn synthetic_image(width: u32, height: u32) -> image::RgbaImage {
    // Deterministic UI-like synthetic desktop: gradient background, coarse
    // blocks, a few sharp edges and mild text-like texture so JPEG work is
    // representative without being random between runs.
    let mut buf = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for y in 0..height {
        let gy = ((y * 255) / height.max(1)) as u8;
        let block_y = y / 90;
        for x in 0..width {
            let gx = ((x * 255) / width.max(1)) as u8;
            let block = (block_y + x / 160) % 5;
            let mut r = (gx as u32 / 2 + block * 36).min(255) as u8;
            let mut g = (gy as u32 / 2 + (4 - block) * 28).min(255) as u8;
            let mut b = (gx ^ gy) / 2 + 40;
            // Thin window borders and text-like horizontal strokes.
            if x % 160 == 0 || y % 90 == 0 {
                r = r.saturating_add(35);
                g = g.saturating_add(35);
                b = b.saturating_add(35);
            }
            if y % 90 > 40 && y % 90 < 46 && x % 40 < 24 {
                r /= 3;
                g /= 3;
                b /= 3;
            }
            let noise = ((x.wrapping_mul(31) ^ y.wrapping_mul(17)) & 0x1f) as u8;
            buf.extend_from_slice(&[
                r.saturating_add(noise / 4),
                g.saturating_add(noise / 4),
                b.saturating_add(noise / 4),
                255,
            ]);
        }
    }
    image::RgbaImage::from_raw(width, height, buf).expect("synthetic image buffer")
}

fn screen_state(width: u32, height: u32) -> Rc<RefCell<MockInner>> {
    Rc::new(RefCell::new(MockInner {
        width,
        height,
        nodes: make_nodes(32),
        image: Some(Arc::new(synthetic_image(width, height))),
        generation: 1,
        advance_frames: true,
        front: json!({"app": "BenchApp", "bundleId": "com.future.bench", "pid": 4242}),
        clicks: 0,
        drags: 0,
        scrolls: 0,
        typed_chars: 0,
        keys: 0,
        invokes: 0,
        backend_actions: 0,
        fail_capture: false,
    }))
}

impl Backend for MockBackend {
    fn platform(&self) -> &'static str {
        "bench-mock"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let state = self.state.borrow();
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: state.width as i32,
            screen_height: state.height as i32,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        Ok(self.state.borrow().front.clone())
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        let (image, width, height, fail) = {
            let mut state = self.state.borrow_mut();
            if state.fail_capture {
                (None, state.width, state.height, true)
            } else {
                state.generation = state.generation.wrapping_add(1);
                let image = match &state.image {
                    Some(image) => (**image).clone(),
                    None => image::RgbaImage::from_pixel(
                        state.width,
                        state.height,
                        image::Rgba([40, 80, 120, 255]),
                    ),
                };
                (Some(image), state.width, state.height, false)
            }
        };
        if fail {
            return Err(HelperError::new(
                "capture_failed",
                "bench mock capture failure",
            ));
        }
        Ok(CapturedFrame {
            image: image.expect("captured image"),
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn poll_frame(&mut self) {
        let mut state = self.state.borrow_mut();
        if state.advance_frames {
            state.generation = state.generation.wrapping_add(1);
        }
    }

    fn frame_generation(&self) -> Option<u64> {
        Some(self.state.borrow().generation)
    }

    fn click(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
    ) -> Result<(), HelperError> {
        let mut state = self.state.borrow_mut();
        state.clicks += 1;
        state.backend_actions += 1;
        Ok(())
    }

    fn drag(&mut self, _x1: f64, _y1: f64, _x2: f64, _y2: f64) -> Result<(), HelperError> {
        let mut state = self.state.borrow_mut();
        state.drags += 1;
        state.backend_actions += 1;
        Ok(())
    }

    fn scroll(
        &mut self,
        _point: Option<(f64, f64)>,
        _dy: i32,
        _dx: i32,
    ) -> Result<(), HelperError> {
        let mut state = self.state.borrow_mut();
        state.scrolls += 1;
        state.backend_actions += 1;
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        let mut state = self.state.borrow_mut();
        state.typed_chars += text.chars().count();
        state.backend_actions += 1;
        Ok(())
    }

    fn key(&mut self, _combo: &str) -> Result<(), HelperError> {
        let mut state = self.state.borrow_mut();
        state.keys += 1;
        state.backend_actions += 1;
        Ok(())
    }

    fn ax_available(&self) -> bool {
        true
    }

    fn ax_tree(
        &mut self,
        _app: Option<&str>,
        max_elements: usize,
        _max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        let state = self.state.borrow();
        let take = state.nodes.len().min(max_elements);
        let nodes = &state.nodes[..take];
        let lines: Vec<String> = nodes.iter().map(ax_line).collect();
        let actionable = nodes.iter().filter(|node| node.id.is_some()).count();
        Ok(AxTree {
            app: json!({"app": "BenchApp", "bundleId": "com.future.bench", "pid": 4242}),
            window_title: "Bench Window".into(),
            lines,
            element_count: nodes.len(),
            actionable_count: actionable,
            truncated: take < state.nodes.len(),
        })
    }

    fn ax_tree_window(
        &mut self,
        app: Option<&str>,
        _window_id: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        self.ax_tree(app, max_elements, max_depth)
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        let mut state = self.state.borrow_mut();
        state.invokes += 1;
        state.backend_actions += 1;
        Ok(format!("button [{id}] with AXPress"))
    }

    fn directed_input_route(&self) -> &'static str {
        "background"
    }

    fn click_directed_window(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.click(x, y, button, count)?;
        Ok(true)
    }

    fn drag_directed_window(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.drag(x1, y1, x2, y2)?;
        Ok(true)
    }

    fn scroll_directed_window(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.scroll(point, dy, dx)?;
        Ok(true)
    }

    fn type_directed_window(
        &mut self,
        text: &str,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.type_text(text)?;
        Ok(true)
    }

    fn key_directed_window(
        &mut self,
        combo: &str,
        _app: Option<&str>,
        _window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.key(combo)?;
        Ok(true)
    }
}

fn bench_ax_render(
    name: &str,
    count: usize,
    show_diff: bool,
    warmup: usize,
    iterations: usize,
) -> Value {
    let state = ax_state(count);
    let mut app = App::new(MockBackend::from_state(state.clone()));
    let req = json!({
        "command": "tree",
        "app": "BenchApp",
        "maxElements": 2000,
        "maxDepth": 64,
        "showDiff": show_diff,
    });
    if show_diff {
        // Establish a comparable previous snapshot outside the timed loop.
        let _ = app.handle_request(&json!({
            "command": "tree",
            "app": "BenchApp",
            "maxElements": 2000,
            "maxDepth": 64,
            "showDiff": false,
        }));
    }
    let mut samples: Vec<u64> = Vec::with_capacity(iterations);
    let mut ok = true;
    let mut detail = String::from("ok");
    for i in 0..(warmup + iterations) {
        let mut expected_changed = false;
        let marker = format!("update-{i}");
        if show_diff {
            expected_changed = i % 4 != 3;
            if expected_changed {
                let idx = (i * 17 + 3) % count;
                state.borrow_mut().nodes[idx].title = Some(format!("Item {idx} {marker}"));
            }
        }
        let start = Instant::now();
        let response = app.handle_request(&req);
        let elapsed = start.elapsed().as_nanos() as u64;
        if i >= warmup {
            samples.push(elapsed);
        }
        if response["ok"] != true {
            ok = false;
            detail = format!("iteration {i}: response not ok: {response}");
            break;
        }
        if response["elementCount"].as_u64() != Some(count as u64) {
            ok = false;
            detail = format!("iteration {i}: unexpected elementCount {response}");
            break;
        }
        if response["truncated"] != false {
            ok = false;
            detail = format!("iteration {i}: unexpected truncation {response}");
            break;
        }
        if show_diff {
            if response["changed"].as_bool() != Some(expected_changed) {
                ok = false;
                detail = format!(
                    "iteration {i}: expected changed={expected_changed}, got {}",
                    response["changed"]
                );
                break;
            }
            let text = response["text"].as_str().unwrap_or("");
            if expected_changed {
                if !text.contains(&marker) {
                    ok = false;
                    detail = format!("iteration {i}: diff omitted marker {marker}");
                    break;
                }
            } else if !text.contains("No accessibility tree changes") {
                ok = false;
                detail = format!("iteration {i}: unchanged tree produced a diff: {text}");
                break;
            }
        } else if !response["text"]
            .as_str()
            .unwrap_or("")
            .contains(&format!("— {count} elements"))
        {
            ok = false;
            detail = format!("iteration {i}: header missing element count");
            break;
        }
    }
    json!({
        "name": name,
        "category": if show_diff { "ax_tree_diff" } else { "ax_tree_render" },
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "samples": samples,
        "ok": ok && samples.len() == iterations,
        "detail": detail,
        "metadata": {"nodes": count, "showDiff": show_diff},
    })
}

fn bench_screenshot(
    name: &str,
    width: u32,
    height: u32,
    max_width: u32,
    persist: bool,
    warmup: usize,
    iterations: usize,
) -> Value {
    let state = screen_state(width, height);
    let mut app = App::new(MockBackend::from_state(state.clone()));
    let req = json!({
        "command": "screenshot",
        "maxWidth": max_width,
        "persist": persist,
    });
    let (expected_w, expected_h) = scaled_dimensions(width, height, max_width, false);
    let mut samples: Vec<u64> = Vec::with_capacity(iterations);
    let mut ok = true;
    let mut detail = String::from("ok");
    for i in 0..(warmup + iterations) {
        let start = Instant::now();
        let response = app.handle_request(&req);
        let elapsed = start.elapsed().as_nanos() as u64;
        if i >= warmup {
            samples.push(elapsed);
        }
        if response["ok"] != true {
            ok = false;
            detail = format!("iteration {i}: response not ok: {response}");
            break;
        }
        if response["width"].as_u64() != Some(expected_w as u64)
            || response["height"].as_u64() != Some(expected_h as u64)
        {
            ok = false;
            detail = format!(
                "iteration {i}: expected {expected_w}x{expected_h}, got {}x{}",
                response["width"], response["height"]
            );
            break;
        }
        let image = response["image"].as_str().unwrap_or("");
        if !image.starts_with("/9j/") {
            ok = false;
            detail = format!("iteration {i}: image is not JPEG base64");
            break;
        }
        let text = response["text"].as_str().unwrap_or("");
        if persist {
            let path = match response["path"].as_str() {
                Some(path) => path,
                None => {
                    ok = false;
                    detail = format!("iteration {i}: persist=true did not return a path");
                    break;
                }
            };
            match std::fs::metadata(path) {
                Ok(meta) if meta.len() > 512 => {}
                other => {
                    ok = false;
                    detail = format!("iteration {i}: persisted file invalid at {path}: {other:?}");
                    break;
                }
            }
            if !text.contains("Saved image: ") {
                ok = false;
                detail = format!("iteration {i}: persist text missing Saved image");
                break;
            }
        } else {
            if response.get("path").is_some() || text.contains("Saved image: ") {
                ok = false;
                detail = format!("iteration {i}: persist=false returned a path");
                break;
            }
        }
    }
    json!({
        "name": name,
        "category": if persist { "screenshot_persist_on" } else { "screenshot_persist_off" },
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "samples": samples,
        "ok": ok && samples.len() == iterations,
        "detail": detail,
        "metadata": {
            "sourceWidth": width,
            "sourceHeight": height,
            "maxWidth": max_width,
            "outputWidth": expected_w,
            "outputHeight": expected_h,
            "persist": persist
        },
    })
}

fn batch_actions() -> Vec<Value> {
    let mut actions = Vec::with_capacity(32);
    for i in 0..12 {
        actions.push(json!({
            "command": "click",
            "x": 5 + ((i * 23) % 300),
            "y": 5 + ((i * 17) % 160),
        }));
    }
    for i in 0..4 {
        actions.push(json!({
            "command": "scroll",
            "x": 20 + i * 20,
            "y": 20 + i * 10,
            "dy": -120,
        }));
    }
    for _ in 0..4 {
        actions.push(json!({"command": "type", "text": "ab"}));
    }
    for _ in 0..4 {
        actions.push(json!({"command": "key", "key": "tab"}));
    }
    for i in 0..2 {
        actions.push(json!({"command": "invoke", "id": (1000 + i).to_string()}));
    }
    for _ in 0..2 {
        actions.push(json!({"command": "drag", "x1": 10, "y1": 10, "x2": 80, "y2": 60}));
    }
    for _ in 0..2 {
        actions.push(json!({"command": "double_click", "x": 40, "y": 40}));
    }
    for _ in 0..2 {
        actions.push(json!({"command": "wait", "ms": 0}));
    }
    assert_eq!(actions.len(), 32);
    actions
}

fn bench_batch(warmup: usize, iterations: usize) -> Value {
    let state = screen_state(1920, 1080);
    let mut app = App::new(MockBackend::from_state(state.clone()));
    let shot = app.handle_request(&json!({
        "command": "screenshot",
        "maxWidth": 320,
        "persist": false,
    }));
    assert_eq!(shot["ok"], true, "{shot}");
    let req = json!({
        "command": "batch",
        "actions": batch_actions(),
        "refreshTree": false,
    });
    let mut samples: Vec<u64> = Vec::with_capacity(iterations);
    let mut ok = true;
    let mut detail = String::from("ok");
    for i in 0..(warmup + iterations) {
        let before = state.borrow().backend_actions;
        let start = Instant::now();
        let response = app.handle_request(&req);
        let elapsed = start.elapsed().as_nanos() as u64;
        if i >= warmup {
            samples.push(elapsed);
        }
        let after = state.borrow().backend_actions;
        if response["ok"] != true || response["actionsRun"].as_u64() != Some(32) {
            ok = false;
            detail = format!("iteration {i}: unexpected batch response {response}");
            break;
        }
        if after - before != 30 {
            ok = false;
            detail = format!(
                "iteration {i}: expected 30 backend actions (2 waits have no backend call), got {}",
                after - before
            );
            break;
        }
    }
    json!({
        "name": "batch_32_actions",
        "category": "batch",
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "samples": samples,
        "ok": ok && samples.len() == iterations,
        "detail": detail,
        "metadata": {"actions": 32, "backendCalls": 30},
    })
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Value {
    json!({"name": name, "ok": ok, "detail": detail.into()})
}

fn correctness_checks() -> Vec<Value> {
    let mut checks = Vec::new();

    // 1. AX diff correctness: exact changed lines, unchanged lines omitted,
    // and an unchanged re-observation reports no change.
    {
        let state = ax_state(96);
        let mut app = App::new(MockBackend::from_state(state.clone()));
        let req = json!({
            "command": "tree",
            "app": "BenchApp",
            "maxElements": 2000,
            "maxDepth": 64,
            "showDiff": true,
        });
        let first = app.handle_request(&req);
        let first_ok = first["ok"] == true
            && first["changed"] == true
            && first["text"]
                .as_str()
                .unwrap_or("")
                .contains("No comparable previous tree; showing full tree.");
        checks.push(check(
            "ax_diff_initial_full_tree",
            first_ok,
            "first diff observation shows the full tree",
        ));

        let old_title = state.borrow().nodes[9].title.clone().unwrap_or_default();
        state.borrow_mut().nodes[9].title = Some("Changed Node Nine".into());
        let changed = app.handle_request(&req);
        let text = changed["text"].as_str().unwrap_or("");
        let diff_body = text
            .split("Changes since the previous accessibility tree")
            .nth(1)
            .and_then(|rest| rest.split_once(":\n").map(|(_, body)| body))
            .unwrap_or("");
        let diff_body = diff_body
            .split("\ntreeRevision:")
            .next()
            .unwrap_or(diff_body);
        let lines: Vec<&str> = diff_body.lines().filter(|l| !l.is_empty()).collect();
        let removed_ok = lines
            .iter()
            .any(|line| line.starts_with("- ") && line.contains(&old_title));
        let added_ok = lines
            .iter()
            .any(|line| line.starts_with("+ ") && line.contains("Changed Node Nine"));
        let untouched_absent = !diff_body.contains("Item 0 ") && !diff_body.contains("Item 95");
        let diff_ok = changed["ok"] == true
            && changed["changed"] == true
            && lines.len() == 2
            && removed_ok
            && added_ok
            && untouched_absent;
        checks.push(check(
            "ax_diff_reports_only_changed_lines",
            diff_ok,
            format!(
                "lines={}, removed_ok={removed_ok}, added_ok={added_ok}, untouched_absent={untouched_absent}",
                lines.len()
            ),
        ));

        let unchanged = app.handle_request(&req);
        let unchanged_ok = unchanged["ok"] == true
            && unchanged["changed"] == false
            && unchanged["text"]
                .as_str()
                .unwrap_or("")
                .contains("No accessibility tree changes");
        checks.push(check(
            "ax_diff_unchanged_detection",
            unchanged_ok,
            "identical re-observation reports changed=false",
        ));
    }

    // 2. Identical output across independent App instances (tree + JPEG).
    {
        let state_a = ax_state(300);
        let state_b = ax_state(300);
        let mut app_a = App::new(MockBackend::from_state(state_a));
        let mut app_b = App::new(MockBackend::from_state(state_b));
        let req = json!({
            "command": "tree",
            "app": "BenchApp",
            "maxElements": 2000,
            "maxDepth": 64,
        });
        let tree_a = app_a.handle_request(&req);
        let tree_b = app_b.handle_request(&req);
        let mut tree_a_content = tree_a.clone();
        let mut tree_b_content = tree_b.clone();
        let epoch_a = tree_a_content
            .as_object_mut()
            .and_then(|obj| obj.remove("helperEpoch"));
        let epoch_b = tree_b_content
            .as_object_mut()
            .and_then(|obj| obj.remove("helperEpoch"));
        checks.push(check(
            "ax_tree_identical_output",
            tree_a_content == tree_b_content
                && tree_a["ok"] == true
                && epoch_a.as_ref().is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                && epoch_b.as_ref().is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty())),
            "two App instances render identical tree content with per-instance helperEpoch metadata",
        ));

        let image = Arc::new(synthetic_image(1920, 1080));
        let screen_a = screen_state(1920, 1080);
        let screen_b = screen_state(1920, 1080);
        screen_a.borrow_mut().image = Some(image.clone());
        screen_b.borrow_mut().image = Some(image);
        let mut shot_a = App::new(MockBackend::from_state(screen_a));
        let mut shot_b = App::new(MockBackend::from_state(screen_b));
        let shot_req = json!({
            "command": "screenshot",
            "maxWidth": 640,
            "persist": false,
        });
        let a = shot_a.handle_request(&shot_req);
        let b = shot_b.handle_request(&shot_req);
        let mut a_content = a.clone();
        let mut b_content = b.clone();
        let shot_epoch_a = a_content
            .as_object_mut()
            .and_then(|obj| obj.remove("helperEpoch"));
        let shot_epoch_b = b_content
            .as_object_mut()
            .and_then(|obj| obj.remove("helperEpoch"));
        checks.push(check(
            "screenshot_identical_output",
            a["ok"] == true
                && b["ok"] == true
                && a["image"] == b["image"]
                && a["image"].as_str().unwrap_or("").starts_with("/9j/")
                && a["width"] == b["width"]
                && a["height"] == b["height"]
                && a["pixelWidth"] == b["pixelWidth"]
                && a["pixelHeight"] == b["pixelHeight"]
                && shot_epoch_a
                    .as_ref()
                    .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                && shot_epoch_b
                    .as_ref()
                    .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                && a["imageId"].as_str().is_some_and(|s| !s.is_empty())
                && b["imageId"].as_str().is_some_and(|s| !s.is_empty()),
            "two App instances produce byte-identical JPEG/base64 and dimensions with per-instance metadata",
        ));
    }

    // 3. Failure detection: protocol errors, bounds, batch validation, and
    // backend capture failures are surfaced rather than silently accepted.
    {
        let state = ax_state(16);
        let mut app = App::new(MockBackend::from_state(state.clone()));
        let no_frame = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        checks.push(check(
            "failure_click_without_screenshot",
            no_frame["ok"] == false && no_frame["code"] == "no_screenshot",
            format!("got {}", no_frame["code"]),
        ));
        let shot = app.handle_request(&json!({
            "command": "screenshot",
            "maxWidth": 200,
            "persist": false,
        }));
        checks.push(check(
            "failure_baseline_screenshot_succeeds",
            shot["ok"] == true,
            "reference screenshot for bounds checks",
        ));
        let out_of_bounds = app.handle_request(&json!({"command": "click", "x": 999, "y": 999}));
        checks.push(check(
            "failure_out_of_bounds_click",
            out_of_bounds["ok"] == false && out_of_bounds["code"] == "coords_out_of_bounds",
            format!("got {}", out_of_bounds["code"]),
        ));
        let bad_batch = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 10, "y": 10},
                {"command": "screenshot"}
            ]
        }));
        checks.push(check(
            "failure_batch_names_failing_step",
            bad_batch["ok"] == false
                && bad_batch["code"] == "bad_request"
                && bad_batch["error"].as_str().unwrap_or("").contains("item 2"),
            format!("got {}", bad_batch["error"]),
        ));
        let too_many: Vec<Value> = (0..33)
            .map(|_| json!({"command": "click", "x": 10, "y": 10}))
            .collect();
        let over = app.handle_request(&json!({"command": "batch", "actions": too_many}));
        checks.push(check(
            "failure_batch_too_many_actions",
            over["ok"] == false && over["code"] == "bad_request",
            format!("got {}", over["error"]),
        ));
        let bad_json = app.handle_line("{not json");
        checks.push(check(
            "failure_bad_json_line",
            bad_json["ok"] == false && bad_json["code"] == "bad_json",
            format!("got {}", bad_json["code"]),
        ));
        {
            let mut state = state.borrow_mut();
            state.advance_frames = true;
            state.fail_capture = true;
        }
        let failed_capture = app.handle_request(&json!({
            "command": "screenshot",
            "maxWidth": 200,
            "persist": false,
        }));
        checks.push(check(
            "failure_backend_capture_error",
            failed_capture["ok"] == false && failed_capture["code"] == "capture_failed",
            format!("got {}", failed_capture["code"]),
        ));
    }
    checks
}

fn parse_arg(args: &[String], name: &str, default: usize) -> usize {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .and_then(|pair| pair[1].parse::<usize>().ok())
        .unwrap_or(default)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Usage: cua_bench [--iterations N] [--warmup N]\n\
             Runs deterministic native Computer Use helper scenarios and prints JSON."
        );
        return;
    }
    let iterations = parse_arg(&args, "--iterations", 12).max(1);
    let warmup = parse_arg(&args, "--warmup", 3);

    // Keep persisted screenshots inside a deterministic per-run directory
    // when the caller did not provide FUTURE_HOME.
    let mut fallback_home = None;
    if std::env::var_os("FUTURE_HOME").is_none() {
        let dir = std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(format!(".cua-bench-home-{}", std::process::id()));
        std::env::set_var("FUTURE_HOME", &dir);
        fallback_home = Some(dir);
    }

    let checks = correctness_checks();
    let checks_ok = checks.iter().all(|entry| entry["ok"] == true);
    let scenarios = vec![
        bench_ax_render("ax_tree_300_render", 300, false, warmup, iterations),
        bench_ax_render("ax_tree_1000_render", 1000, false, warmup, iterations),
        bench_ax_render("ax_tree_300_diff", 300, true, warmup, iterations),
        bench_ax_render("ax_tree_1000_diff", 1000, true, warmup, iterations),
        bench_screenshot(
            "screenshot_4k_persist_off",
            3840,
            2160,
            2048,
            false,
            warmup,
            iterations,
        ),
        bench_screenshot(
            "screenshot_4k_persist_on",
            3840,
            2160,
            2048,
            true,
            warmup,
            iterations,
        ),
        bench_screenshot(
            "screenshot_4k_native_persist_off",
            3840,
            2160,
            3840,
            false,
            warmup,
            iterations,
        ),
        bench_batch(warmup, iterations),
    ];
    let scenarios_ok = scenarios.iter().all(|entry| entry["ok"] == true);
    let ok = checks_ok && scenarios_ok;

    let output = json!({
        "schema": "future.cua.component.v1",
        "benchmark": "computer-use-helper-native",
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "ok": ok,
        "checks": checks,
        "scenarios": scenarios,
    });
    println!(
        "{}",
        serde_json::to_string(&output).expect("serialize bench output")
    );

    if let Some(dir) = fallback_home {
        let _ = std::fs::remove_dir_all(dir);
    }
    if !ok {
        std::process::exit(1);
    }
}
