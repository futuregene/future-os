# Computer Use

Control desktop apps with `computer` for single actions/observation chains and `computer_run_code` for loops, conditionals and multi-observation scripts. Actions report dispatch evidence, not verified completion: verify the returned tree/screenshot or `verification` before claiming success. On error re-observe (`tree`, `screenshot`, `tree` with `showDiff: true`) and adjust; never replay uncertain input blindly.

## Choose the least disruptive path

1. **Background accessibility** (lowest): `tree`, `invoke`, `select`, `set_value`, `perform_action`, `select_text`, `list_actions` on latest-tree ids — no pointer movement or focus steal on macOS/Windows/Linux; Android AX invoke/select/set_value use foreground input taps (`route: system`).
2. **App/window-directed input**: `click`, `double_click`, `right_click`, `drag`, `type`, `key`, `scroll` with `app`/`windowId` (or `input: "app"`); macOS reaches the target app even when another app is frontmost; Windows/Linux use best-effort directed events with system fallback.
3. **Foreground/system input**: `input: "system"` or activating the app; use only when background fails or a real system gesture is needed.

Prefer AX when it exposes the controls and the result is textual/state-based (buttons, fields, menus, lists, dialogs); use screenshots/zoom for canvas, images, layout, color, drag geometry or missing targets. `showDiff: true` returns only changed lines after a mutating action (first call returns the full tree). A `tree` with no actionable controls auto-attaches a window screenshot. Finder/outline rows may lack AXPress: `select` the row, then `key` `return`/`cmd+o`/`ctrl+o`.

## Coordinates, frames and batch

`computer` coordinates are integer pixels in the latest screenshot it returned, origin top-left; `relative: true` uses 0..999 thousandths of the latest frame. Never convert to screen points yourself. A `windowId` screenshot creates a window-scoped frame; later full-screen screenshots do not move its origin. `zoom` cuts from the un-zoomed base screenshot, so consecutive zooms may cover different regions; `screenshot` returns to the full screen. Use `batch` for deterministic chains with no observation between steps (1–32 items; pixel batches return one fresh screenshot, AX-only batches return a refreshed tree); split when a later step depends on earlier state. Use `waitUntil`/`expect` instead of sleep loops for observable state.

## Shared protocol (v2)

The agent supplies `sessionId`, `deadlineMs`, `helperEpoch` and `target`; do not set these internal fields. Select the app or window with `app` or `windowId`. Helpers partition trees/frames/receipts/held inputs/images by session. Stale `helperEpoch`, target or `frameId`/`treeRevision` returns `stale_epoch`/`stale_target`; re-observe. Only `status`, `list_apps`, `list_windows`, `find_apps`, `state`, `capabilities`, `receipt`, `frontmost` are retried after uncertain transport failure; `tree`/`screenshot`/`zoom` may launch/switch apps, carry `requestId`, and resolve through a receipt or report that dispatch may be unknown. Held buttons/keys are session-owned; release via `release_held`, `cancel`, disconnect cleanup or `leaseMs`. Responses add `completedSteps`, `failedStep`, `dispatch`, `observation`, `verification`; a failed automatic observation keeps the action receipt.

Images: `screenshot`/`zoom` return a short-lived `imageId`; pass `includeImage: false` to omit base64 (`imageOmitted: true`) and fetch later with `image`/`cua.image(imageId)`; expired handles return `image_not_found`. In scripts use `inspect(...)` to attach images (max 4 per call, bounded base64 budget) or `return await cua.screenshot()`.

## Scripted control: `computer_run_code`

