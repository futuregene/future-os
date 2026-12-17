//! The `computer` tool: screen observation plus mouse/keyboard actions.
//!
//! One tool with a small action enum is intentional. DeepSeek Flash 1214 was
//! validated with exactly this contract: coordinates are always integer pixels
//! in the latest screenshot, screenshot dimensions are stated next to the
//! image, and the tool result never echoes a second coordinate system.

use super::make_tool;
use crate::computer_use::{self, ObservationSlot};
use crate::types::AgentTool;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

tokio::task_local! {
    static OBSERVATION_SLOT: Arc<ObservationSlot>;
}

/// Run a computer tool invocation with the current run's observation slot.
/// When no slot is supplied (unit tests, direct handler calls), observations
/// are simply dropped after the text result is produced.
pub async fn with_observation_slot<F>(slot: Arc<ObservationSlot>, future: F) -> F::Output
where
    F: Future,
{
    OBSERVATION_SLOT.scope(slot, future).await
}

fn store_observation(caption: String, image_data_url: String) {
    let _ = OBSERVATION_SLOT.try_with(|slot| slot.store(caption, image_data_url));
}

pub fn computer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["screenshot", "zoom", "tree", "invoke", "click", "double_click", "right_click", "drag", "type", "key", "scroll", "wait", "batch"],
                "description": "Action to perform. On macOS, prefer `tree` (accessibility tree) then `invoke` for standard controls: it works in the background without moving the pointer or stealing focus. Pixel actions (`click`, `drag`, ...) use coordinates in the latest screenshot. Use `batch` to run several deterministic actions in one call."
            },
            "actions": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_BATCH_ACTIONS,
                "description": "For action=batch only: ordered actions executed in one call against the same coordinate frame. Each item has the shape of a single action (action plus its fields). Only click, double_click, right_click, drag, type, key, scroll, wait and (macOS) invoke are allowed inside; screenshot, zoom, tree and batch are not. Total wait may not exceed 15000 ms. One fresh screenshot is returned after the whole batch.",
                "items": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["click", "double_click", "right_click", "drag", "type", "key", "scroll", "wait", "invoke"]
                        },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "x1": { "type": "integer" },
                        "y1": { "type": "integer" },
                        "x2": { "type": "integer" },
                        "y2": { "type": "integer" },
                        "text": { "type": "string" },
                        "key": { "type": "string" },
                        "id": { "type": "string" },
                        "dy": { "type": "integer" },
                        "dx": { "type": "integer" },
                        "ms": { "type": "integer" }
                    },
                    "required": ["action"]
                }
            },
            "app": { "type": "string", "description": "Optional app selector for action=tree and action=screenshot: an application name (e.g. Calculator / 计算器), bundle id (com.apple.calculator), running PID, or .app path. A stopped app matching a bundle id/.app path is launched in the background. Omit to use the frontmost app (tree) or the full screen (screenshot)." },
            "id": { "type": "string", "description": "Element id from the latest action=tree result, for action=invoke (also allowed as a batch item)." },
            "maxElements": { "type": "integer", "description": "For action=tree: maximum accessibility elements to return (default 300, max 1000)." },
            "maxDepth": { "type": "integer", "description": "For action=tree: maximum accessibility tree depth (default 12, max 32)." },
            "x": { "type": "integer", "description": "Pointer x in pixels of the latest screenshot (0 = left edge)." },
            "y": { "type": "integer", "description": "Pointer y in pixels of the latest screenshot (0 = top edge)." },
            "w": { "type": "integer", "description": "zoom region width in latest screenshot pixels." },
            "h": { "type": "integer", "description": "zoom region height in latest screenshot pixels." },
            "x1": { "type": "integer", "description": "drag start x in latest screenshot pixels." },
            "y1": { "type": "integer", "description": "drag start y in latest screenshot pixels." },
            "x2": { "type": "integer", "description": "drag end x in latest screenshot pixels." },
            "y2": { "type": "integer", "description": "drag end y in latest screenshot pixels." },
            "text": { "type": "string", "description": "Text to type for action=type (Unicode on macOS/Windows/Linux; Android input text is ASCII-only)." },
            "key": { "type": "string", "description": "Key combination for action=key, e.g. cmd+s, shift+tab, return, escape, cmd+a." },
            "dy": { "type": "integer", "description": "Vertical scroll amount for action=scroll (positive scrolls up, negative scrolls down)." },
            "dx": { "type": "integer", "description": "Horizontal scroll amount for action=scroll." },
            "ms": { "type": "integer", "description": "Milliseconds for action=wait (max 10000)." },
            "maxWidth": { "type": "integer", "description": "Longest screenshot edge in pixels for screenshot/zoom (default 1280)." }
        },
        "required": ["action"]
    })
}

