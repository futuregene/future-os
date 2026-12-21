//! The `computer` tool: screen observation plus mouse/keyboard actions.
//!
//! One tool with a small action enum is intentional. DeepSeek Flash 1214 was
//! validated with exactly this contract: coordinates are always integer pixels
//! in the latest screenshot, screenshot dimensions are stated next to the
//! image, and the tool result never echoes a second coordinate system.

use super::make_tool;
use crate::computer_use::program::ProgramSession;
use crate::computer_use::{self, ObservationSlot};
use crate::types::AgentTool;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

tokio::task_local! {
    static OBSERVATION_SLOT: Arc<ObservationSlot>;
    static PROGRAM_SESSION: Arc<ProgramSession>;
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

/// Bind both the run observation slot and the session's persistent program.
pub async fn with_computer_context<F>(
    slot: Arc<ObservationSlot>,
    program: Arc<ProgramSession>,
    future: F,
) -> F::Output
where
    F: Future,
{
    OBSERVATION_SLOT
        .scope(slot, PROGRAM_SESSION.scope(program, future))
        .await
}

fn store_observations(caption: String, image_data_urls: Vec<String>) {
    let _ = OBSERVATION_SLOT.try_with(|slot| slot.store(caption, image_data_urls));
}

/// An AX-only result is a complete observation. Drop any older screenshot so
/// the run loop does not reattach a stale image to the next model request.
fn clear_observation() {
    let _ = OBSERVATION_SLOT.try_with(|slot| slot.clear());
}

/// Canonical list of `computer` tool actions. The JSON schema enum and the
/// parser accept exactly this set; capability-matrix tests cross-check it
/// against the JS facade schema.
pub(crate) const TOOL_ACTIONS: &[&str] = &[
    "screenshot",
    "zoom",
    "tree",
    "invoke",
    "select",
    "click",
    "double_click",
    "right_click",
    "drag",
    "type",
    "key",
    "scroll",
    "wait",
    "batch",
    "set_value",
    "perform_action",
    "select_text",
    "list_actions",
    "image",
];

pub fn computer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": TOOL_ACTIONS,
                "description": "Action to perform. Prefer `tree` (accessibility tree) then `invoke`/`select`/`set_value`/`perform_action` for standard controls: on macOS/Windows/Linux the accessibility path works in the background without moving the pointer or stealing focus (macOS AX, Windows UI Automation, Linux AT-SPI when available), while Android uiautomator invoke/select/set_value use foreground input taps (route=system). Pixel actions (`click`, `drag`, ...) use coordinates in the latest screenshot, or 0..999 thousandths of the frame when `relative: true`. Keyboard and pointer input is app/window-directed by default on macOS; on Windows, targets that ignore posted messages (WPF/UWP/WinUI pointer input and modifier clicks/drags) automatically use real system input and report `route: system`; pass input=\"system\" to force it. Android pixel input uses the foreground input path after resolving/bringing an `app` name or package to the foreground. Use `batch` to run several deterministic actions in one call. Use `image` with an `imageId` from a prior screenshot/zoom response (for example when it was requested with `includeImage: false`) to fetch that image later."
            },
            "actions": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_BATCH_ACTIONS,
                "description": "For action=batch only: ordered actions executed in one call against the same coordinate frame. Each item has the shape of a single action (action plus its fields). Only click, double_click, right_click, drag, type, key, scroll, wait, invoke and select are allowed inside; screenshot, zoom, tree and batch are not. Total wait may not exceed 15000 ms. With observe=auto (default), a batch of only AX-like items (invoke, select, type, key, wait) returns a refreshed accessibility tree with no screenshot, while any pixel batch (click/double_click/right_click/drag/scroll) returns one fresh screenshot after the whole batch. Pass app/windowId/input at the top level (applied to every item that does not override it) or on items when targeting a specific app/window or forcing system input.",
                "items": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["click", "double_click", "right_click", "drag", "type", "key", "scroll", "wait", "invoke", "select"]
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
                        "app": { "type": "string" },
                        "windowId": { "type": "string" },
                        "input": { "type": "string", "enum": ["auto", "app", "system"] },
                        "dy": { "type": "integer" },
                        "dx": { "type": "integer" },
                        "ms": { "type": "integer" }
                    },
                    "required": ["action"]
                }
            },
            "observe": { "type": "string", "enum": ["auto", "ax", "screenshot"], "description": "For action=batch only: how to observe after the batch. auto (default) = refreshed accessibility tree when every item is AX-like (invoke, select, type, key, wait), otherwise one fresh screenshot; ax = refreshed tree and no image; screenshot = force one fresh screenshot (prefer a window screenshot via action=screenshot app=... when you need visuals)." },
            "app": { "type": "string", "description": "Optional app selector: an application name (e.g. Calculator / 计算器), bundle id (com.apple.calculator), running PID, .app path (macOS), executable/app name or Windows UWP AUMID such as Microsoft.WindowsCalculator_8wekyb3d8bbwe!App; accessible app name on Linux; package name or installed application/package name fragment (e.g. Chrome, settings) on Android. For action=tree/screenshot it selects the inspected/captured app (a stopped app matching a bundle id/.app path is launched in the background on macOS; on Android a non-active matching package is launched and polled). For click/type/key/drag/scroll it is the target app for app-directed input, so the action reaches that app even when another app is frontmost. Omit to use the frontmost app (tree) or the full screen (screenshot)." },
            "windowId": { "type": "string", "description": "Optional exact window target, using the windowId reported by the helper's list_windows / JS getState or listWindows (for example when one app has two windows with the same or similar titles). Forwarded for screenshot, tree, click/double_click/right_click, drag, scroll, type, key, invoke/select refresh, and batch (top-level or per item); it takes precedence over app so the helper addresses that specific window instead of silently choosing another one. Omit to keep the helper's normal app/frontmost window selection." },
            "input": { "type": "string", "enum": ["auto", "app", "system"], "description": "Input delivery mode for click/double_click/right_click/drag/type/key/scroll: auto/app (default) = window-directed events when the target supports them; on Windows, WPF/UWP/WinUI pointer targets and clicks/drags with modifiers automatically fall back to real system input so the action takes effect. system = force real system-level pointer/keyboard events. The structured receipt reports route=background|system and foregroundChanged." },
            "id": { "type": "string", "description": "Element id from the latest action=tree result, for action=invoke, action=select, action=set_value, action=perform_action, action=select_text, action=list_actions, and inside a batch. Accepts the positional [id] or a unique automationId shown on a Windows element line (for example WpfButton). select sets AXSelected on a selectable row/cell/list item; invoke performs the platform's default action (AXPress, UIA Invoke/Toggle, AT-SPI action); set_value writes a control value (including RangeValue and numeric spinner commit); perform_action runs an advertised accessibility action; select_text selects or places the caret beside literal text; list_actions returns the element's advertised action names." },
            "maxElements": { "type": "integer", "description": "For action=tree: maximum accessibility elements to return (default 300, max 1000)." },
            "maxDepth": { "type": "integer", "description": "For action=tree: maximum accessibility tree depth (default 12, max 32)." },
            "includeScreenshot": { "type": "boolean", "description": "For action=tree only: when true, attach that app's window screenshot alongside the accessibility tree in the same call (AX + visual context). Use when you need element ids plus layout/color/image state." },
            "showDiff": { "type": "boolean", "description": "For action=tree only: when true, return only changes since the previous comparable tree (+ added / - removed lines with current ids) for the same app/window target instead of the full tree. The first diff with no prior observation for that target returns the full tree. Diff responses include treeRevision, changed and previousTreeRevision. Use after a mutating action to see what changed without re-reading a large tree; ids in added lines belong to the current tree." },
            "relative": { "type": "boolean", "description": "For click/double_click/right_click/drag/scroll only: when true, x/y (or x1/y1/x2/y2) are integer thousandths of the latest frame width/height from 0 to 999 instead of screenshot pixels. Useful when coordinates were normalized or the frame was resized." },
            "value": { "description": "For action=set_value: the new value to write to the element (string, number, or boolean)." },
            "axAction": { "type": "string", "description": "For action=perform_action: the accessibility action name to run (e.g. AXShowMenu), ideally obtained from action=list_actions on that element id." },
            "argument": { "description": "For action=perform_action: optional JSON argument for the action (standard macOS AX actions ignore it; Windows set_value uses it)." },
            "prefix": { "type": "string", "description": "For action=select_text: optional literal text immediately before the target occurrence, to disambiguate repeated matches." },
            "suffix": { "type": "string", "description": "For action=select_text: optional literal text immediately after the target occurrence, to disambiguate repeated matches." },
            "selectionType": { "type": "string", "enum": ["text", "cursor_before", "cursor_after"], "description": "For action=select_text: text (default) selects the occurrence; cursor_before/cursor_after places a collapsed caret beside it." },
            "x": { "type": "integer", "description": "Pointer x in pixels of the latest screenshot (0 = left edge)." },
            "y": { "type": "integer", "description": "Pointer y in pixels of the latest screenshot (0 = top edge)." },
            "w": { "type": "integer", "description": "zoom region width in latest screenshot pixels." },
            "h": { "type": "integer", "description": "zoom region height in latest screenshot pixels." },
            "x1": { "type": "integer", "description": "drag start x in latest screenshot pixels." },
            "y1": { "type": "integer", "description": "drag start y in latest screenshot pixels." },
            "x2": { "type": "integer", "description": "drag end x in latest screenshot pixels." },
            "y2": { "type": "integer", "description": "drag end y in latest screenshot pixels." },
            "text": { "type": "string", "description": "Text to type for action=type (Unicode on macOS/Windows/Linux; Android non-ASCII uses an installed ADBKeyboard / ADB_INPUT_TEXT broadcast when available, then working cmd clipboard paste, then input text fallback; newline/tab are handled on Android)." },
            "key": { "type": "string", "description": "Key combination for action=key, e.g. cmd+s, shift+tab, return, escape, cmd+a." },
            "dy": { "type": "integer", "description": "Vertical scroll amount for action=scroll (positive scrolls up, negative scrolls down)." },
            "dx": { "type": "integer", "description": "Horizontal scroll amount for action=scroll." },
            "ms": { "type": "integer", "description": "Milliseconds for action=wait (max 10000)." },
            "maxWidth": { "type": "integer", "description": "Longest screenshot edge in pixels for screenshot/zoom (default 2048, max 3840). Window captures default to native resolution up to the cap." },
            "stream": { "type": "boolean", "description": "For action=screenshot only (macOS): opt into the short-burst SCStream capture path for full-screen captures. The helper keeps only the latest frame from a brief stream, waits for a frame captured at or after the request start, stops the stream after a short idle period, and falls back to SCScreenshotManager when no fresh frame arrives; responses report captureMode, streamFallback and streamFrameAgeMs. Ignored on other platforms and for window/app captures." },
            "includeImage": { "type": "boolean", "description": "For action=screenshot/zoom (default true): when false the helper omits the base64 image payload and returns a short-lived `imageId` plus an `imageOmitted: true` marker instead; fetch it later with action=image imageId=... (old default still includes the image)." },
            "imageId": { "type": "string", "description": "For action=image: short-lived handle returned by a screenshot/zoom response. Returns the cached base64 image; expired or evicted handles fail with code image_not_found." },
            "expectedFrameId": { "type": "integer", "description": "Optional optimistic guard: screenshot responses include a monotonic frameId; when expectedFrameId differs from the current frame (or zoom base frame), the helper returns error code stale_target instead of acting on a stale observation. Omit to keep the previous behavior; JS facade actions attach the latest observed version automatically." },
            "expectedTreeRevision": { "type": "integer", "description": "Optional optimistic guard: tree responses include a monotonic treeRevision for that target; when expectedTreeRevision differs from the latest tree revision, the helper returns error code stale_target instead of acting on stale ids. Omit to keep the previous behavior; JS facade element actions attach the latest observed revision automatically." }
        },
        "required": ["action"]
    })
}

