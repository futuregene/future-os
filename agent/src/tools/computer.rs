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
                "enum": ["screenshot", "zoom", "click", "double_click", "right_click", "drag", "type", "key", "scroll", "wait"],
                "description": "Action to perform. Start with `screenshot`; coordinates below always refer to the latest screenshot image."
            },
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
            if action == "zoom" {
                for key in ["x", "y", "w", "h"] {
                    if let Some(v) = args.get(key) {
                        request.insert(key.into(), v.clone());
                    }
                }
            }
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
        other => return Err(anyhow!("unknown computer action: {other}")),
    }
    Ok((action, Value::Object(request)))
}

/// Maximum time the helper waits for the action's target window to
/// visibly repaint after an action. The wait is event-driven: fast UI
/// repaints return as soon as the changed frame is present, and only a
/// no-op/slow action pays the cap.
const POST_ACTION_NEW_FRAME_WAIT_MS: u64 = 50;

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
            return Err(anyhow!(
                "Computer Use is turned off. Ask the user to enable Settings → Computer Use before using this tool."
            ));
        }
        let (action, request) = parse_action(&args)?;
        let refreshes = action != "screenshot" && action != "zoom";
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
            if let Some(app) = response
                .get("frontmost")
                .and_then(|f| f.get("app"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                summary.push_str(&format!("\nFrontmost application: {app}"));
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
        "See the screen and control the mouse and keyboard on this computer. Call action=screenshot to get a fresh screen image; x/y coordinates are always integer pixels in the latest screenshot (origin top-left), never normalized and never screen points. Use zoom for small targets. Verify the result with a fresh screenshot before deciding the next step.",
        computer_schema(),
        computer_handler,
        vec![
            "All coordinates for the computer tool are integer pixels in the latest screenshot it returned; never normalize to 0–1 or convert to screen points yourself.",
            "Before acting on a new screen, call action=screenshot. After an action, inspect the fresh screenshot the tool returns; use action=zoom when a target is small.",
            "For action=zoom pass the region in the latest full screenshot pixels as x, y, w, h; coordinates in the returned zoomed image then refer to that zoomed image, and action=screenshot returns the full screen again.",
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
