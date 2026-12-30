# FutureOS Computer Use helper

Computer Use is enabled in FutureOS. Its settings page, CLI command, RPC/Tauri
commands, `computer` and `computer_run_code` tools, and prompt section are
available. There are two independent gates: the global `computerUse.enabled`
master switch, and a per-conversation switch (off by default, exposed beside
Persistent Mode in the desktop composer through `get_session_computer_use` /
`set_session_computer_use` and persisted as `computer_use_enabled` in
`session_info`). Both must be on for a vision-capable session to receive the
Computer Use tool schemas and prompt. Turning on the global switch alone never
injects them into unrelated conversations. When either switch is off for a
session, its prompt and tool list stay unchanged; while globally off, no helper
is launched and no OS permission is queried.

The helper is a **separate process with its own OS identity** on macOS, and a
separate native binary on Windows, Linux and Android. It is never compiled into
the `future` CLI binary or the Tauri sidecar. Every platform speaks the same
JSON-lines protocol over a private local transport:

| Platform | Helper artifact | Transport |
|---|---|---|
| macOS | `FutureOS Computer Use.app` (Swift/AppKit) | Unix socket `$FUTURE_HOME/run/computer-use.sock` |
| Windows | `future-computer-use-helper.exe` (Rust) | Named pipe `\\.\pipe\futureos-computer-use-<user SID>` (a `-<hash>` suffix is appended when `FUTURE_HOME` isolates an instance) |
| Linux | `future-computer-use-helper` (Rust) | Unix socket `$FUTURE_HOME/run/computer-use.sock` |
| Android | `future-computer-use-helper` (Rust, on-device) | Unix socket (inside device / adb shell) |

## Layout

```text
computer-use-helper/
  macos/
    main.swift          AppKit helper: screencapture, Accessibility check,
                        CGEvent input, JSON-lines socket
    Info.plist          bundle id com.futureos.computer-use
  native/               Rust helper: shared protocol/app + platform backends
    src/backend/windows.rs   GDI/DXGI capture, UIA AX, PrintWindow window capture, PostMessage/SendInput input
    src/backend/linux.rs     X11 capture + XTEST/XSendEvent input, AT-SPI AX; Wayland native grim/wtype/ydotool fallback
    src/backend/android.rs   uiautomator AX, on-device screencap + input commands
    src/transport/           Unix socket and Windows named pipe
  README.md
scripts/build/build-computer-use-helper.sh          macOS app bundle
scripts/build/build-computer-use-helper-android.sh  Android cross-compile (NDK)
scripts/install/install-computer-use-helper.sh      macOS / Linux install
scripts/install/install-computer-use-helper.mjs     Windows install
```

Canonical per-user install locations, installed by the regular `make install*`
targets:

| Platform | Installed helper |
|---|---|
| macOS | `~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app` |
| Windows | `%LOCALAPPDATA%\FutureOS\Helpers\future-computer-use-helper.exe` |
| Linux / Android Termux | `~/.local/libexec/futureos/future-computer-use-helper` |

`make install`, `make install-cli`, `make install-desktop`, `make install-local`
and `make install-desktop-headless` build and install the helper before the
main binaries. `make build-computer-use-helper` and
`make install-computer-use-helper` remain available on their own; `make
uninstall` removes an installed helper.

Desktop packages also ship the helper so a fresh install satisfies the
Computer Use prerequisites without running `make install`:

- Windows NSIS installers copy the helper into `%LOCALAPPDATA%\FutureOS\Helpers\`.
- Linux `.deb` packages install it to `/usr/libexec/futureos/`; the portable
tarball places it next to `futureos`.
- The macOS app bundle carries `FutureOS Computer Use.app` under
  `Contents/Helpers/`, signed with the app's identity. On first use (and when
  the bundled helper version changes after an app update) the Agent copies it
  to `~/Library/Application Support/FutureOS/Helpers/` and verifies its
  signature before launching it from there. macOS attributes Screen Recording
  of an app nested inside another app bundle to the outer app on macOS 26, so
  the helper must run from its own independent location for its permission to
  be checked correctly.

## Protocol (v1)

One JSON object per line; requests are `{"command": ...}`.

| command | effect |
|---|---|
| `status` | protocol, version, process `pid`, platform, permission flags, screen size, frontmost app |
| `request_permissions` | trigger OS permission prompts where they exist (macOS); also floats the same drag panel for when the prompt sends the user to System Settings |
| `open_settings` (`pane`: `screen_recording` \| `accessibility`, optional `showDragPanel` default `true`) | open the macOS System Settings pane and float a small non-activating “drag me” panel holding this helper’s own app icon, so users can drag FutureOS Computer Use straight into the permission list (System Settings accepts a `public.file-url` drop; the `+` picker stays available as a fallback). The panel closes when dropped, after 120 s, when a status reply reports both grants, or when a second open replaces it; `showDragPanel: false` opens only the pane. Other platforms return `opened: "none"` |
| `frontmost` | `{app, bundleId, pid}` for the frontmost application / foreground package |
| `screenshot` (`maxWidth` default 2048, max 3840, optional `app`, `windowId`, `stream`, `persist` default true, internal `followApp`, optional `includeImage` default true, optional `sessionId`/`helperEpoch`/`target`/`deadlineMs`) | JPEG plus `path` to the persisted file, monotonic `frameId`, `width`/`height`, `imageWidth`/`imageHeight` and `pixelWidth`/`pixelHeight` of the captured frame, transform back to screen coordinates; saved files live under `$FUTURE_HOME/cua-screenshots` (otherwise the temp dir) and the newest 64 are kept. `persist: false` skips the JPEG file write (used for automatic post-action observations) and omits `path`; `true`/omitted persists. With `app` or `windowId` captures that window at its native pixel size up to `maxWidth` instead of the whole display, including background/covered windows, and scopes the returned coordinate frame to that target (a later global screenshot does not overwrite it); `windowId` is not polluted by full-display captures. `followApp` keeps a post-action refresh on the active window frame. `includeImage: false` (or the binary-attachment negotiation announced by `capabilities`) skips the inline Base64 `.image` and returns a short-lived `imageId` that `command: "image"` materializes on demand; an expired or evicted handle returns `code: "image_expired"` rather than silently substituting a newer frame. Response `captureMode` names the path: `screenshot_manager` (default SCScreenshotManager single capture), `stream` (short-burst SCStream fast path, see below) or `screencapture` (legacy process fallback). `stream: true` opts into the short-burst fast path for full-screen captures (`app`/`windowId`/`followApp` take precedence and use the single-capture paths): the helper starts an SCStream on demand, keeps only the latest frame (bounded queue depth 1, older frames dropped), returns a frame only when its capture timestamp is at or after the request start so a frame captured before a mutating action is never returned (it waits a bounded ~0.45 s for a newer frame and otherwise falls back to a single capture with `captureMode: "screenshot_manager"` and `streamFallback: true`), and stops the stream after a bounded idle period of 1.5 s (`streamIdleStopMs`) so no long-running capture service persists. Stream responses also carry `streamSequence`, `streamFrameAgeMs` and `streamIdleStopCount` |
| `image` (`imageId`, optional `maxWidth`, `persist` default false) | materialize a previously returned image handle as Base64 JPEG (or persist it when `persist: true`); the handle is scoped to the session/target that produced it and reports `code: "image_expired"` after eviction |
| `zoom` (`x`, `y`, `w`, `h`, `maxWidth`, optional `app`, `windowId`, `persist` default true) | enlarged crop of the latest screenshot frame (full screen or per-window), keeping the frame's `windowId`/`windowTitle`/`pixelWidth`/`pixelHeight`; coordinates then refer to the zoomed image and a new monotonic `frameId` is returned. A zoom never becomes the base for the next zoom, so consecutive zooms may target different regions of the same base frame. `expectedFrameId` on a zoom is checked against the un-zoomed base frame |
| `tree` (`app` optional, `windowId` optional, `maxElements`, `maxDepth`, `showDiff`) | accessibility tree of the app (frontmost/active window when `app` omitted; an explicit `windowId` targets that window, including a background window of a multi-window app): macOS AX, Windows UI Automation, Linux AT-SPI (when the accessibility bus is available), Android `uiautomator` hierarchy (or the optional companion service). Actionable controls and selectable rows get `[id] role ...`, pure layout groups are flattened, and the payload reports `actionableCount`; Windows lines also include `valueWritable`, `automationId`, `class` and advertised `patterns` (plus document text through TextPattern and checked state on toggles); replaces the current element-id map and records the target window for later directed input. `id` accepts a positional `[id]` from the latest tree, a bare `automationId`, or `automationId:NAME`. `showDiff: true` returns only `+ added` / `- removed` lines (element ids ignored) since the previous comparable tree, or a note when nothing changed; responses carry monotonic `treeRevision` per app/window target and, when comparable, `changed` and `previousTreeRevision` |
| `invoke` (`id`) | perform the element's default accessibility action in the background (macOS AXPress/AXPick/AXOpen/AXConfirm, Windows Invoke/Toggle/SelectionItem, Linux AT-SPI action, Android tap at the control center); standalone calls refresh and return the tree |
| `select` (`id`, optional `refresh`) | select a row/cell/list item (macOS AXSelected, Windows SelectionItem.Select, Linux AT-SPI Selection, Android tap); refreshing the tree by default |
| `set_value` (`id`, `value`) | write a string/number/bool value to a control (macOS AXValue, Windows UI Automation Value/RangeValue, Linux AT-SPI EditableText); refreshing the tree by default. On Windows, controls exposing only RangeValue use that pattern, and a numeric `textfield` written through Value.SetValue is committed with Tab so a numeric spinner publishes its change immediately (the result reports `with UIA Value.SetValue and commit`); a RangeValue failure falls back to focusing the control and replacing its text |
| `perform_action` (`id`, `axAction`, optional `argument`) | perform an advertised accessibility action by name (macOS AX action, Windows UIA pattern action invoke/toggle/select/expand/collapse, Linux AT-SPI Action, Android `tap`); refreshing the tree by default |
| `select_text` (`id`, `text`, optional `prefix`, `suffix`, `selectionType`) | select a literal occurrence (`selectionType: text`, default) or place a collapsed caret (`cursor_before`/`cursor_after`) in a text control (macOS AXSelectedTextRange, Linux AT-SPI Text); refreshing the tree by default |
| `list_actions` (`id`) | return the accessible action names advertised by an element from the latest tree |
| `click` / `double_click` / `right_click` (`x`, `y`, optional `app`, `windowId`, `input`, `relative`, `modifiers`, `button`/`mouseButton` = `left`/`right`/`middle`) | pointer click in latest screenshot pixels for the addressed scope (a window/app screenshot maps that window's pixels; a later global capture does not replace it), or 0..999 frame thousandths when `relative: true`; app/window-directed by default on macOS and `input: auto` on Windows/Linux (Windows verifies the injected event; UWP, WPF and other directed-unsupported targets automatically fall back to the foreground system route). `input: "system"` forces real HID events. `modifiers` (`ctrl`, `shift`, `alt`, `win`) are held for the whole click (Windows uses a system gesture and releases every modifier in reverse order). Click responses carry `dispatched`, `route: background|system`, `foregroundChanged: true|false`, and while any hold is active `heldInput` plus a reminder in `text`. `right_click` defaults to the right button and the other two to the left; passing `button`/`mouseButton` overrides it (middle button is supported on Windows, Linux and Android; Android maps it to a tap) |
| `drag` (`x1`, `y1`, `x2`, `y2`, optional `app`, `windowId`, `input`, `relative`) | left-button drag, app/window-directed by default on macOS and best-effort on Windows/Linux; `relative: true` uses 0..999 thousandths |
| `type` (`text`, optional `app`, `windowId`, `input`, `refreshTree`) | Unicode keyboard text, directed to the target app even when another app is frontmost on macOS and best-effort on Windows/Linux; on Android non-ASCII text uses an installed ADBKeyboard (`ADB_INPUT_TEXT` broadcast with temporary IME switch/restore), then working `cmd clipboard` + paste, then `input text`; `refreshTree` returns the refreshed AX tree |
| `key` (`key`, e.g. `cmd+s`, optional `app`, `windowId`, `input`, `refreshTree`) | key combination, directed to the target app on macOS and best-effort on Windows/Linux; `refreshTree` returns the refreshed AX tree |
| `scroll` (`dy`, `dx`, optional `x`, `y`, `app`, `windowId`, `input`, `relative`) | wheel scroll, app/window-directed by default on macOS and best-effort on Windows/Linux; with `relative: true`, `x`/`y` are 0..999 thousandths and both are required |
| `wait` (`ms`, max 10000) | sleep |
| `receipt` (`requestId`) | fetch the cached outcome of an earlier request that carried `requestId`; returns `{ok: false, code: "not_found", requestId}` when the id is unknown or its 60 s TTL expired |
| `batch` (`actions: [...]`, optional `app`, `windowId`, `refreshTree`) | run 1–32 sequential single actions (click/double_click/right_click/drag/type/key/scroll/wait and `invoke`/`select`) in one request; request-level `app`/`windowId` are inherited by every step that does not set its own; validation is upfront, total wait capped at 15000 ms; returns `actionsRun`; with `refreshTree: true` (default for AX-like batches: invoke/select/type/key/wait) it also returns the refreshed accessibility tree (falls back to a screenshot when AX is unavailable) |
| `paste` (`text`, optional `app`, `windowId`, `format` = `text`/`html`) | put `text` on the clipboard as Unicode text (or as CF_HTML `HTML Format` when `format: "html"`), deliver paste (Ctrl+V) to the target window, then restore the previous clipboard contents unless another writer changed the clipboard in the meantime. Restoring preserves every capturable clipboard format (text, HTML/RTF, images, custom formats), not just text. HTML paste is implemented on Windows; other backends reject `format: "html"` with `unsupported_action` |
| `mouse_move` (`x`, `y`) | move the system pointer to screenshot pixels |
| `toggle_mouse` (`button`: `left`/`right`/`middle`, `down` bool default true, optional `x`, `y`) | press or release a mouse button without a click; responses report the system route, `foregroundChanged`, and `heldInput` with the still-held buttons until released |
| `send_key_event` (`key`, `down` bool default true, optional `app`, `windowId`) | press or release a key (or modifier chord such as `ctrl+a`) for held-key sequences; responses report `dispatched`, `route`, `foregroundChanged: null`, and `heldInput` (mouse buttons and keys) until every hold is released |
| `capabilities` | platform, version, permission flags, `sessionLocked`, method list, coordinate space, `systemPointer`, `keyboard` scopes and `windowTargeting`; shared-protocol extensions report `sessionId`/`helperEpoch` support, `target` scoping, `deadlineMs`, `requestId` receipts with `outcome` classification, `includeImage`/`imageId`/`image` handles, binary-attachment negotiation, `expect`/`waitUntil` and bounded observation queues; Windows also reports `elevated` (process token elevation) and `captureAvailable` (desktop unlocked) |
| `state` | frontmost app, permissions, `sessionLocked`, screen/frame info, running `apps` and `windows` (on Windows `apps`/`windows` are live inventories, same shape as `list_windows`); Windows also reports `elevated` and `captureAvailable` |
| `list_apps` / `find_apps` (`query`) | running + installed application metadata (name, path, pid, running flag); Windows also lists packaged UWP apps with their AUMIDs (`aumid`, `bundleId`, `displayName`, `identity`, `isRunning`) and accepts an AUMID as an app selector |
| `list_windows` (optional `app`) | window info objects (`windowId`, `appName`, `title`, `bounds`, `isOnScreen`, `onCurrentSpace`); `onCurrentSpace` is `null` on Windows when virtual-desktop membership is unknown |
| `activate` (`app`) | bring the app's main window to the foreground |
| `launch_app` (`app`) | launch the app (or focus its window if already running) and return app/window info; on Windows an AUMID (for example `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`) is activated through the AppsFolder shell and its window can then be addressed by the same AUMID or its friendly name |
| `show` (optional `app`, `windowId`) | restore/show a minimized or hidden window without necessarily activating it; reports `shown`, `windowId`, `windowTitle` |
| `shutdown` | stop the helper |

Responses are `{ "ok": true, ... }` or `{ "ok": false, "code": "...", "error": "..." }`.
Optimistic-version fields (P2): requests may carry `expectedFrameId` / `expectedTreeRevision`; the helper validates them before dispatch and returns `{ok: false, code: "stale_target", error: "..."}` on mismatch (zoom compares `expectedFrameId` to the un-zoomed base frame). A request carrying `requestId` is cached in a bounded (32 entries, 60 s TTL) receipt table, echoed back with `requestId`, and a retry with the same id returns the cached response without replaying; `command: "receipt"` resolves the cached outcome after a lost response. Screenshots carry monotonic `frameId`; trees carry monotonic per-target `treeRevision`, and diff responses also carry `changed` and `previousTreeRevision`.

### Shared-protocol extension fields

All request types accept these optional fields; the Agent injects them so the
model never has to write them, and v1 clients that omit them keep the old
behavior (the helper reports any unsupported combination explicitly in
`capabilities` or refuses with an actionable code instead of silently
downgrading):

- `sessionId` + `helperEpoch` — session context and the helper process epoch.
  Trees, frames, focus, transforms and held input are isolated per session and
  target; a target change, permission change, display rotation, sleep/wake or
  helper restart invalidates stale references and bumps `helperEpoch`. Held
  input has a lease; cancel or disconnect releases only keys/buttons held by
  that session. A restart across epochs does not promise exactly-once replay.
- `target` — process instance, window or display, plus geometry and scale
  version; replies echo the resolved target and never silently switch to a
  same-app foreground window. `frameId`/`treeRevision` references are checked
  against that target.
- `deadlineMs` — total budget covering queueing, OS calls and the reply.
  Observation queues are bounded and only merge read-only requests with the
  same target, version, parameters and freshness. Input is single-writer; a
  timed-out queued input is not executed afterwards. Non-interruptible UIA /
  PrintWindow / external commands run in reclaimable workers.
- `requestId` + `command: "receipt"` — only a request known not to have been
  sent may be retried automatically. After dispatch, a lost reply returns
  `unknown`; query the receipt by `requestId` or re-observe, never replay a
  mutating action or a whole batch. Results carry `completedSteps`,
  `failedStep`, `dispatch`, `route`, `observation`, `verification` and an
  outcome distinguishing `rejected`, `dispatched`, `verified`,
  `verification_mismatch` and `unknown`.
- `expect` / `waitUntil` in `batch` — bounded checks over already-observed
  values, selected state, target window or visible controls: baseline, one
  action, wait for the relevant event (or bounded polling when events are
  missing), then a targeted re-read. Screen change alone does not count as task
  completion.
- `includeImage` / `imageId` / `command: "image"` — one encode, materialize on
  demand. `includeImage: false` returns a short-lived `imageId`; `image`
  materializes that exact handle, and `image_expired` is reported explicitly
  after eviction. Internal post-action observations use `persist: false`; the
  observation slot and JS `lastReceipt` reference one image instead of copying
  the Base64 string, with a four-image and total-byte budget that evicts under
  memory pressure.

Verification commands for the shared protocol and benchmark contract:

```bash
python3 benchmark/computer-use/bench.py --self-test
python3 benchmark/computer-use/e2e.py self-test
python3 benchmark/computer-use/bench.py matrix --iterations 12 --warmup 3
make check-docs
cargo test -p future-computer-use-helper
```
Screenshot responses always carry `width`/`height`, `imageWidth`/`imageHeight` and `frameId` (plus `path` when the JPEG could be persisted); the Agent writes
those dimensions into the caption of the image attached to the next model
request so the model never mixes up screenshot pixels and screen coordinates.
`cua.lastReceipt()` exposes the raw response of the most recent helper call so a
program can inspect `route`, `foregroundChanged`, `heldInput`, `axUnavailable`
or the saved screenshot `path` without parsing the returned text.

The Agent captures a fresh screenshot after a mutating pixel action (after a
short settle wait) and attaches it as an ephemeral multimodal user message to
the next request; a per-window frame stays on that same window. An AX-like
batch, a standalone `invoke`/`select`, and `type`/`key` (with `refreshTree`)
return the refreshed accessibility tree instead of taking a screenshot. The
agent tool drops an older screenshot when the current result is AX-only, and
screenshots are never written to the session journal.

Safety enforced by the helper/Agent across platforms:

- mutating input to FutureOS's own windows/apps (`com.futureos.*`,
  `cn.futureos.*`, `futureos.exe`, the helper itself) is refused;
- the user explicitly approves each application the first time in a session,
  even when the general permission level is `all`;
- sensitive prompts (system auth, payment, 2FA) are left to the user;
- on macOS, typing is additionally refused while secure event input is active
  (password fields).

## macOS backend

The independent per-user bundle is launched through `open -g` so macOS
attributes Screen Recording and Accessibility permissions to **FutureOS
Computer Use**, not to Terminal, the Agent sidecar, `future`, or an enclosing
`FutureOS.app` bundle. Ad-hoc signing is used by default for local
development (`FUTURE_CODESIGN_IDENTITY=-`). TCC tracks the code signing
designated requirement, so rebuilding with ad-hoc signing can reset the grant;
use a stable local signing identity for day-to-day development and
`Developer ID Application: ...` plus notarization in release builds.

The macOS helper supports two observation paths besides full-screen pixel
capture:

- **Accessibility tree**: `tree` walks the app's focused/main window with
  `AXUIElement` (bounded by `maxElements`/`maxDepth`, 1.5 s per AX call), reads
  a node's role/subrole/title/description/value/placeholder/enabled/focused/selected
  in one `AXUIElementCopyMultipleAttributeValues` round trip (falling back to
  single reads when unsupported), enables manual accessibility for background
  apps, and returns compact `[id] role "title" desc "..." = "value"` lines,
  numbering actionable controls (AXPress/AXPick/AXOpen/AXConfirm) and
  selectable rows/cells/list items; text, structural wrappers and disabled
  status stay readable but unnumbered, pure layout groups are flattened, and
  menu bars are skipped when no app window is available. `invoke` performs the
  advertised action (Press/Pick/Open/Confirm) without moving the pointer or
  requiring the app to be frontmost; `select` sets AXSelected on a selectable
  row (walking up to 4 parents) so Finder file rows and outlines are operable.
  Standalone `invoke`/`select` refreshes the tree, while calls inside `batch`
  reuse the caller's element ids and rebuild the tree once at the end. `app`
  can be a localized name, bundle id, running PID or `.app` path; a stopped
  app matching a bundle id/path is launched in the background without
  activation.
- **App/window-directed input**: on macOS, click/drag/scroll/key/text use
  SkyLight `SLEventPostToPid` + `CGEventSetWindowLocation` and stamp the target
  window id/pid on the event, so pointer and keyboard input reach the observed
  window even when another app is frontmost and the system pointer does not
  move. `app` selects the target explicitly; `input: "system"` falls back to
  real `cghidEventTap` events. Keyboard chords press modifiers in order and
  release in reverse; text posts Unicode scalars (Return/Tab use their key
  codes).
- **Per-window capture**: `screenshot` with `app` finds the app's largest
  on-screen normal window through the window server and captures it with
  `screencapture -l <windowID>` at native pixel resolution; the returned
  coordinate frame maps those pixels back to global points, so it stays sharp
  even when another window covers it.
- **`batch`** mirrors the native helper's sequential action list (1–32 items,
  15000 ms wait cap, upfront validation) and also accepts `invoke`/`select`
  items and directed `app`/`input` targets. An AX-like batch
  (invoke/select/type/key/wait) refreshes the AX tree by default; `refreshTree`
  lets the agent force a tree or a screenshot observation. When a `tree` result
  has `actionableCount: 0` the agent attaches a window screenshot as a visual
  fallback in the same tool call; `includeScreenshot: true` on `action=tree`
  always attaches that app's window screenshot alongside the tree (AX + visual
  in one call).

## Windows backend

Implemented in `native/src/backend/windows.rs`:

- **Capture**: GDI `BitBlt` / DXGI Desktop Duplication capture, converted to
  RGBA and JPEG-encoded by the Rust `image` crate. The helper process sets
  Per-Monitor DPI Awareness v2 so screenshot pixels and input coordinates are
  physical pixels, and the default capture edge is 2048 px (capped at 3840).
  Window bounds come from DWM `DWMWA_EXTENDED_FRAME_BOUNDS`, so invisible resize
  borders are excluded. Full-screen capture spans the whole virtual desktop across
  monitors (negative virtual origins are preserved in the returned screen
  bounds; DXGI is used when it matches the virtual desktop, otherwise GDI
  BitBlt). `screenshot` with `app` or `windowId` locates the window and, when
  the window is visible and not covered (checked at 25 points with
  `WindowFromPoint`), captures the display through the DWM-visible rectangle;
  this keeps high-DPI WinForms windows complete instead of returning a black
  PrintWindow area. Otherwise it uses `PrintWindow(PW_RENDERFULLCONTENT)` for
  background/covered windows (falling back to a screen crop when it fails or
  returns all zeros), or a BitBlt crop for minimized windows. The frame carries
  `windowId`, `windowTitle`, `pixelWidth`/`pixelHeight` and the window's screen
  bounds for coordinate mapping. `windowId` is the Win32 HWND as a decimal or
  `0x` hex string.
- **Input**: `SetCursorPos` + `SendInput` for foreground system input; clicks,
  drags, wheel/hwheel, keys and text are also sent to a resolved target window
  with `PostMessageW` (window/client coordinates, `WM_CHAR`/`WM_KEYDOWN`/
  `WM_KEYUP` with real scan-code/extended lparams) when that target accepts
  directed input. `input: auto` verifies whether a background click was actually
  accepted and automatically retries with the foreground system route when the
  target is UWP or WPF (or otherwise rejects posted pointer/keyboard messages);
  responses name the route that succeeded and whether foreground focus changed.
  Clicks with `modifiers` use a real system gesture holding each modifier down
  and releasing in reverse order, and the shared layer clears its held-input
  state on release. Held mouse buttons and keys are tracked across calls and
  reported as `heldInput: {mouse: [...], keys: [...]}` with a reminder in `text`
  until released via `toggle_mouse`/`send_key_event`.
  Keyboard combos map to virtual keys resolved on the keyboard layout, Unicode
  text uses `KEYEVENTF_UNICODE` (including surrogate pairs), and missing layout
  modifiers are added via `VkKeyScanW` for single-character combos. `delete`
  is the forward Delete key (`VK_DELETE`) and `backspace` is `VK_BACK`; a
  literal plus works as `+` or a chord ending in `++` (`ctrl++`). Typed text
  normalizes CRLF, lone CR and lone LF to exactly one newline each, so pasted
  Windows text does not produce doubled line breaks. Left, right and middle
  mouse buttons are supported on Windows, Linux and Android, and macOS supports
  middle-button clicks and `toggle_mouse` as well; `click` accepts
  `button`/`mouseButton`.
- **Foreground app / windows / apps**: `GetForegroundWindow` →
  `GetWindowThreadProcessId` → `QueryFullProcessImageNameW`; returns
  executable file name as both `app` and `bundleId` so the FutureOS/helper
  self-control block works. `app` selectors accept process/executable name,
  window title, numeric PID, or a bare executable name resolved on `PATH`
  (`launch_app` falls back to the largest new top-level window when a launch
  target does not match by exe/name before the deadline). `list_windows`
  enumerates visible top-level windows; `list_apps`/`find_apps` merge a live
  process snapshot with Start Menu shortcuts and `App Paths` registry entries;
  `activate` uses `SetForegroundWindow`; `show` restores a minimized or hidden
  window with `SW_SHOWNOACTIVATE` (no focus steal) and reports the actual
  resulting state (`shown` only when visible and not minimized, `restored` only
  when a minimized window actually left the minimized state). `list_windows`
  reports `onCurrentSpace` from the shell's
  `IVirtualDesktopManager.IsWindowOnCurrentVirtualDesktop` query, independently
  of `isOnScreen`; when COM or the query is unavailable it reports `null`
  (unknown Space membership) rather than guessing.
- **Accessibility (UI Automation)**: `tree` resolves the foreground window or
  an `app`/`windowId` selector (process name, executable name/path, window
  title, numeric PID, or HWND), walks the control view with
  `IUIAutomationTreeWalker` (a routed `hwndFocus` is only attributed to the
  window when it is a descendant of that window's root), and formats bounded
  `AxNode` lines. Each line keeps the compact `[id] role` form but adds the
  element's `valueWritable`, stable `automationId`, Win32 `class`, advertised
  UIA `patterns`, current checked/value state, and document text obtained via
  TextPattern (bounded). Controls exposing Invoke, Toggle, SelectionItem,
  ExpandCollapse, Value, RangeValue or text-edit capability get `[id]`,
  including inner edit fields such as a NumericUpDown spinner. Every element
  command resolves the positional id, a bare `automationId`, or
  `automationId:NAME`; duplicate automation ids prefer the current positional
  id. `invoke` calls SelectionItem/Toggle/Invoke, `select` calls
  SelectionItem.Select, both in the background without moving the pointer.
  `select_text` uses the UIA TextPattern (`FindText` on the document range) and
  `set_value`/`perform_action` cover Value/RangeValue/Toggle/ExpandCollapse;
  numeric text fields are committed with Tab after Value.SetValue so spinners
  emit their changed value immediately. The foreground/window payloads also
  expose the root `windowId`/`windowTitle`, and packaged UWP apps are mapped
  from their `ApplicationFrameHost` frame to the real app name and AUMID, which
  can be used with `find_apps`, `launch_app` and `list_windows`. `paste` snapshots **every**
  capturable clipboard format before overwriting it — HGLOBAL formats
  (Unicode/ANSI text, `HTML Format`, RTF, PNG/DIB, file lists, custom
  registered formats) byte-for-byte, `CF_BITMAP`/`CF_PALETTE`/
  `CF_ENHMETAFILE` as real GDI copies; legacy `CF_METAFILEPICT` and private
  GDI-object formats (`0x0300`–`0x03FF`) are skipped. A directed paste first
  sends `WM_PASTE` to the targeted window (the focused child control when it
  belongs to that window), because posted Ctrl+V key messages do not update a
  standard edit control's keyboard state and would insert a literal `v`; if
  the target rejects `WM_PASTE` it falls back to posted Ctrl+V, then to the
  foreground system Ctrl+V. After delivering the paste it
  waits adaptively for the target window to answer a `WM_NULL`
  `SendMessageTimeoutW` round-trip (plus a short grace, minimum 60 ms, bounded
  at 1.2 s; 125 ms fixed grace when there is no window to probe) instead of a
  fixed 150 ms delay, then restores the snapshot — including an originally
  empty clipboard — only when `GetClipboardSequenceNumber` still matches what
  the paste wrote, so another writer's clipboard content is not clobbered.
  `format: "html"` writes the registered `HTML Format` as CF_HTML with
  UTF-8 byte offsets. `paste`/`send_key_event` target the request `windowId`
  first, then the stored AX window or `app`; when that directed paste fails and
  a target was named, the target is brought to the foreground before the
  system Ctrl+V so text does not land in an unrelated app. Pixel input uses
  best-effort PostMessage window-directed events by default and automatic
  SendInput fallback.
- **Permissions**: none required beyond an interactive desktop session; the
  helper reports `screenRecording: true`, `accessibility: true`. `state` and
  `capabilities` report `sessionLocked` from `WTSSessionInfoEx`
  (`SessionFlags == WTS_SESSIONSTATE_LOCK`; `false` when the query fails),
  `elevated` from the process token (`TokenElevation`), and
  `captureAvailable` as the desktop being unlocked.
- **Transport**: per-user named pipe; malformed requests or a dropped client
  do not kill the helper.
- **Build / install**: `make build-computer-use-helper` runs
  `cargo build --release -p future-computer-use-helper --target-dir target/computer-use-helper`;
  `make install-computer-use-helper` copies the `.exe` to
  `%LOCALAPPDATA%\FutureOS\Helpers`; standard `make install*` targets build and
  install it first. The
  dedicated target directory keeps helper builds off the main release build's
  Cargo lock. Release packaging should Authenticode-sign the built executable
  before distribution.

## Linux backend

Implemented in `native/src/backend/linux.rs` for **X11/XWayland and a best-effort Wayland-native fallback**:

- **Capture**: X11 `GetImage` on the default root window; visual masks (or the
  standard 24/32-bit TrueColor fallback) are converted to RGBA, then JPEG.
  `screenshot` with `app` resolves the app's top-level window, captures/root
  crops to its geometry, and returns the window's root bounds. Window capture
  is best-effort (an obscured X11 window may include overlapping pixels).
- **Input**: XTEST (`fake_input`) for foreground system input; buttons, motion,
  drag and key/text events are also sent to a resolved target window with
  `XSendEvent` by default for background app-directed control, with automatic
  fallback to XTEST. Key combos resolve keysyms through the current X11 keymap;
  arbitrary Unicode text temporarily remaps a spare keycode (no `xdotool` or
  clipboard dependency) and restores the mapping afterwards.
- **Foreground app**: `_NET_ACTIVE_WINDOW` → `_NET_WM_PID` → `/proc/<pid>` comm
  and executable.
- **Wayland-native sessions**: when X11/XWayland is unavailable and
  `WAYLAND_DISPLAY` is set, a fallback uses `grim` (or `gnome-screenshot` /
  `spectacle`) for full-screen capture, `wtype` (or `ydotool type`) for text
  and key combos, and `ydotool` for pointer movement/click/drag/wheel. It has
  no window enumeration or background-directed input, so `screenshot app`
  falls back to full display and pixel input is foreground; AT-SPI `tree` /
  `invoke` / `select` still work through the D-Bus accessibility bus. Missing
  tools return an actionable `display_unavailable` error naming the command.
- **Accessibility (AT-SPI)**: `tree` connects to the session D-Bus
  `org.a11y.Bus` to find the accessibility bus, walks the Registry root and
  formats Role/Name/State/Action/Selection/Text nodes; actionable nodes get
  `[id]`. `invoke` performs the element's first AT-SPI action and `select`
  uses the Selection interface (falling back to an action), in the
  background. Without an accessibility bus the helper returns
  `ax_unavailable` and the agent falls back to a screenshot. Pixel input uses
  best-effort XSendEvent window-directed events by default with automatic XTEST
  fallback.
- **Permissions**: none required on X11; the desktop must be reachable by the
  helper process (same user/session as the display).
- **Build / install**: `make build-computer-use-helper` builds the native
  release binary; `make install-computer-use-helper` copies it to
  `~/.local/libexec/futureos/future-computer-use-helper`.

## Android backend

Implemented in `native/src/backend/android.rs`. The helper runs **on the
Android device** (Termux, or via `adb shell`) and drives the UI through the
platform's own shell commands — no Android app or AccessibilityService is
required by default. An optional companion APK (`android-service/`) provides a
native AccessibilityService route; the Rust helper uses it when
`FUTURE_CUA_ANDROID_SERVICE=<host>:<port>` is set and reachable, and otherwise
falls back to the shell/uiautomator path. Companion service quick start:

```bash
cd computer-use-helper/android-service
export ANDROID_HOME="$HOME/Library/Android/sdk" ANDROID_SDK_ROOT="$ANDROID_HOME"
gradle :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell settings put secure enabled_accessibility_services com.futureos.cua/com.futureos.cua.CuaAccessibilityService
adb shell settings put secure accessibility_enabled 1
adb forward tcp:17331 tcp:17331
export FUTURE_CUA_ANDROID_SERVICE=127.0.0.1:17331
```

The service listens on device TCP port 17331 (line-delimited JSON: `ping`,
`status`, `frontmost`, `tree`, `invoke`, `set_value`, `events`) and is
intentionally optional; failure to connect falls back to shell commands.
The debug APK also exposes a `CUA test input` EditText on its MainActivity for
verifying ACTION_SET_TEXT on an emulator/device.

- **Capture**: `screencap -p` (PNG decoded, scaled/JPEG-encoded in the helper).
  `screenshot` with `app` resolves/launches the target package, then crops the
  captured frame to its window bounds parsed from `dumpsys window`
  (`mFrame=`, Android 14 `Frames: ... frame=[...]`, `mAppBounds=Rect(...)`,
  `mBounds=Rect(...)`). Dialog windows use their actual frame; full-screen app
  windows prefer the smaller `mAppBounds` (excluding status/navigation bars).
  Falls back to the full display when no window frame is available.
- **Input**: `input tap` / `input swipe` (drag and scroll), right-click mapped
  to a long press, `input text` for ASCII text (spaces encoded as `%s`, newline
  as Enter, tab as `KEYCODE_TAB`), `input keyevent` and `input keycombination`
  (Android 12+). `cmd` / `command` map to Ctrl on Android (so `cmd+a` selects
  all like on macOS); `super` / `win` / `meta` map to Meta.
  - **Unicode text**: if ADBKeyboard (`com.android.adbkeyboard`) is installed,
    the helper temporarily enables/selects its IME, broadcasts
    `ADB_INPUT_TEXT --es msg <text>`, and restores the previous IME; if the IME
    cannot be activated it falls through. Otherwise it tries `cmd clipboard`
    (`set-primary-clip` / `set`) only when the command is implemented (Android
    builds that print `No shell command implementation.` are skipped), then
    falls back to `input text`. If all fail it returns
    `unicode_input_unavailable` with an ADBKeyboard installation hint.
  - Key names include `home`, `back`, `recents`, `enter`, `space`, `delete`,
    `paste`, `copy`, `cut`, `undo`, `redo`, `refresh`, arrows, volume keys and
    letters/digits.
- **Foreground app**: `dumpsys window` (`mCurrentFocus`) with a fallback to
  `dumpsys activity activities`; empty transition results are retried for up
  to ~600ms, and the focused activity's simple name is exposed as the
  accessibility tree `windowTitle`. `tree` dumps the UI hierarchy first (which
  waits for the UI to settle) and then reads `frontmost`, avoiding empty
  app/title metadata right after back/key navigation.
- **Accessibility (`uiautomator`)**: `tree` runs `uiautomator dump` and parses
  the compressed hierarchy XML, numbering clickable/checkable/input nodes with
  their bounds center; `invoke` and `select` tap that center with `input tap`.
  An `app` selector may be a package name or an application/package name
  fragment (for example `Chrome` or `settings`): installed packages from
  `pm list packages` / `cmd package list packages` are resolved when the
  active package does not already match. A stopped or background target is
  launched with `monkey`, then `am start` as a fallback, polling the foreground
  package for up to ~3.6s + 1.5s; if it still does not come up the helper
  returns `app_not_found` with the active package. If `uiautomator` is
  unavailable the helper returns `ax_unavailable` and the agent falls back to a
  screenshot. Android pixel input still uses the shell's foreground `input`
  path, but when `app` is supplied the backend resolves and brings that app to
  the foreground before sending the tap/swipe/text/key events.
- **Permissions**: `screencap` and `input` work as the `shell` user (adb
  shell). A Termux/app-UID process falls back to `su -c` when root is
  available; otherwise capture fails with an explicit `permission_denied`
  message. Limitations: non-ASCII text works out of the box when ADBKeyboard is
  installed (tested on an Android 14 emulator); without it, Unicode input
  depends on `cmd clipboard` being implemented (many Android 14 builds are not)
  or an `input text` build that accepts non-ASCII; otherwise the helper returns
  `unicode_input_unavailable` instead of a false success. `keycombination`
  needs Android 12+.

Build the device binary with the Android NDK (default `aarch64-linux-android`,
API 24):

```bash
make build-computer-use-helper-android
# Output: target/computer-use/android/aarch64-linux-android/future-computer-use-helper
```

Install/test on a device or emulator:

```bash
adb push target/computer-use/android/aarch64-linux-android/future-computer-use-helper \
  /data/local/tmp/future-computer-use-helper
