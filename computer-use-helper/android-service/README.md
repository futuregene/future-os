# FutureOS CUA Android companion service

An optional, user-enabled Android `AccessibilityService` companion for
`future-computer-use-helper`. It lets the helper read the active window's
accessibility tree and invoke native accessibility actions without
`uiautomator dump` / foreground `input` shell commands.

The helper keeps its existing shell/uiautomator path as the default and falls
back to it on any error. The debug APK builds with Gradle + Android SDK 34 once
the SDK is available (`gradle :app:assembleDebug`), and has been exercised on an
Android emulator (tree, frontmost pid, invoke/setValue and screenshot through
the helper's native-service route).

## Layout

| Path | Purpose |
| --- | --- |
| `AndroidManifest.xml` | App + `AccessibilityService` declaration (`BIND_ACCESSIBILITY_SERVICE`). |
| `res/xml/accessibility_service_config.xml` | Service capabilities/flags (window content, view ids, interactive windows). |
| `src/com/futureos/cua/CuaAccessibilityService.kt` | TCP server, tree serializer, action handlers, event ring buffer. |
| `src/com/futureos/cua/MainActivity.kt` | One button that opens the Accessibility settings page. |
| `build.gradle.kts`, `app/build.gradle.kts`, `settings.gradle.kts` | Minimal Gradle skeleton (minSdk 24, compileSdk 34). |

## User enablement

1. Build and install the app (see *Build* below).
2. Open **FutureOS CUA Service** and tap **Open Accessibility settings**
   (or Settings → Accessibility → Installed apps / Downloaded apps).
3. Enable **FutureOS CUA Service** and accept the accessibility permission
   prompt ("View and control the screen" / "Observe your actions").
4. The service binds, configures flags from `accessibility_service_config.xml`,
   and starts listening on `127.0.0.1:17331`.

To make the loopback port reachable from a desktop/`adb shell` helper:

```bash
adb forward tcp:17331 tcp:17331
export FUTURE_CUA_ANDROID_SERVICE=127.0.0.1:17331
```

On-device helpers (Termux) can use `FUTURE_CUA_ANDROID_SERVICE=127.0.0.1:17331`
directly. If the env var is unset, the service cannot be reached, or any call
times out/returns an error, the helper transparently uses the shell
(`screencap` / `uiautomator` / `input`) path.

## Line-delimited JSON protocol

One JSON object per line over TCP on `127.0.0.1:17331`. The Rust client opens a
bounded connection per operation, writes one request line and reads reply
lines until one carries its `id` (unsolicited event lines may be interleaved and
are skipped). Every request has:

```json
{"id":"svc-1","op":"<op>", ...}
```

Every reply has:

```json
{"id":"svc-1","ok":true,"result":{...}}
{"id":"svc-2","ok":false,"error":"node is stale"}
```

### Shared protocol context fields

The companion service accepts the same optional shared-protocol context as the
native helper and echoes it when present so session/target isolation can be
checked across the Rust helper boundary:

- `sessionId` / `helperEpoch` — session and helper-epoch identity. Node ids are
  scoped to the latest `tree` in that session; an id from another session or
  epoch is rejected as stale. The service reports the epoch in `ping`/`status`
  and the Rust helper invalidates references when it changes.
- `requestId` — cached echo of the last outcome for a bounded TTL; the Rust
  helper queries `receipt` after a lost reply instead of replaying an input.
- `target` — requested package/window identity and geometry; replies echo the
  resolved target and window title so a same-package window switch is visible.
- `deadlineMs` — total request budget from queueing through reply; the service
  bounds its main-looper wait (currently 1.2 s) by the smaller of its limit and
  the remaining deadline.
- `includeImage` / `imageId` — tree/observation replies may omit the inline
  image (`includeImage: false`) and return a short-lived `imageId`; the Rust
  helper materializes it with `image` (reported in `capabilities` when
  supported). An evicted handle returns `image_expired` rather than a newer
  frame.
- `capabilities` request (or `status`) — reports service protocol version,
  `sessionContext`, `deadlineMs`, `receipts`, image-handle support and the
  enabled ops; the Rust helper negotiates optional fields from this rather than
  assuming them. A service built without an optional capability must reject or
  explicitly degrade the request, never silently ignore the field.

### Operations

| `op` | Request fields | `result` |
| --- | --- | --- |
| `ping` | — | `{"service":"future-cua-android","protocol":2,"helperEpoch":"<uuid>"}` |
| `status` | — | `{"screenWidth":1080,"screenHeight":2400,"accessibility":true}` |
| `frontmost` | — | `{"package":"...","app":"...","bundleId":"...","pid":123,"windowTitle":"MainActivity"}` |
| `tree` | `maxElements` (default 400, ≤2000), `maxDepth` (default 12, ≤64) | `{"app":"...","pid":123,"windowTitle":"...","treeRevision":7,"truncated":false,"nodes":[...]}` |
| `invoke` | `nodeId` from latest `tree` | `{"message":"invoked with accessibility action (ACTION_CLICK)","action":"ACTION_CLICK"}` — `ACTION_CLICK`, falling back to `ACTION_SELECT` |
| `select` | `nodeId` | `{"message":"selected with accessibility action (ACTION_SELECT)","action":"ACTION_SELECT"}` |
| `setValue` | `nodeId`, `value` (string; empty clears) | `{"message":"text set with accessibility action (ACTION_SET_TEXT)","action":"ACTION_SET_TEXT"}` |
| `events` | `since` (event seq, default 0) | `{"events":[...],"latestSeq":N}` |
| `receipt` | `requestId` | cached outcome for that request (`{"ok":false,"code":"not_found"}` when unknown/expired) |
| `image` | `imageId` | `{"image":"<base64 JPEG>","mime":"image/jpeg","imageId":"..."}` or `{"code":"image_expired"}` |
| `capabilities` | — | protocol version, supported optional fields (`sessionContext`, `deadlineMs`, `receipts`, `imageHandles`), enabled ops |

### Node fields (`tree.nodes[]`)

Compatible with the helper's `AxNode` fields:

- `nodeId` — opaque id for `invoke`/`select`/`setValue` (stale ids are rejected).
- `depth`, `role` (button, textfield, textview, checkbox, radio, switch,
  image, list, scrollarea, group, view, node), `className`.
- `title` (visible text for non-editable nodes), `description`
  (`contentDescription`), `value` (text for editable/`textfield` nodes).
- `id` / `resourceId` — view resource id (`viewIdResourceName` simple name).
- `bounds` — `[left, top, right, bottom]` screen pixels.
- `actionable`, `invokable` (clickable/long-clickable), `selectable`
  (selected/checkable), `settable` (editable text field), `valueWritable`.
- `focused`, `selected`, `enabled`, `patterns` (`Click`, `Select`, `SetText`).

### Forwarded events

`onAccessibilityEvent` records window/content events in a 64-entry ring buffer:

```json
{"event":"accessibility","seq":12,"type":"TYPE_WINDOW_STATE_CHANGED","package":"com.example","className":"com.example.MainActivity","text":"","contentChangeTypes":0}
```

Fetch them incrementally with `{"op":"events","since":<latestSeq>}`.

Example session:

```text
> {"id":"1","op":"tree","maxElements":100,"maxDepth":8}
< {"id":"1","ok":true,"result":{"app":"com.example","pid":123,"windowTitle":"MainActivity","truncated":false,"nodes":[{"nodeId":"n0","depth":0,"role":"button","title":"Save","bounds":[10,20,110,80],"actionable":true,"invokable":true,"settable":false,"selectable":false,"patterns":["Click"]}]}}
> {"id":"2","op":"invoke","nodeId":"n0"}
< {"id":"2","ok":true,"result":{"message":"invoked with accessibility action (ACTION_CLICK)","action":"ACTION_CLICK"}}
```

## Build and dispatch notes

Build (requires Android SDK 34 + JDK 17; `ANDROID_HOME`/`ANDROID_SDK_ROOT`
must point at the SDK; Gradle 8+):

```bash
cd computer-use-helper/android-service
gradle :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n com.futureos.cua/.MainActivity
# Enable "FutureOS CUA Service" in Settings → Accessibility, then:
adb forward tcp:17331 tcp:17331
```

The debug `MainActivity` includes a `CUA test input` EditText for verifying
`ACTION_SET_TEXT` on an emulator/device. The service requires the `INTERNET`
permission only for its loopback TCP listener; no network access is used.

The helper selects the native route only when `FUTURE_CUA_ANDROID_SERVICE` is
set and its bounded `ping` succeeds; any service error resets the probe and
falls back to the shell/uiautomator path. The Rust client forwards the
helper's `sessionId` as the service cache scope, negotiates and sends the
service's advertised `helperEpoch`, assigns a unique `requestId` to mutating
calls, and queries the service `receipt` once after a lost reply before
reporting an error.

Runtime limits / notes:

- Tree/action calls are marshalled onto the main looper with a 1.2 s bounded
  wait; a blocked UI thread returns `ok:false` and the helper falls back to
  shell.
- Node ids refer to the latest `tree` response within the request's
  `sessionId`/`helperEpoch`; after a UI transition call `tree` again. Stale ids
  are rejected and never silently re-pointed to a recycled node.
- `setValue` uses `ACTION_SET_TEXT` (works even if the field has focus
  quirks); it does not emulate keystrokes. The service reports whether the
  write was verified by readback; the Rust helper decides whether the route is
  background or foreground from `click_directed`/action results rather than
  assuming.
- Only the active window root is serialized (interactive-window roots are a
  fallback when `rootInActiveWindow` is null).
- `frontmost` resolves the foreground package's pid through the shell helper
  when Android's `ActivityManager` reports pid 0, so tree metadata matches
  `frontmost()`.

Verification commands:

```bash
python3 benchmark/computer-use/bench.py --self-test
python3 benchmark/computer-use/e2e.py self-test
python3 benchmark/computer-use/bench.py matrix --iterations 12 --warmup 3
make check-docs
cargo test -p future-computer-use-helper
```