fn parse_action(args: &Value) -> Result<(String, Value)> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("`action` is required"))?
        .to_ascii_lowercase();
    let mut request = serde_json::Map::new();
    match action.as_str() {
        "screenshot" | "zoom" => {
            request.insert("command".into(), json!(action));
            if let Some(v) = args.get("maxWidth") {
                request.insert("maxWidth".into(), v.clone());
            }
            if action == "screenshot" {
                if let Some(app) = args.get("app").and_then(Value::as_str) {
                    if !app.trim().is_empty() {
                        request.insert("app".into(), json!(app));
                    }
                }
            }
            if action == "zoom" {
                for key in ["x", "y", "w", "h"] {
                    if let Some(v) = args.get(key) {
                        request.insert(key.into(), v.clone());
                    }
                }
            }
        }
        "tree" => {
            request.insert("command".into(), json!("tree"));
            for key in ["app", "maxElements", "maxDepth"] {
                if let Some(v) = args.get(key) {
                    request.insert(key.into(), v.clone());
                }
            }
        }
        "invoke" => {
            request.insert("command".into(), json!("invoke"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=invoke"))?;
            request.insert("id".into(), json!(id));
        }
        "click" | "double_click" | "right_click" => {
            request.insert("command".into(), json!(action));
            for key in ["x", "y"] {
                let value = args
                    .get(key)
                    .ok_or_else(|| anyhow!("`{key}` is required for action={action}"))?;
                request.insert(key.into(), value.clone());
            }
        }
        "drag" => {
            request.insert("command".into(), json!("drag"));
            for key in ["x1", "y1", "x2", "y2"] {
                let value = args
                    .get(key)
                    .ok_or_else(|| anyhow!("`{key}` is required for action=drag"))?;
                request.insert(key.into(), value.clone());
            }
        }
        "type" => {
            request.insert("command".into(), json!("type"));
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("`text` is required for action=type"))?;
            request.insert("text".into(), json!(text));
        }
        "key" => {
            request.insert("command".into(), json!("key"));
            let key = args
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("`key` is required for action=key"))?;
            request.insert("key".into(), json!(key));
        }
        "scroll" => {
            request.insert("command".into(), json!("scroll"));
            for key in ["x", "y", "dy", "dx"] {
                if let Some(v) = args.get(key) {
                    request.insert(key.into(), v.clone());
                }
            }
            if args.get("dy").is_none() && args.get("dx").is_none() {
                return Err(anyhow!("`dy` or `dx` is required for action=scroll"));
            }
        }
        "wait" => {
            request.insert("command".into(), json!("wait"));
            if let Some(v) = args.get("ms") {
                request.insert("ms".into(), v.clone());
            }
        }
        "batch" => {
            let items = args
                .get("actions")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("`actions` array is required for action=batch"))?;
            if items.is_empty() {
                return Err(anyhow!("`actions` must contain at least one action"));
            }
            if items.len() > MAX_BATCH_ACTIONS {
                return Err(anyhow!(
                    "action=batch accepts at most {MAX_BATCH_ACTIONS} actions"
                ));
            }
            let mut requests = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let single = Value::Object(
                    item.as_object()
                        .ok_or_else(|| {
                            anyhow!(
                                "actions[{}] must be an object with an `action` field",
                                index + 1
                            )
                        })?
                        .clone(),
                );
                let (sub_action, sub_request) = parse_action(&single)
                    .map_err(|error| anyhow!("actions[{}]: {error}", index + 1))?;
                if !matches!(
                    sub_action.as_str(),
                    "click"
                        | "double_click"
                        | "right_click"
                        | "drag"
                        | "type"
                        | "key"
                        | "scroll"
                        | "wait"
                        | "invoke"
                ) {
                    return Err(anyhow!(
                        "actions[{}]: `{sub_action}` is not allowed inside action=batch",
                        index + 1
                    ));
                }
                requests.push(sub_request);
            }
            request.insert("command".into(), json!("batch"));
            request.insert("actions".into(), Value::Array(requests));
        }
        other => return Err(anyhow!("unknown computer action: {other}")),
    }
    Ok((action, Value::Object(request)))
}