`computer_run_code` runs `code` (or `codeFile`) as an async function body with top-level `await`/`return` in a persistent per-session JS context; bindings and app/window handles survive across calls (idle context recycled after 30 min). Use `cua.getActionSchema()` for the complete facade API and option shapes. Core facade: `getCapabilities/getState`, `tree`, `screenshot`, `zoom`, `image`, `click/doubleClick/rightClick/drag/scroll/type/key/wait`, `waitUntil/expect/verify/fillForm`, `invoke/select/setValue/performAction/selectText/listActions`, `batch`, `frontmost/listApps/findApps/getApp/listWindows/getWindow`, `activate/launchApp/show/paste/mouseMove/toggleMouse/sendKeyEvent`, `call`, `lastReceipt`.

- `waitUntil(condition, options?)` / `expect` poll tree/frontmost with bounded timeout (default 3000 ms, max 10000 ms). Conditions: `treeContains`, `treeNotContains`, `valueEquals: {id, value}`, `frontmost`, `windowTitle` (ANDed). `verify` evaluates once and returns `status: "verified"|"mismatch"|"unknown"`; only declared observable values decide.
- `fillForm(fields, options?)` reads the tree once, matches stable `automationId`/id/label, writes with readback, stops on a new page (`new_page` default) or failure, and returns `{ok, filled, total, results, changedFields, stoppedReason, skipped, observation, verification}`; field failures do not throw.
- Runtime: `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval`/`queueMicrotask`/`setImmediate`, `console.*`, `process.platform/arch/pid/version/cwd()`, `require("fs"|"path"|"os")` (sync fs, path and os helpers); `process.cwd()` and relative `codeFile`/fs paths resolve to the session cwd. Timers cannot let a call exceed 30 s; no browser DOM; `window`/`self`/`global` alias `globalThis`.
- `getCapabilities()`/`getState()` report platform, permissions, accessibility, lock/system-input state, coordinate space, protocol fields and frontmost app/screen/apps/windows (Windows `elevated`/`captureAvailable`; if `sessionLocked` or `captureAvailable` is false, stop and ask the user to unlock). App handles carry `getWindows/getWindow/getAccessibilityTree/getScreenshot/invoke/select/listActions/setValue/performAction/selectText/click/.../activate/launch/show`; window handles add `show/activate`. `cua.lastReceipt()` returns the latest raw response without base64. Helper errors throw JS `Error`s with codes like `[stale_element]`, `[stale_epoch]`, `[image_not_found]`; catch or re-observe.

```js
const calc = await cua.getApp("Calculator");
inspect(await calc.getAccessibilityTree({ maxElements: 40 }));
await calc.setValue("2", "64");
inspect((await cua.verify({ treeContains: "64" })).status);
```

## Platform notes and safety

- **macOS**: AX actions are background; app-directed input reaches the observed app/window even when another app is frontmost. Window captures are native; `stream: true` opts into short-burst SCStream with single-capture fallback.
- **Windows**: UIA exposes `automationId`, `class`, `valueWritable`, `patterns`; friendly automation IDs survive refreshes. Pass `windowId` (HWND, decimal/hex) to target a specific background window. WPF/UWP/WinUI pointer input and modifier clicks/drags auto-upgrade to system input (`route` reports the path). Window capture uses visible DWM bounds, with PrintWindow fallback when covered/minimized.
- **Linux**: X11 capture/input accepts `windowId`; Wayland uses portal capture and may lack background input; AT-SPI actions need the accessibility bus (`ax_unavailable` otherwise).
- **Android**: `invoke`/`select`/`set_value` and pixel input use foreground `input tap` (`route: system`); an `app` selector launches/brings the package to front. API 30+ uses `takeScreenshot`; rotation/IME state is reported; non-ASCII `type` uses ADBKeyboard/clipboard/input fallbacks.
- Do not control FutureOS's own windows or approval dialogs. With `input: "system"` bring the target forward first (`cua.activate`/`cua.show` or shell) if FutureOS is in front. Tool or application approval does not cover sensitive or destructive actions inside an app: stop and ask the user explicitly in the conversation for passwords, payments, 2FA, system permission dialogs and destructive confirmations. Act only on what you directly perceive in the latest observation; when done, give a short summary of what you did and verified.