adb shell chmod 755 /data/local/tmp/future-computer-use-helper
adb shell "nohup env FUTURE_COMPUTER_USE_SOCKET=/data/local/tmp/computer-use.sock \
  HOME=/data/local/tmp /data/local/tmp/future-computer-use-helper --serve \
  >/data/local/tmp/helper.log 2>&1 </dev/null &"
adb shell "env FUTURE_COMPUTER_USE_SOCKET=/data/local/tmp/computer-use.sock \
  /data/local/tmp/future-computer-use-helper --request '{\"command\":\"status\"}'"
```

For a FutureOS Agent on the device, install the helper into the Termux path
(`~/.local/libexec/futureos/future-computer-use-helper`) or point
`FUTURE_COMPUTER_USE_HELPER` at the binary, and make sure the agent and helper
use the same `FUTURE_COMPUTER_USE_SOCKET` if the helper was started manually.
For a remote host controlling a phone over adb, use the helper's `--request`
JSON interface or forward the device socket with `adb forward`/mesh tooling.

## Cross-checking

The helper crate is a workspace member; from the repo root:

```bash
cargo test -p future-computer-use-helper
cargo check -p future-computer-use-helper --target x86_64-unknown-linux-musl
cargo xwin check -p future-computer-use-helper --target x86_64-pc-windows-msvc
make build-computer-use-helper-android
```

Platform detection lives in `agent/src/computer_use/mod.rs`; the CLI, settings
switch, RPCs, tool schema, approval gate and prompt are shared across all
platforms.

## Verification

The helper and Computer Use follow-up contract can be checked from the repo
root without a model or desktop:

```bash
# Shared protocol / benchmark runner + deterministic matrix (Python stdlib only)
python3 benchmark/computer-use/bench.py --self-test
python3 benchmark/computer-use/bench.py matrix --iterations 12 --warmup 3 \
  --out benchmark/computer-use/results/matrix
python3 benchmark/computer-use/e2e.py self-test

# Rust helper tests (platform-specific tests are gated by target os)
cargo test -p future-computer-use-helper

# Documentation gate
make check-docs
```

See `benchmark/computer-use/README.md` for the component suite, frozen-baseline
comparison, protocol matrix, paired A/B runner and real-agent adapter.