/// Maximum time the helper waits for the action's target window to
/// visibly repaint after an action. The wait is event-driven: fast UI
/// repaints return as soon as the changed frame is present, and only a
/// no-op/slow action pays the cap.
const POST_ACTION_NEW_FRAME_WAIT_MS: u64 = 50;

/// Maximum actions in one `action=batch` call (mirrors the helper's cap).
const MAX_BATCH_ACTIONS: usize = 32;

fn post_action_screenshot_request(action: &str) -> Value {
    if action == "wait" {
        json!({"command": "screenshot"})
    } else {
        json!({
            "command": "screenshot",
            "waitForNewFrameMs": POST_ACTION_NEW_FRAME_WAIT_MS
        })
    }
}

fn computer_handler(args: Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        if !computer_use::settings_enabled() {
            return Err(anyhow!("Computer Use is unavailable in this build."));
        }
        let (action, request) = parse_action(&args)?;
        // Accessibility actions return text (invoke refreshes the tree) and
        // deliberately do not capture a screenshot: they are the cheap
        // background path. Pixel actions refresh a fresh frame for the next
        // model request.
        let refreshes = !matches!(action.as_str(), "screenshot" | "zoom" | "tree" | "invoke");
        // Helper IPC and image capture are blocking; keep them off the async
        // worker threads so one action does not stall unrelated tasks.
        let (action, response) = tokio::task::spawn_blocking(move || -> Result<(String, Value)> {
            let mut response = computer_use::call(&request)?;
            // After a mutating action, capture a fresh frame so the next
            // model request sees what changed. screenshot/zoom already
            // return an image.
            if refreshes {
                // Event-driven post-action refresh: the helper waits for the
                // action's target window to visibly repaint in DXGI frames,
                // returning as soon as that happens and capping the wait at
                // 50ms. Explicit wait already slept for its requested time
                // and refreshes immediately.
                let shot_request = post_action_screenshot_request(&action);
                if let Ok(shot) = computer_use::call(&shot_request) {
                    response = shot;
                }
            }
            Ok((action, response))
        })
        .await
        .map_err(|error| anyhow!("computer tool task failed: {error}"))??;
        let text = response
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_string();
        if let Some(observation) = computer_use::observation_from_response(0, &response) {
            // Screenshot observations are attached to the next model request
            // by the run loop; this tool result stays short and text-only.
            store_observation(observation.caption, observation.image_data_url);
        }
        if action == "screenshot" || action == "zoom" {
            let mut summary = text;
            let captured_app = response.get("app").is_some();
            if !captured_app {
                if let Some(app) = response
                    .get("frontmost")
                    .and_then(|f| f.get("app"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    summary.push_str(&format!("\nFrontmost application: {app}"));
                }
            }
            Ok(summary)
        } else {
            Ok(text)
        }
    })
}