pub fn computer_run_code_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "code": {
                "type": "string",
                "description": "JavaScript body executed inside an async function (top-level `await` and `return` are allowed) in a persistent per-session JS context. Top-level const/let/var/function/class bindings, app/window objects and functions survive across calls; an idle context is recycled after 30 minutes without a call; helper element ids still belong to the latest tree, so re-observe before reusing ids. Use the global `cua` facade: tree/screenshot/zoom/image/click/doubleClick/rightClick/drag/scroll/type/key/wait/waitUntil/expect/verify/fillForm/invoke/select/setValue/performAction/selectText/listActions/batch/frontmost/call/lastReceipt plus DSH-style getCapabilities/getState/listApps/findApps/getApp/listWindows/getWindow/activate/launchApp/show/paste/mouseMove/toggleMouse/sendKeyEvent/getActionSchema. `await cua.waitUntil({treeContains, treeNotContains, valueEquals: {id, value}, frontmost, windowTitle}, {app?, windowId?, maxElements?, maxDepth?, timeoutMs?, intervalMs?})` polls tree/frontmost with bounded timeout (default 3000ms, max 10000ms) and returns {ok, matched, attempts, waitedMs, observation, verification} without throwing on timeout; `await cua.expect(condition, options?)` waits the same way and throws when not matched; `await cua.verify(condition, options?)` evaluates observable conditions once and returns {ok, verified, status: verified|mismatch|unknown, condition, attempts: 1, waitedMs, observation, verification}; `await cua.fillForm(fields, options?)` reads the tree once, fills fields by automationId/id/label with refreshTree readback, stops on a new page or failure, and returns {ok, filled, total, results, changedFields, stoppedReason, skipped, observation, verification}. screenshot/zoom return a short-lived imageId; pass includeImage:false to omit base64 (imageOmitted:true) and fetch it later with cua.image(imageId) (expired/evicted handles throw image_not_found). Screenshot responses carry a monotonic frameId and tree responses a treeRevision; the facade automatically attaches expectedFrameId/expectedTreeRevision to pointer/element actions so a stale observation fails with stale_target instead of acting on the wrong target. App and window handles carry methods such as getWindows/getAccessibilityTree/getScreenshot/invoke/setValue/click/typeText/pressKey/activate/show. pressKey accepts (key, modifiers, options). cua.lastReceipt() returns the raw response of the most recent helper call (route, foregroundChanged, heldInput, axUnavailable, path, frameId, treeRevision) without duplicating the base64 payload. `inspect(...)` emits text and attaches screenshot objects (max 4 images per call, bounded total base64 bytes per call; oldest are evicted with an explicit omitted marker; per-session image stats are tracked). Timers (setTimeout/setInterval/queueMicrotask), console.*, process.platform/arch/pid/cwd and require(\"fs\"|\"path\"|\"os\") are available; timers may not let one call exceed 30s. No browser DOM. When `code` needs literal backslashes or newlines inside strings (Windows paths, `\\n`), write the script with the file tool and pass it as `codeFile` instead of inlining escaped text."
            },
            "codeFile": {
                "type": "string",
                "description": "Path to a UTF-8 JavaScript file to run instead of `code` (relative paths resolve against the session working directory). Recommended for scripts containing backslashes, quotes or newline escapes, which inline tool arguments can mangle. Provide `code` or `codeFile`, not both."
            }
        }
    })
}

fn computer_run_code_handler(args: Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        let handler_start = std::time::Instant::now();
        if !computer_use::settings_enabled() {
            return Err(anyhow!("Computer Use is unavailable in this build."));
        }
        let program = PROGRAM_SESSION
            .try_with(Clone::clone)
            .unwrap_or_else(|_| Arc::new(ProgramSession::default()));
        if !program.is_enabled() {
            return Err(anyhow!("Computer Use is turned off for this session."));
        }
        tracing::debug!(target: "future_agent::computer_use", elapsed_ms = handler_start.elapsed().as_millis() as u64, "computer_run_code settings checked");
        let inline = args
            .get("code")
            .and_then(Value::as_str)
            .filter(|code| !code.trim().is_empty());
        let code_file = args
            .get("codeFile")
            .and_then(Value::as_str)
            .filter(|path| !path.trim().is_empty());
        let code = if let Some(inline) = inline {
            inline.to_string()
        } else if let Some(path) = code_file {
            let candidate = std::path::PathBuf::from(path);
            let resolved = if candidate.is_absolute() {
                candidate
            } else {
                let base = program
                    .cwd()
                    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                base.join(candidate)
            };
            std::fs::read_to_string(&resolved).map_err(|error| {
                anyhow!(
                    "could not read computer_run_code `codeFile` {}: {error}",
                    resolved.display()
                )
            })?
        } else {
            return Err(anyhow!("`code` or `codeFile` is required"));
        };
        if code.trim().is_empty() {
            return Err(anyhow!("`code` must not be empty"));
        }
        tracing::debug!(target: "future_agent::computer_use", elapsed_ms = handler_start.elapsed().as_millis() as u64, code_bytes = code.len(), "computer_run_code dispatching to JS program");
        let result = tokio::task::spawn_blocking(move || {
            let run_start = std::time::Instant::now();
            let outcome = program.run(&code);
            tracing::debug!(target: "future_agent::computer_use", elapsed_ms = run_start.elapsed().as_millis() as u64, "computer_run_code JS program returned");
            outcome
        })
            .await
            .map_err(|error| anyhow!("computer_run_code task failed: {error}"))?
            .map_err(|error| anyhow!("computer_run_code failed: {error}"))?;
        if result.images.is_empty() {
            clear_observation();
        } else {
            store_observations(
                "Screenshots from the last computer_run_code call, in the order they appeared in its inspect output.".to_string(),
                result.images,
            );
        }
        Ok(result.text)
    })
}