pub fn computer_tool() -> AgentTool {
    make_tool(
        "computer",
        "See the screen and control desktop apps on this computer. On macOS, prefer the accessibility path for standard controls: action=tree (optionally with app) returns the app's accessibility tree with element ids, and action=invoke (or a batch of invokes) presses a control by id without moving the pointer or stealing focus. Pixel actions (screenshot, zoom, click, double_click, right_click, drag, type, key, scroll, wait) work from the latest screenshot; x/y coordinates are always integer pixels in that image (origin top-left), never normalized and never screen points. action=screenshot with app captures just that app's window at native resolution. Use action=batch with an `actions` array to run several deterministic actions in ONE call and one model turn; it returns one fresh screenshot after the whole batch. Verify the result before deciding the next step.",
        computer_schema(),
        computer_handler,
        vec![
            "Prefer accessibility over pixels when it works: call action=\"tree\" (pass app when the target is not frontmost) to list controls with element ids, then action=\"invoke\" with an id, or one action=\"batch\" of {\"action\":\"invoke\",\"id\":...} items. Accessibility actions run in the background without moving the pointer or relying on focus. Use a fresh screenshot/tree to verify changes; if a control is not in the tree or has no action, fall back to screenshot + click.",
            "All coordinates for the computer tool are integer pixels in the latest screenshot it returned; never normalize to 0–1 or convert to screen points yourself.",
            "Before acting on a new screen, call action=screenshot (or action=screenshot with app for just that app's window). After a pixel action, inspect the fresh screenshot the tool returns; use action=zoom when a target is small.",
            "For a deterministic chain with no observation between steps (click a field, type, press return), send ONE computer call with action=\"batch\" and actions=[...] (1–32 items, same fields as a single action, coordinates from the latest screenshot). Never send several computer calls in one turn for that chain; the batch runs sequentially and returns one fresh screenshot at the end.",
            "For action=zoom pass the region in the latest screenshot pixels as x, y, w, h; coordinates in the returned zoomed image then refer to that zoomed image, and action=screenshot returns a fresh frame again.",
            "If the user denies access to an app, or a sensitive prompt (password, payment, 2FA, system permission dialog) appears, stop and ask the user instead of trying to bypass it.",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_action_parsing_cover_zoom_and_validation() {
        let schema = computer_schema();
        for key in ["action", "x", "y", "x1", "y1", "x2", "y2", "w", "h"] {
            assert!(schema["properties"].get(key).is_some(), "missing {key}");
        }
        let (action, request) = parse_action(&json!({
            "action": "zoom", "x": 10, "y": 20, "w": 300, "h": 200
        }))
        .unwrap();
        assert_eq!(action, "zoom");
        assert_eq!(request["command"], "zoom");
        assert_eq!(request["w"], 300);

        assert!(parse_action(&json!({"action": "click", "x": 1})).is_err());
        assert!(parse_action(&json!({"action": "scroll"})).is_err());
        assert!(parse_action(&json!({"action": "dance"})).is_err());

        let actions = schema["properties"]["actions"].as_object().unwrap();
        assert_eq!(actions["maxItems"], MAX_BATCH_ACTIONS);
        let enum_values = schema["properties"]["action"]["enum"].as_array().unwrap();
        assert!(enum_values.iter().any(|v| v == "batch"));
    }

    #[test]
    fn batch_parses_to_helper_command_and_rejects_bad_items() {
        let (action, request) = parse_action(&json!({
            "action": "batch",
            "actions": [
                {"action": "click", "x": 10, "y": 20},
                {"action": "type", "text": "hi"},
                {"action": "key", "key": "pageup"},
                {"action": "wait", "ms": 100}
            ]
        }))
        .unwrap();
        assert_eq!(action, "batch");
        assert_eq!(request["command"], "batch");
        let items = request["actions"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], json!({"command": "click", "x": 10, "y": 20}));
        assert_eq!(items[1], json!({"command": "type", "text": "hi"}));
        assert_eq!(items[2], json!({"command": "key", "key": "pageup"}));
        assert_eq!(items[3], json!({"command": "wait", "ms": 100}));

        assert!(parse_action(&json!({"action": "batch"})).is_err());
        assert!(parse_action(&json!({"action": "batch", "actions": []})).is_err());
        assert!(parse_action(&json!({"action": "batch", "actions": ["click"]})).is_err());
        let too_many: Vec<Value> = (0..=MAX_BATCH_ACTIONS)
            .map(|_| json!({"action": "click", "x": 1, "y": 2}))
            .collect();
        let error = parse_action(&json!({"action": "batch", "actions": too_many})).unwrap_err();
        assert!(error.to_string().contains("at most 32"), "{error}");

        for forbidden in ["screenshot", "zoom", "tree", "batch", "dance"] {
            let error = parse_action(&json!({
                "action": "batch",
                "actions": [
                    {"action": "wait", "ms": 1},
                    {"action": forbidden}
                ]
            }))
            .unwrap_err()
            .to_string();
            assert!(error.contains("actions[2]"), "{error}");
        }
        let error = parse_action(&json!({
            "action": "batch",
            "actions": [{"action": "click", "x": 1, "y": 2}, {"action": "click", "x": 3}]
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("actions[2]"), "{error}");
    }

    #[test]
    fn accessibility_actions_and_app_window_parse_to_helper_commands() {
        let schema = computer_schema();
        let enum_values = schema["properties"]["action"]["enum"].as_array().unwrap();
        assert!(enum_values.iter().any(|v| v == "tree"));
        assert!(enum_values.iter().any(|v| v == "invoke"));
        assert!(schema["properties"].get("app").is_some());
        assert!(schema["properties"].get("id").is_some());

        let (action, request) = parse_action(&json!({
            "action": "tree", "app": "Calculator", "maxElements": 120, "maxDepth": 8
        }))
        .unwrap();
        assert_eq!(action, "tree");
        assert_eq!(request["command"], "tree");
        assert_eq!(request["app"], "Calculator");
        assert_eq!(request["maxElements"], 120);
        assert_eq!(request["maxDepth"], 8);

        let (action, request) = parse_action(&json!({"action": "invoke", "id": "14"})).unwrap();
        assert_eq!(action, "invoke");
        assert_eq!(request, json!({"command": "invoke", "id": "14"}));
        assert!(parse_action(&json!({"action": "invoke"})).is_err());
        assert!(parse_action(&json!({"action": "invoke", "id": "  "})).is_err());

        let (_, request) = parse_action(&json!({
            "action": "screenshot", "app": "com.apple.calculator", "maxWidth": 900
        }))
        .unwrap();
        assert_eq!(request["command"], "screenshot");
        assert_eq!(request["app"], "com.apple.calculator");
        assert_eq!(request["maxWidth"], 900);

        let (_, request) = parse_action(&json!({
            "action": "batch",
            "actions": [
                {"action": "invoke", "id": "4"},
                {"action": "invoke", "id": "5"}
            ]
        }))
        .unwrap();
        assert_eq!(
            request["actions"][0],
            json!({"command": "invoke", "id": "4"})
        );
        assert_eq!(
            request["actions"][1],
            json!({"command": "invoke", "id": "5"})
        );
    }

    #[test]
    fn post_action_refresh_waits_for_new_frame_except_explicit_wait() {
        let click = post_action_screenshot_request("click");
        assert_eq!(click["command"], "screenshot");
        assert_eq!(click["waitForNewFrameMs"], POST_ACTION_NEW_FRAME_WAIT_MS);

        let typed = post_action_screenshot_request("type");
        assert_eq!(typed["waitForNewFrameMs"], POST_ACTION_NEW_FRAME_WAIT_MS);

        let waited = post_action_screenshot_request("wait");
        assert_eq!(waited["command"], "screenshot");
        assert!(waited.get("waitForNewFrameMs").is_none());
    }
}