pub fn computer_run_code_tool() -> AgentTool {
    make_tool(
        computer_use::RUN_CODE_TOOL_NAME,
        "Run a JavaScript program in a persistent per-session context that controls desktop apps through the `cua` facade. Use it for loops, conditionals, repeated actions, multi-observation scripts, or app/window handle workflows that would otherwise take several model turns (a single action or deterministic chain is usually simpler with `computer`). Top-level await/return are allowed and top-level bindings, app/window objects and functions persist across calls in the same session; an idle worker is recycled after 30 minutes without a call. `cua` exposes tree/screenshot/zoom/image/click/doubleClick/rightClick/drag/scroll/type/key/wait/waitUntil/expect/verify/fillForm/invoke/select/setValue/performAction/selectText/listActions/batch/frontmost/call/lastReceipt plus getCapabilities/getState/listApps/findApps/getApp/listWindows/getWindow/activate/launchApp/show/paste/mouseMove/toggleMouse/sendKeyEvent/getActionSchema; app/window handles carry getWindows/getAccessibilityTree/getScreenshot/invoke/setValue/click/typeText/pressKey/activate/show. pressKey accepts (key, modifiers, options); cua.lastReceipt() returns the raw response of the most recent helper call. `cua.waitUntil(condition, options?)` polls declaratively ({treeContains, treeNotContains, valueEquals: {id, value}, frontmost, windowTitle}; timeoutMs default 3000 max 10000) and returns {ok, matched, attempts, waitedMs, observation, verification}; `cua.expect` waits and throws on failure; `cua.verify(condition, options?)` returns a structured {ok, verified, status, observation, verification} evaluation; `cua.fillForm(fields, options?)` fills fields locally with tree readback and stops on a new page/failure; screenshot/zoom return a short-lived imageId and accept includeImage:false to omit base64 (fetch later with cua.image(imageId)). Screenshot/tree responses carry frameId/treeRevision and the facade attaches expectedFrameId/expectedTreeRevision automatically. Helpers receive agent-injected sessionId/helperEpoch/target/deadlineMs context and return structured completedSteps/failedStep/dispatch/observation/verification fields; tree/screenshot/zoom are treated as mutating observations for retry/receipt purposes. Timers, console.*, process info and require(fs/path/os) are available. `inspect(...)` writes text into the tool result and attaches screenshot objects as images (max 4 per call and a bounded total base64 byte budget; oldest are evicted with an explicit omitted marker); a returned screenshot object attaches too. Helper element ids belong to the latest tree and do not survive a refreshed UI — re-observe before reusing them. Actions report dispatch, not verified completion: inspect the returned tree or screenshot before deciding the next step.",
        computer_run_code_schema(),
        computer_run_code_handler,
        vec![
            "Use `computer_run_code` when the next steps depend on each other in a loop or condition, or when you need several observations in one turn. Use the ordinary `computer` tool for a single action or a deterministic no-observation chain via action=\"batch\".",
            "The JS context is persistent per session: top-level bindings, functions and app/window objects (`const calc = await cua.getApp(\"Calculator\")`) stay available in later calls. An idle worker is recycled after 30 minutes without a call, so the next call starts with a fresh JS context; write important state to a file if you may resume much later. Element ids belong to the latest helper tree; observe again (`cua.tree`) after the UI changes before reusing an id.",
            "Prefer accessibility text inside scripts: `const tree = await cua.tree({ app: \"...\" });` and inspect filtered lines. Use app/window handles (`getApp`, `getWindows`, `getWindow`) to keep a target and call `getAccessibilityTree`/`invoke`/`setValue`/`typeText` on it; `cua.listWindows`/`getWindow(id)` can capture/act on a specific window. Call `await cua.screenshot()` or `cua.zoom(...)` only when layout/pixels matter, then `inspect(shot)` so the screenshot attaches to the next request (at most 4 images per call, with a bounded total base64 byte budget; oldest are evicted with an explicit omitted marker). Use `cua.batch([...], { observe: \"auto\"|\"ax\"|\"screenshot\" })` for deterministic sub-chains; action items use the same names as `computer` batch actions. For waiting on UI state use declarative polling instead of sleep loops: `await cua.waitUntil({ treeContains: \"Saved\" }, { timeoutMs: 5000 })` or `await cua.expect({ valueEquals: { id: \"4\", value: \"Ada\" } })`; conditions support treeContains, treeNotContains, valueEquals: {id, value}, frontmost and windowTitle, and only poll tree/frontmost.",
            "Runtime amenities: `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval`/`queueMicrotask`/`setImmediate` + top-level await, `console.log/info/warn/error/debug`, `process.platform/arch/pid/version/cwd()`, and `require(\"fs\"|\"path\"|\"os\")` (readFileSync/writeFileSync/existsSync/readdirSync/mkdirSync; join/basename/dirname/extname/sep; homedir/tmpdir/platform). `process.cwd()` and relative `fs` paths resolve against the session working directory. Timers may not let a call exceed 30s; there is no browser DOM (`window`/`self`/`global` alias globalThis). Use `cua.getCapabilities()`/`cua.getState()` for capability and lock state and `cua.getActionSchema()` for the facade API.",
            "Helper errors throw JavaScript Errors (for example `[stale_element]`); catch them to retry or inspect the message, and after an uncaught error re-observe before acting. Screenshot responses include a monotonic `frameId` and tree responses a `treeRevision`; the facade automatically sends the latest observed `expectedFrameId`/`expectedTreeRevision` with pointer and element actions, so acting on a stale observation fails with `stale_target` — re-observe and retry rather than replaying. Verify outcomes from the returned tree/screenshot instead of assuming a successful dispatch completed the change.",
            "Escaping: when a script needs literal backslashes or newline characters inside strings (Windows paths, `\\n`), either build them with `String.fromCharCode(10)` / `JSON.stringify` or write the JS with the file tool and pass `codeFile` (relative paths resolve against the session cwd) instead of inlining tightly escaped text.",
            "The same permission, disruption-order and app-consent rules apply as the `computer` tool: prefer background accessibility actions, keep the target app frontmost for per-app consent, and stop for passwords, payments, 2FA and system dialogs.",
        ],
    )
}

fn copy_app_option(args: &Value, request: &mut serde_json::Map<String, Value>) {
    if let Some(value) = args.get("app").and_then(Value::as_str).map(str::trim) {
        if !value.is_empty() {
            request.insert("app".into(), json!(value));
        }
    }
}

fn copy_window_id_option(args: &Value, request: &mut serde_json::Map<String, Value>) -> Result<()> {
    match args.get("windowId") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) => {
            let value = value.trim();
            if value.is_empty() {
                return Err(anyhow!("`windowId` must not be empty"));
            }
            request.insert("windowId".into(), json!(value));
            Ok(())
        }
        Some(Value::Number(number)) => {
            request.insert("windowId".into(), json!(number.to_string()));
            Ok(())
        }
        Some(_) => Err(anyhow!("`windowId` must be a string or integer")),
    }
}

fn copy_app_window_options(
    args: &Value,
    request: &mut serde_json::Map<String, Value>,
) -> Result<()> {
    copy_app_option(args, request);
    copy_window_id_option(args, request)
}

fn copy_target_options(args: &Value, request: &mut serde_json::Map<String, Value>) -> Result<()> {
    copy_app_option(args, request);
    if let Some(value) = args.get("input").and_then(Value::as_str).map(str::trim) {
        if !value.is_empty() {
            request.insert("input".into(), json!(value));
        }
    }
    copy_window_id_option(args, request)
}

fn copy_relative_option(args: &Value, request: &mut serde_json::Map<String, Value>) {
    if let Some(relative) = args.get("relative").and_then(Value::as_bool) {
        request.insert("relative".into(), json!(relative));
    }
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
                copy_window_id_option(args, &mut request)?;
            }
            if let Some(persist) = args.get("persist").and_then(Value::as_bool) {
                request.insert("persist".into(), json!(persist));
            }
            if let Some(include_image) = args.get("includeImage").and_then(Value::as_bool) {
                request.insert("includeImage".into(), json!(include_image));
            }
            if action == "screenshot" {
                if let Some(stream) = args.get("stream").and_then(Value::as_bool) {
                    request.insert("stream".into(), json!(stream));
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
            copy_window_id_option(args, &mut request)?;
            if let Some(include) = args.get("includeScreenshot").and_then(Value::as_bool) {
                request.insert("includeScreenshot".into(), json!(include));
            }
            if let Some(show_diff) = args.get("showDiff").and_then(Value::as_bool) {
                request.insert("showDiff".into(), json!(show_diff));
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
            copy_app_window_options(args, &mut request)?;
        }
        "select" => {
            request.insert("command".into(), json!("select"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=select"))?;
            request.insert("id".into(), json!(id));
            copy_app_window_options(args, &mut request)?;
        }
        "set_value" => {
            request.insert("command".into(), json!("set_value"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=set_value"))?;
            let value = args
                .get("value")
                .ok_or_else(|| anyhow!("`value` is required for action=set_value"))?;
            request.insert("id".into(), json!(id));
            request.insert("value".into(), value.clone());
        }
        "perform_action" => {
            request.insert("command".into(), json!("perform_action"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=perform_action"))?;
            let ax_action = args
                .get("axAction")
                .or_else(|| args.get("action_name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`axAction` is required for action=perform_action"))?;
            request.insert("id".into(), json!(id));
            request.insert("axAction".into(), json!(ax_action));
            if let Some(argument) = args.get("argument") {
                request.insert("argument".into(), argument.clone());
            }
        }
        "select_text" => {
            request.insert("command".into(), json!("select_text"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=select_text"))?;
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("non-empty `text` is required for action=select_text"))?;
            request.insert("id".into(), json!(id));
            request.insert("text".into(), json!(text));
            for key in ["prefix", "suffix"] {
                if let Some(value) = args.get(key).and_then(Value::as_str) {
                    request.insert(key.into(), json!(value));
                }
            }
            if let Some(selection_type) = args.get("selectionType") {
                let value = selection_type
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        anyhow!("`selectionType` must be text, cursor_before, or cursor_after")
                    })?;
                if !matches!(value, "text" | "cursor_before" | "cursor_after") {
                    return Err(anyhow!(
                        "`selectionType` must be text, cursor_before, or cursor_after"
                    ));
                }
                request.insert("selectionType".into(), json!(value));
            }
        }
        "list_actions" => {
            request.insert("command".into(), json!("list_actions"));
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`id` is required for action=list_actions"))?;
            request.insert("id".into(), json!(id));
        }
        "image" => {
            request.insert("command".into(), json!("image"));
            let image_id = args
                .get("imageId")
                .or_else(|| args.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("`imageId` is required for action=image"))?;
            request.insert("imageId".into(), json!(image_id));
        }
        "click" | "double_click" | "right_click" => {
            request.insert("command".into(), json!(action));
            for key in ["x", "y"] {
                let value = args
                    .get(key)
                    .ok_or_else(|| anyhow!("`{key}` is required for action={action}"))?;
                request.insert(key.into(), value.clone());
            }
            copy_target_options(args, &mut request)?;
            copy_relative_option(args, &mut request);
        }
        "drag" => {
            request.insert("command".into(), json!("drag"));
            for key in ["x1", "y1", "x2", "y2"] {
                let value = args
                    .get(key)
                    .ok_or_else(|| anyhow!("`{key}` is required for action=drag"))?;
                request.insert(key.into(), value.clone());
            }
            copy_target_options(args, &mut request)?;
            copy_relative_option(args, &mut request);
        }
        "type" => {
            request.insert("command".into(), json!("type"));
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("`text` is required for action=type"))?;
            request.insert("text".into(), json!(text));
            // Typing is verified from the AX value text, not an image.
            request.insert("refreshTree".into(), json!(true));
            copy_target_options(args, &mut request)?;
        }
        "key" => {
            request.insert("command".into(), json!("key"));
            let key = args
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("`key` is required for action=key"))?;
            request.insert("key".into(), json!(key));
            request.insert("refreshTree".into(), json!(true));
            copy_target_options(args, &mut request)?;
        }
        "scroll" => {
            request.insert("command".into(), json!("scroll"));
            for key in ["x", "y", "dy", "dx"] {
                if let Some(v) = args.get(key) {
                    request.insert(key.into(), v.clone());
                }
            }
            copy_target_options(args, &mut request)?;
            copy_relative_option(args, &mut request);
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
            let observe = args
                .get("observe")
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .trim()
                .to_ascii_lowercase();
            if !matches!(observe.as_str(), "auto" | "ax" | "screenshot") {
                return Err(anyhow!("`observe` must be one of auto, ax, screenshot"));
            }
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
                let (sub_action, mut sub_request) = parse_action(&single)
                    .map_err(|error| anyhow!("actions[{}]: {error}", index + 1))?;
                if let Some(object) = sub_request.as_object_mut() {
                    // A batch refreshes once at the end, not after each item.
                    object.remove("refreshTree");
                }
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
                        | "select"
                ) {
                    return Err(anyhow!(
                        "actions[{}]: `{sub_action}` is not allowed inside action=batch",
                        index + 1
                    ));
                }
                requests.push(sub_request);
            }
            let all_ax = requests.iter().all(|item| {
                matches!(
                    item.get("command").and_then(Value::as_str),
                    Some("invoke" | "select" | "type" | "key" | "wait")
                )
            });
            let refresh_tree = observe == "ax" || (observe == "auto" && all_ax);
            request.insert("command".into(), json!("batch"));
            request.insert("actions".into(), Value::Array(requests));
            request.insert("observe".into(), json!(observe));
            request.insert("refreshTree".into(), json!(refresh_tree));
            // Top-level app/windowId/input apply to every item that does not
            // carry its own target (the helper inherits request-level target).
            copy_target_options(args, &mut request)?;
            if let Some(include_image) = args.get("includeImage").and_then(Value::as_bool) {
                request.insert("includeImage".into(), json!(include_image));
            }
        }
        other => return Err(anyhow!("unknown computer action: {other}")),
    }
    for key in ["expectedFrameId", "expectedTreeRevision"] {
        if let Some(value) = args.get(key) {
            if !value.is_null() {
                request.insert(key.into(), value.clone());
            }
        }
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

/// Build the automatic screenshot request attached to an `action=tree`
/// result (`includeScreenshot` or the no-actionable visual fallback). It
/// targets the same app/window the tree inspected and, like the post-action
/// refresh, keeps the JPEG ephemeral (`persist: false`).
fn tree_fallback_screenshot_request(request: &Value, response: &Value) -> Value {
    let mut shot_request = json!({"command": "screenshot", "persist": false});
    let requested_app = request
        .get("app")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|app| !app.is_empty());
    let target_app = requested_app.map(str::to_string).or_else(|| {
        // No explicit app: resolve the same app the tree inspected
        // so the fallback captures its window, not the whole screen.
        let info = response.get("app")?;
        let bundle = info.get("bundleId").and_then(Value::as_str).unwrap_or("");
        if !bundle.is_empty() {
            return Some(bundle.to_string());
        }
        let name = info.get("app").and_then(Value::as_str).unwrap_or("");
        (!name.is_empty() && name != "Application").then(|| name.to_string())
    });
    if let Some(app) = target_app {
        shot_request["app"] = json!(app);
    }
    if let Some(window_id) = request.get("windowId").and_then(Value::as_str) {
        shot_request["windowId"] = json!(window_id);
    }
    shot_request
}

fn post_action_screenshot_request(action: &str) -> Value {
    // Internal post-action refresh: the observation is ephemeral, so skip
    // writing the JPEG file (explicit screenshot/zoom calls still persist).
    if action == "wait" {
        json!({"command": "screenshot", "followApp": true, "persist": false})
    } else {
        json!({
            "command": "screenshot",
            "waitForNewFrameMs": POST_ACTION_NEW_FRAME_WAIT_MS,
            "followApp": true,
            "persist": false
        })
    }
}

fn structured_result_summary(response: &Value) -> Option<String> {
    const KEYS: [&str; 5] = [
        "completedSteps",
        "failedStep",
        "dispatch",
        "observation",
        "verification",
    ];
    if !KEYS.iter().any(|key| response.get(*key).is_some()) {
        return None;
    }
    let mut summary = serde_json::Map::new();
    for key in KEYS {
        summary.insert(
            key.into(),
            response.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    Some(format!("Result: {}", Value::Object(summary)))
}

fn computer_handler(args: Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        if !computer_use::settings_enabled() {
            return Err(anyhow!("Computer Use is unavailable in this build."));
        }
        let (action, request) = parse_action(&args)?;
        let session_id = PROGRAM_SESSION
            .try_with(|program| program.session_id().to_string())
            .ok()
            .filter(|session| !session.is_empty());
        // The session opt-in is live, like the global setting: toggling it off
        // during a run fences off any later direct or replayed tool call.
        if PROGRAM_SESSION
            .try_with(|program| program.is_enabled())
            .is_ok_and(|enabled| !enabled)
        {
            return Err(anyhow!("Computer Use is turned off for this session."));
        }
        // Accessibility actions return text (tree/invoke/select, and an
        // AX-only batch refreshes the tree) and deliberately do not capture a
        // screenshot: they are the cheap background path. Every platform now
        // implements the same AX protocol; if a platform reports AX
        // unavailable at runtime (e.g. AT-SPI bus missing on Linux), fall back
        // to a screenshot observation below.
        let refreshes = match action.as_str() {
            "screenshot" | "zoom" | "tree" | "image" | "invoke" | "select" | "type" | "key"
            | "set_value" | "perform_action" | "select_text" | "list_actions" => false,
            "batch" => !request
                .get("refreshTree")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            _ => true,
        };
        // Helper IPC and image capture are blocking; keep them off the async
        // worker threads so one action does not stall unrelated tasks.
        let (action, response) = tokio::task::spawn_blocking(move || -> Result<(String, Value)> {
            let mut refreshes = refreshes;
            let mut response = computer_use::call_in_session(&request, session_id.as_deref())?;
            // If an accessibility tree exposes no actionable control (canvas,
            // custom-drawn or image UI), the text tree alone cannot be acted
            // on. Attach that app's window screenshot in the same call so the
            // model gets AX context plus pixels without a second round trip.
            let include_tree_screenshot = request
                .get("includeScreenshot")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let no_actionable = response.get("actionableCount").and_then(Value::as_u64) == Some(0);
            if action == "tree" && (include_tree_screenshot || no_actionable) {
                let note = if no_actionable {
                    "AX tree exposes no actionable controls; attached a visual fallback."
                } else {
                    "Attached a window screenshot alongside the AX tree."
                };
                let shot_request = tree_fallback_screenshot_request(&request, &response);
                if let Ok(mut shot) =
                    computer_use::call_in_session(&shot_request, session_id.as_deref())
                {
                    let shot_text = shot
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(object) = shot.as_object_mut() {
                        object.insert("text".into(), json!(format!("{note}\n{shot_text}")));
                    }
                    response = computer_use::merge_action_observation_owned(response, shot);
                }
            }
            // If the helper had an action succeed but could not refresh its
            // accessibility tree (for example AT-SPI is absent on Linux), do
            // not drop the visual observation: fall back to a screenshot.
            if response.get("axUnavailable").is_some() {
                refreshes = true;
            }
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
                response = match computer_use::call_in_session(&shot_request, session_id.as_deref())
                {
                    Ok(shot) => computer_use::merge_action_observation_owned(response, shot),
                    Err(error) => computer_use::action_receipt_with_observation_error(
                        &response,
                        &error.to_string(),
                    ),
                };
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
        let structured = structured_result_summary(&response);
        let mut output = if action == "screenshot" || action == "zoom" {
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
            summary
        } else {
            text
        };
        if let Some(line) = structured {
            output.push('\n');
            output.push_str(&line);
        }
        if let Some(observation) = computer_use::observation_from_response_owned(0, response) {
            // Screenshot observations are attached to the next model request
            // by the run loop; this tool result stays short and text-only.
            store_observations(observation.caption, observation.image_data_urls);
        } else {
            clear_observation();
        }
        Ok(output)
    })
}

pub fn computer_tool() -> AgentTool {
    make_tool(
        "computer",
        "See the screen and control desktop apps on this computer. Prefer the accessibility path for standard controls: action=tree (optionally with app; showDiff=true returns only changes since the previous comparable tree; includeScreenshot=true also attaches that app's window screenshot where window capture is supported: macOS/Windows/Linux; Android crops the target package window when bounds are available, else full display) returns the app's accessibility tree with element ids (if no actionable controls exist, a window screenshot is attached automatically), action=invoke (or a batch of invokes) presses a control by id, action=select selects a row/cell/list item (for file lists, then use a directed key such as return or cmd+o), action=set_value writes a control value, action=perform_action runs an advertised accessibility action, action=select_text selects or places the caret beside literal text, and action=list_actions lists the actions an element advertises. AX is platform-native on macOS (AX), Windows (UI Automation), Linux (AT-SPI when available) and Android (uiautomator); macOS/Windows/Linux AX actions run in the background without moving the pointer, while Android AX invoke/select/set_value use the foreground `input tap` path (route=system). Pixel actions (screenshot, zoom, click, double_click, right_click, drag, type, key, scroll, wait) work from the latest screenshot; x/y coordinates are always integer pixels in that image (origin top-left), or 0..999 thousandths of the frame width/height when relative=true. On macOS click/type/key/drag/scroll are app/window-directed by default; Windows/Linux use window/app-directed PostMessage/XSendEvent and fall back automatically to system input when the target rejects directed input (the receipt reports route=system and foregroundChanged); Android pixel input uses the foreground input path and an app name/package is resolved and brought to the foreground first. Pass app or input=\"system\" to override; modifiers are supported on clicks/drags, and held mouse buttons/keys are reported in the receipt until released (system input is the most disruptive choice). action=screenshot with app captures just that app's window at native resolution on macOS/Windows/Linux (Android crops the target package window from dumpsys bounds, falling back to full display). On AX-capable platforms type and key return a refreshed accessibility tree (no screenshot) so text/value changes can be verified cheaply. Use action=batch with an `actions` array to run several deterministic actions in ONE call and one model turn; a batch of only AX-like items (invoke, select, type, key, wait) returns a refreshed tree (no screenshot), while a batch with pixel actions returns one fresh screenshot after the whole batch (observe=ax or screenshot overrides); if AX is unavailable the tool falls back to a screenshot. Actions report dispatch, not verified completion: verify from the returned tree or screenshot (or structured verification) before deciding the next step, and after any error re-observe instead of retrying blindly. Use action=image with imageId to fetch a cached screenshot omitted via includeImage:false. Results include completedSteps, failedStep, dispatch, observation and verification fields; a failed follow-up observation keeps the action receipt.",
        computer_schema(),
        computer_handler,
        vec![
            "Use the least disruptive path that completes the task: background accessibility actions (invoke/select/set_value/perform_action on element ids) do not move the pointer or steal focus; app-directed input (app=...) works without activating the app; foreground activation or input=\"system\" is reserved for cases where background actions fail or a real system gesture is required. Start in the background.",
            "Prefer accessibility over pixels when it works: call action=\"tree\" (pass app when the target is not frontmost on macOS/Windows/Linux; Android resolves an app name or package and launches the target if needed, otherwise reads the active window) to list controls with element ids, then action=\"invoke\" with an id (or action=\"select\" for a selectable row such as a Finder/Explorer file row), or one action=\"batch\" of ids. Use action=\"set_value\" (id + value) for text fields/controls whose value is directly settable. Use action=\"list_actions\" first when you need an action beyond the default invoke, then action=\"perform_action\" with id + axAction. Use action=\"select_text\" with id + text (optional prefix/suffix/selectionType) to select a literal occurrence or place the caret beside it. A batch of only invoke/select/type/key/wait items returns a refreshed accessibility tree instead of a screenshot: use that text to verify the change, and skip an extra screenshot when the tree already shows the result. On AX-capable platforms standalone invoke/select/set_value/perform_action/select_text/type/key return a refreshed tree; do not call screenshot just to confirm text already visible there. After a mutating action on a large tree, call action=\"tree\" with showDiff=true to get only the changed lines instead of re-reading the whole tree. If a control is not in the tree, has no settable value/action, is custom-drawn, or you need to see layout/visual state (bold, color, image, canvas), fall back to screenshot + click, or use observe=\"screenshot\" / includeScreenshot=true.",
            "Keyboard and pointer input is app/window-directed by default on macOS and window/app-directed on Windows/Linux with automatic system fallback: pass app (or rely on the app from the latest tree/screenshot) and it reaches that app even when another app is frontmost; Windows/Linux use PostMessage/XSendEvent and fall back automatically to foreground events when directed input is unsupported or rejected. Use input=\"system\" only when a directed event is ignored or a system-level gesture is needed. On Android, AX invoke/select use foreground `input tap` (route=system), the same as pixel click/type/key, which also go to the foreground app; when app is set to a package or application name, the backend resolves it from installed packages and brings it to the foreground first (returning app_not_found if launch fails).",
            "Finder file lists have selectable rows and textfields but rows do not advertise AXPress: action=\"select\" the row id, then action=\"key\" with return or cmd+o (app-directed) opens it. Rename with select/field id, set_value when AXValue is settable, or directed cmd+a + type while the row is selected.",
            "All coordinates for the computer tool are integer pixels in the latest screenshot it returned by default; never convert to screen points yourself. If you have normalized 0..999 coordinates, pass relative=true with integer x/y (or x1/y1/x2/y2) in 0..999; the helper maps them across the latest frame.",
            "Before acting on a new screen, call action=screenshot (or action=screenshot with app for just that app's window on macOS/Windows/Linux; Android crops the target package window when bounds are available, else full display). After a pixel action, inspect the fresh screenshot the tool returns; use action=zoom when a target is small.",
            "For a deterministic chain with no observation between steps (click a field, type, press return), send ONE computer call with action=\"batch\" and actions=[...] (1–32 items, same fields as a single action, coordinates from the latest screenshot). Never send several computer calls in one turn for that chain; the batch runs sequentially and returns one fresh screenshot at the end (an invoke/select/type/key/wait-only batch returns a refreshed tree instead; observe=\"ax\" or \"screenshot\" overrides).",
            "For action=zoom pass the region in the latest screenshot pixels as x, y, w, h; coordinates in the returned zoomed image then refer to that zoomed image, and action=screenshot returns a fresh frame again.",
            "Accessibility actions report dispatch evidence, not verified completion. A successful tool result means the action was sent; verify the resulting state in the returned tree or screenshot before claiming success. If an action fails (stale_element, no_action, unsupported_action, text_not_found, coords_out_of_bounds, no_screenshot, ax_unavailable), re-observe (tree, screenshot, or tree with showDiff=true) and adjust; never replay uncertain input blindly. If the user denies access to an app, or a sensitive prompt (password, payment, 2FA, system permission dialog) appears, stop and ask the user instead of trying to bypass it.",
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

        let (_, request) = parse_action(&json!({
            "action": "tree", "app": "Calculator", "includeScreenshot": true
        }))
        .unwrap();
        assert_eq!(request["command"], "tree");
        assert_eq!(request["includeScreenshot"], true);
        assert!(schema["properties"].get("includeScreenshot").is_some());

        let (action, request) = parse_action(&json!({"action": "invoke", "id": "14"})).unwrap();
        assert_eq!(action, "invoke");
        assert_eq!(request, json!({"command": "invoke", "id": "14"}));
        assert!(parse_action(&json!({"action": "invoke"})).is_err());
        assert!(parse_action(&json!({"action": "invoke", "id": "  "})).is_err());

        let (action, request) = parse_action(&json!({"action": "select", "id": "44"})).unwrap();
        assert_eq!(action, "select");
        assert_eq!(request, json!({"command": "select", "id": "44"}));
        assert!(parse_action(&json!({"action": "select"})).is_err());

        let (action, request) = parse_action(&json!({
            "action": "type", "text": "hello", "app": "TextEdit", "input": "system"
        }))
        .unwrap();
        assert_eq!(action, "type");
        assert_eq!(request["command"], "type");
        assert_eq!(request["refreshTree"], true);
        assert_eq!(request["app"], "TextEdit");
        assert_eq!(request["input"], "system");

        let (_, request) = parse_action(&json!({
            "action": "key", "key": "cmd+o", "app": "Finder"
        }))
        .unwrap();
        assert_eq!(request["command"], "key");
        assert_eq!(request["refreshTree"], true);
        assert_eq!(request["app"], "Finder");

        let (_, request) = parse_action(&json!({
            "action": "click", "x": 1, "y": 2, "app": "Calculator", "input": "app"
        }))
        .unwrap();
        assert_eq!(request["app"], "Calculator");
        assert_eq!(request["input"], "app");

        let (_, request) = parse_action(&json!({
            "action": "screenshot", "app": "com.apple.calculator", "maxWidth": 900
        }))
        .unwrap();
        assert_eq!(request["command"], "screenshot");
        assert_eq!(request["app"], "com.apple.calculator");
        assert_eq!(request["maxWidth"], 900);

        let (_, streamed) = parse_action(&json!({
            "action": "screenshot", "stream": true
        }))
        .unwrap();
        assert_eq!(streamed["command"], "screenshot");
        assert_eq!(streamed["stream"], true);
        let (_, not_streamed) = parse_action(&json!({
            "action": "screenshot", "stream": false
        }))
        .unwrap();
        assert_eq!(not_streamed["stream"], false);
        assert!(computer_schema()["properties"].get("stream").is_some());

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
        assert_eq!(click["followApp"], true);
        assert_eq!(waited["followApp"], true);
        assert_eq!(click["persist"], false);
        assert_eq!(waited["persist"], false);
    }

    #[test]
    fn tree_fallback_screenshot_targets_window_and_does_not_persist() {
        let (_, request) = parse_action(&json!({
            "action": "tree", "app": "Notes", "windowId": "77", "includeScreenshot": true
        }))
        .unwrap();
        let response = json!({"ok": true, "text": "tree", "actionableCount": 0});
        let shot = tree_fallback_screenshot_request(&request, &response);
        assert_eq!(shot["command"], "screenshot");
        assert_eq!(shot["app"], "Notes");
        assert_eq!(shot["windowId"], "77");
        assert_eq!(shot["persist"], false);

        // Without windowId/app, resolve the app the tree inspected and skip persist.
        let (_, plain) = parse_action(&json!({"action": "tree"})).unwrap();
        let inspected = json!({"ok": true, "app": {"bundleId": "com.apple.Notes", "app": "Notes"}});
        let fallback = tree_fallback_screenshot_request(&plain, &inspected);
        assert_eq!(fallback["command"], "screenshot");
        assert_eq!(fallback["app"], "com.apple.Notes");
        assert!(fallback.get("windowId").is_none(), "{fallback}");
        assert_eq!(fallback["persist"], false);

        let named = json!({"ok": true, "app": {"app": "Calculator"}});
        let by_name = tree_fallback_screenshot_request(&plain, &named);
        assert_eq!(by_name["app"], "Calculator");
        assert_eq!(by_name["persist"], false);
    }

    #[test]
    fn explicit_screenshot_persists_by_default_and_honors_explicit_true() {
        let (_, explicit) = parse_action(&json!({"action": "screenshot"})).unwrap();
        assert_eq!(explicit["command"], "screenshot");
        // No persist:false on explicit user screenshots; helper default persists.
        assert!(explicit.get("persist").is_none(), "{explicit}");
        let (_, zoom) = parse_action(&json!({
            "action": "zoom", "x": 0, "y": 0, "w": 10, "h": 10
        }))
        .unwrap();
        assert!(zoom.get("persist").is_none(), "{zoom}");
        let (_, forced) = parse_action(&json!({
            "action": "screenshot", "persist": true
        }))
        .unwrap();
        assert_eq!(forced["persist"], true);
        let (_, opted_out) = parse_action(&json!({
            "action": "screenshot", "persist": false
        }))
        .unwrap();
        assert_eq!(opted_out["persist"], false);
    }

    #[test]
    fn window_id_target_passes_through_for_actions_and_batch() {
        let schema = computer_schema();
        assert!(schema["properties"].get("windowId").is_some());
        let batch_props = schema["properties"]["actions"]["items"]["properties"]
            .as_object()
            .unwrap();
        assert!(batch_props.contains_key("windowId"));

        for (action, args) in [
            (
                "screenshot",
                json!({"action": "screenshot", "app": "Notes", "windowId": "42"}),
            ),
            (
                "tree",
                json!({"action": "tree", "app": "Notes", "windowId": "42"}),
            ),
            (
                "click",
                json!({"action": "click", "x": 1, "y": 2, "app": "Notes", "windowId": "42"}),
            ),
            (
                "drag",
                json!({"action": "drag", "x1": 1, "y1": 2, "x2": 3, "y2": 4, "windowId": "42"}),
            ),
            (
                "scroll",
                json!({"action": "scroll", "dy": -1, "x": 5, "y": 6, "windowId": "42"}),
            ),
            (
                "type",
                json!({"action": "type", "text": "hi", "app": "Notes", "windowId": "42"}),
            ),
            (
                "key",
                json!({"action": "key", "key": "return", "windowId": "42"}),
            ),
            (
                "invoke",
                json!({"action": "invoke", "id": "4", "app": "Notes", "windowId": "42"}),
            ),
            (
                "select",
                json!({"action": "select", "id": "5", "windowId": "42"}),
            ),
        ] {
            let (parsed, request) = parse_action(&args).unwrap();
            assert_eq!(parsed, action);
            assert_eq!(request["windowId"], "42", "{action}: {request}");
            if args.get("app").is_some() {
                assert_eq!(request["app"], "Notes", "{action}: {request}");
            }
        }

        // Numeric window ids are normalized to the helper's string form.
        let (_, numeric) = parse_action(&json!({
            "action": "screenshot", "windowId": 15604
        }))
        .unwrap();
        assert_eq!(numeric["windowId"], "15604");

        // Batch top-level target and per-item target both survive parsing.
        let (action, batch) = parse_action(&json!({
            "action": "batch",
            "app": "Notes",
            "windowId": "42",
            "input": "auto",
            "actions": [
                {"action": "click", "x": 1, "y": 2},
                {"action": "type", "text": "hi", "windowId": "43", "app": "Calc"},
                {"action": "invoke", "id": "4", "windowId": "44"}
            ]
        }))
        .unwrap();
        assert_eq!(action, "batch");
        assert_eq!(batch["app"], "Notes");
        assert_eq!(batch["windowId"], "42");
        assert_eq!(batch["input"], "auto");
        assert_eq!(batch["actions"][0]["command"], "click");
        assert!(batch["actions"][0].get("windowId").is_none());
        assert_eq!(batch["actions"][1]["windowId"], "43");
        assert_eq!(batch["actions"][1]["app"], "Calc");
        assert_eq!(batch["actions"][2]["windowId"], "44");

        // Malformed explicit window ids are rejected instead of silently
        // falling back to another window.
        assert!(parse_action(&json!({"action": "screenshot", "windowId": ""})).is_err());
        assert!(parse_action(&json!({"action": "tree", "windowId": true})).is_err());
        assert!(parse_action(&json!({
            "action": "batch",
            "actions": [{"action": "click", "x": 1, "y": 2, "windowId": []}]
        }))
        .is_err());
    }

    #[test]
    fn action_receipts_survive_screenshot_merge_and_failure() {
        let action = json!({
            "ok": true,
            "text": "Clicked at (10, 20).",
            "dispatched": true,
            "route": "background",
            "foregroundChanged": false,
            "heldInput": {"mouse": ["left"], "keys": []}
        });
        let shot = json!({
            "ok": true,
            "text": "Screenshot attached: 200x100 pixels.",
            "image": "aGVsbG8=",
            "imageWidth": 200,
            "imageHeight": 100,
            "windowId": "42",
            "path": "/tmp/shot.jpg",
            "frontmost": {"app": "Fake"}
        });
        let merged = computer_use::merge_action_observation(&action, &shot);
        assert_eq!(merged["ok"], true);
        assert_eq!(merged["dispatched"], true);
        assert_eq!(merged["route"], "background");
        assert_eq!(merged["foregroundChanged"], false);
        assert_eq!(merged["heldInput"]["mouse"][0], "left");
        assert_eq!(merged["image"], "aGVsbG8=");
        assert_eq!(merged["imageWidth"], 200);
        assert_eq!(merged["windowId"], "42");
        let text = merged["text"].as_str().unwrap();
        assert!(text.contains("Clicked at (10, 20)."), "{text}");
        assert!(
            text.contains("Screenshot attached: 200x100 pixels."),
            "{text}"
        );
        assert_eq!(
            computer_use::observation_from_response(0, &merged)
                .unwrap()
                .image_data_urls
                .len(),
            1
        );

        let batch = json!({
            "ok": true,
            "text": "ok",
            "actionsRun": 3,
            "heldInput": {"mouse": [], "keys": ["shift"]}
        });
        let merged_batch = computer_use::merge_action_observation(&batch, &shot);
        assert_eq!(merged_batch["actionsRun"], 3);
        assert_eq!(merged_batch["heldInput"]["keys"][0], "shift");
        assert!(merged_batch["text"]
            .as_str()
            .unwrap()
            .starts_with("ok\nScreenshot attached"));

        let failed = computer_use::action_receipt_with_observation_error(
            &action,
            "[capture_failed] display lost",
        );
        assert_eq!(failed["ok"], true);
        assert_eq!(failed["dispatched"], true);
        assert_eq!(failed["route"], "background");
        assert_eq!(failed["observationFailed"], true);
        assert_eq!(failed["observationError"], "[capture_failed] display lost");
        assert!(failed.get("image").is_none());
        let failed_text = failed["text"].as_str().unwrap();
        assert!(
            failed_text.contains("Clicked at (10, 20)."),
            "{failed_text}"
        );
        assert!(
            failed_text.contains("follow-up screenshot failed"),
            "{failed_text}"
        );
        assert!(
            failed_text.contains("[capture_failed] display lost"),
            "{failed_text}"
        );
        assert!(
            computer_use::observation_from_response(0, &failed).is_none(),
            "failed observation must not attach an image"
        );
    }

    #[test]
    fn batch_observation_defaults_to_ax_for_invoke_only_and_screenshot_for_pixels() {
        let (_, ax_batch) = parse_action(&json!({
            "action": "batch",
            "actions": [{"action": "invoke", "id": "1"}, {"action": "invoke", "id": "2"}]
        }))
        .unwrap();
        assert_eq!(ax_batch["observe"], "auto");
        assert_eq!(ax_batch["refreshTree"], true);

        let (_, pixel_batch) = parse_action(&json!({
            "action": "batch",
            "actions": [{"action": "click", "x": 1, "y": 2}]
        }))
        .unwrap();
        assert_eq!(pixel_batch["observe"], "auto");
        assert_eq!(pixel_batch["refreshTree"], false);

        let (_, text_batch) = parse_action(&json!({
            "action": "batch",
            "actions": [
                {"action": "select", "id": "4"},
                {"action": "key", "key": "cmd+o", "app": "Finder"}
            ]
        }))
        .unwrap();
        assert_eq!(text_batch["observe"], "auto");
        assert_eq!(text_batch["refreshTree"], true);
        assert_eq!(text_batch["actions"][0]["command"], "select");
        assert_eq!(text_batch["actions"][1]["command"], "key");
        assert_eq!(text_batch["actions"][1]["app"], "Finder");

        let (_, force_ax) = parse_action(&json!({
            "action": "batch",
            "observe": "ax",
            "actions": [{"action": "click", "x": 1, "y": 2}]
        }))
        .unwrap();
        assert_eq!(force_ax["observe"], "ax");
        assert_eq!(force_ax["refreshTree"], true);

        let (_, force_shot) = parse_action(&json!({
            "action": "batch",
            "observe": "screenshot",
            "actions": [{"action": "invoke", "id": "1"}]
        }))
        .unwrap();
        assert_eq!(force_shot["observe"], "screenshot");
        assert_eq!(force_shot["refreshTree"], false);

        let error = parse_action(&json!({
            "action": "batch",
            "observe": "both",
            "actions": [{"action": "invoke", "id": "1"}]
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("observe"), "{error}");
        assert!(schema_has_observe());
    }

    #[test]
    fn element_actions_relative_coordinates_and_show_diff_parse_to_helper_commands() {
        let schema = computer_schema();
        let enum_values = schema["properties"]["action"]["enum"].as_array().unwrap();
        for action in ["set_value", "perform_action", "select_text", "list_actions"] {
            assert!(enum_values.iter().any(|v| v == action), "missing {action}");
        }
        for key in [
            "showDiff",
            "relative",
            "value",
            "axAction",
            "argument",
            "prefix",
            "suffix",
            "selectionType",
        ] {
            assert!(schema["properties"].get(key).is_some(), "missing {key}");
        }

        let (action, request) = parse_action(&json!({
            "action": "tree", "showDiff": true, "app": "TextEdit"
        }))
        .unwrap();
        assert_eq!(action, "tree");
        assert_eq!(request["command"], "tree");
        assert_eq!(request["showDiff"], true);
        assert_eq!(request["app"], "TextEdit");

        let (_, request) = parse_action(&json!({
            "action": "click", "x": 500, "y": 250, "relative": true
        }))
        .unwrap();
        assert_eq!(request["relative"], true);
        assert_eq!(request["x"], 500);

        let (_, request) = parse_action(&json!({
            "action": "drag", "x1": 1, "y1": 2, "x2": 3, "y2": 4, "relative": true
        }))
        .unwrap();
        assert_eq!(request["relative"], true);

        let (_, request) = parse_action(&json!({
            "action": "scroll", "dy": -3, "x": 500, "y": 500, "relative": true
        }))
        .unwrap();
        assert_eq!(request["relative"], true);
        assert_eq!(request["x"], 500);
        assert_eq!(request["dy"], -3);

        let (action, request) = parse_action(&json!({
            "action": "set_value", "id": "4", "value": "Ada"
        }))
        .unwrap();
        assert_eq!(action, "set_value");
        assert_eq!(request["command"], "set_value");
        assert_eq!(request["id"], "4");
        assert_eq!(request["value"], "Ada");
        let error = parse_action(&json!({"action": "set_value", "id": "4"}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("value"), "{error}");

        let (action, request) = parse_action(&json!({
            "action": "perform_action", "id": "4", "axAction": "AXShowMenu"
        }))
        .unwrap();
        assert_eq!(action, "perform_action");
        assert_eq!(request["command"], "perform_action");
        assert_eq!(request["axAction"], "AXShowMenu");
        let error = parse_action(&json!({"action": "perform_action", "id": "4"}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("axAction"), "{error}");

        let (action, request) = parse_action(&json!({
            "action": "select_text",
            "id": "4",
            "text": "Ada",
            "prefix": "Name ",
            "suffix": "!",
            "selectionType": "cursor_after"
        }))
        .unwrap();
        assert_eq!(action, "select_text");
        assert_eq!(request["command"], "select_text");
        assert_eq!(request["text"], "Ada");
        assert_eq!(request["prefix"], "Name ");
        assert_eq!(request["suffix"], "!");
        assert_eq!(request["selectionType"], "cursor_after");
        assert!(parse_action(&json!({
            "action": "select_text", "id": "4", "selectionType": "nope"
        }))
        .is_err());

        let (action, request) = parse_action(&json!({
            "action": "list_actions", "id": "4"
        }))
        .unwrap();
        assert_eq!(action, "list_actions");
        assert_eq!(request["command"], "list_actions");
        assert_eq!(request["id"], "4");
    }

    #[test]
    fn expected_version_guards_parse_into_helper_requests() {
        let schema = computer_schema();
        assert!(schema["properties"].get("expectedFrameId").is_some());
        assert!(schema["properties"].get("expectedTreeRevision").is_some());

        let (_, request) = parse_action(&json!({
            "action": "click",
            "x": 10,
            "y": 20,
            "expectedFrameId": 7,
            "expectedTreeRevision": 3
        }))
        .unwrap();
        assert_eq!(request["expectedFrameId"], 7);
        assert_eq!(request["expectedTreeRevision"], 3);

        let (_, request) = parse_action(&json!({
            "action": "invoke",
            "id": "4",
            "expectedTreeRevision": 12
        }))
        .unwrap();
        assert_eq!(request["expectedTreeRevision"], 12);
        assert!(request.get("expectedFrameId").is_none());

        let (_, request) = parse_action(&json!({
            "action": "batch",
            "expectedFrameId": 9,
            "actions": [{"action": "click", "x": 1, "y": 2}]
        }))
        .unwrap();
        assert_eq!(request["expectedFrameId"], 9);
    }

    #[test]
    fn run_code_schema_accepts_inline_code_or_a_code_file() {
        let schema = computer_run_code_schema();
        assert_eq!(schema["properties"]["code"]["type"], "string");
        assert_eq!(schema["properties"]["codeFile"]["type"], "string");
        // Either parameter satisfies the call; the handler validates that one
        // of them is present.
        assert!(schema.get("required").is_none());
    }

    #[test]
    fn capability_matrix_tool_schema_matches_parser_and_js_facade() {
        let schema = computer_schema();
        let enum_values: Vec<String> = schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
        let expected: Vec<String> = TOOL_ACTIONS.iter().map(|a| a.to_string()).collect();
        assert_eq!(
            enum_values, expected,
            "tool schema enum must match TOOL_ACTIONS"
        );

        for action in TOOL_ACTIONS {
            let sample = match *action {
                "screenshot" => json!({"action": "screenshot"}),
                "zoom" => json!({"action": "zoom", "x": 0, "y": 0, "w": 10, "h": 10}),
                "tree" => json!({"action": "tree"}),
                "invoke" | "select" | "list_actions" => json!({"action": action, "id": "4"}),
                "click" | "double_click" | "right_click" => {
                    json!({"action": action, "x": 1, "y": 2})
                }
                "drag" => json!({"action": "drag", "x1": 1, "y1": 2, "x2": 3, "y2": 4}),
                "type" => json!({"action": "type", "text": "hi"}),
                "key" => json!({"action": "key", "key": "return"}),
                "scroll" => json!({"action": "scroll", "dy": -1}),
                "wait" => json!({"action": "wait", "ms": 1}),
                "batch" => json!({"action": "batch", "actions": [{"action": "wait", "ms": 1}]}),
                "set_value" => json!({"action": "set_value", "id": "4", "value": "v"}),
                "perform_action" => {
                    json!({"action": "perform_action", "id": "4", "axAction": "AXPress"})
                }
                "select_text" => json!({"action": "select_text", "id": "4", "text": "hi"}),
                "image" => json!({"action": "image", "imageId": "img-1"}),
                other => panic!("no sample args for tool action {other}"),
            };
            let (parsed, request) = parse_action(&sample)
                .unwrap_or_else(|error| panic!("parse_action failed for {action}: {error}"));
            assert_eq!(parsed, *action);
            assert_eq!(request["command"], *action);
        }

        let js_schema = crate::computer_use::program::action_schema();
        let js_keys: std::collections::BTreeSet<&str> = js_schema
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mapping = [
            ("screenshot", "screenshot"),
            ("zoom", "zoom"),
            ("tree", "tree"),
            ("invoke", "invoke"),
            ("select", "select"),
            ("click", "click"),
            ("double_click", "doubleClick"),
            ("right_click", "rightClick"),
            ("drag", "drag"),
            ("type", "type"),
            ("key", "key"),
            ("scroll", "scroll"),
            ("wait", "wait"),
            ("batch", "batch"),
            ("set_value", "setValue"),
            ("perform_action", "performAction"),
            ("select_text", "selectText"),
            ("list_actions", "listActions"),
            ("image", "image"),
        ];
        assert_eq!(mapping.len(), TOOL_ACTIONS.len());
        for (tool_action, js_key) in mapping {
            assert!(
                js_keys.contains(js_key),
                "JS action schema missing {js_key} for tool action {tool_action}"
            );
        }
        for key in [
            "waitUntil",
            "expect",
            "verify",
            "fillForm",
            "getCapabilities",
            "lastReceipt",
        ] {
            assert!(js_keys.contains(key), "JS action schema missing {key}");
        }
    }

    #[test]
    fn image_action_and_include_image_round_trip_to_helper_requests() {
        let (action, request) = parse_action(&json!({
            "action": "screenshot", "includeImage": false, "app": "Notes"
        }))
        .unwrap();
        assert_eq!(action, "screenshot");
        assert_eq!(request["includeImage"], false);
        assert_eq!(request["app"], "Notes");

        let (_, zoom) = parse_action(&json!({
            "action": "zoom", "x": 1, "y": 2, "w": 30, "h": 40, "includeImage": false
        }))
        .unwrap();
        assert_eq!(zoom["includeImage"], false);

        let (action, request) =
            parse_action(&json!({"action": "image", "imageId": "img-42"})).unwrap();
        assert_eq!(action, "image");
        assert_eq!(request, json!({"command": "image", "imageId": "img-42"}));
        let (_, by_id) = parse_action(&json!({"action": "image", "id": "img-7"})).unwrap();
        assert_eq!(by_id["imageId"], "img-7");
        assert!(parse_action(&json!({"action": "image"})).is_err());
        assert!(parse_action(&json!({"action": "image", "imageId": "  "})).is_err());
        let schema = computer_schema();
        assert!(schema["properties"].get("imageId").is_some());
        assert!(schema["properties"].get("includeImage").is_some());
    }

    #[test]
    fn structured_result_summary_preserves_dispatch_observation_and_verification() {
        let response = json!({
            "ok": true,
            "text": "Clicked.",
            "completedSteps": 1,
            "failedStep": null,
            "dispatch": {"dispatched": true, "route": "background"},
            "observation": {"kind": "screenshot", "ok": true},
            "verification": {"status": "unknown"}
        });
        let line = structured_result_summary(&response).expect("summary");
        assert!(line.starts_with("Result: "), "{line}");
        let parsed: Value = serde_json::from_str(line.trim_start_matches("Result: ")).unwrap();
        assert_eq!(parsed["completedSteps"], 1);
        assert!(parsed["failedStep"].is_null());
        assert_eq!(parsed["dispatch"]["dispatched"], true);
        assert_eq!(parsed["observation"]["kind"], "screenshot");
        assert_eq!(parsed["verification"]["status"], "unknown");
        assert!(structured_result_summary(&json!({"ok": true, "text": "legacy"})).is_none());

        let action = json!({
            "ok": true,
            "text": "Clicked at (10, 20).",
            "dispatched": true,
            "route": "background",
            "completedSteps": 1,
            "failedStep": null,
            "dispatch": {"dispatched": true, "route": "background"},
            "observation": {"kind": "action", "ok": true},
            "verification": null
        });
        let shot = json!({
            "ok": true,
            "text": "Screenshot attached.",
            "image": "aGVsbG8=",
            "imageId": "img-9",
            "observation": {"kind": "screenshot", "frameId": 7, "imageId": "img-9"},
            "verification": null
        });
        let merged = computer_use::merge_action_observation_owned(action.clone(), shot);
        assert_eq!(merged["dispatched"], true);
        assert_eq!(merged["completedSteps"], 1);
        assert_eq!(merged["dispatch"]["route"], "background");
        assert_eq!(merged["observation"]["kind"], "action");
        assert_eq!(merged["imageId"], "img-9");
        assert!(merged["verification"].is_null());

        let failed = computer_use::action_receipt_with_observation_error(
            &action,
            "[capture_failed] display lost",
        );
        assert_eq!(failed["dispatched"], true);
        assert_eq!(failed["completedSteps"], 1);
        assert_eq!(failed["dispatch"]["dispatched"], true);
        assert_eq!(failed["observationFailed"], true);
        assert_eq!(failed["observationError"], "[capture_failed] display lost");
        assert_eq!(failed["observation"]["kind"], "action");
        assert_eq!(failed["observation"]["ok"], true);
        assert!(failed["verification"].is_null());
    }

    fn schema_has_observe() -> bool {
        let schema = computer_schema();
        schema["properties"]["observe"]["enum"]
            .as_array()
            .is_some_and(|values| values.iter().any(|v| v == "auto"))
    }
}
