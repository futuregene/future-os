# Android P3 native capability upgrade — report

Worktree: `/Users/geilige/future-os/.worktrees/cua-p3-android`
Branch: `feat/cua-p3-android` (base `origin/dev-huichen` / `857f70266`)

Tokens: `report-written` `android-p3-checks-passed` `native-service-prototype` `shell-fallback`

## Changes

1. **Native accessibility companion service prototype** (`computer-use-helper/android-service/`):
   - `src/com/futureos/cua/CuaAccessibilityService.kt` — `AccessibilityService`
     listening on `127.0.0.1:17331` (or `port` intent extra), line-delimited JSON
     protocol (`ping`, `status`, `frontmost`, `tree`, `invoke`, `select`,
     `setValue`, `events`). Serializes a node tree with helper-compatible AX
     fields (`nodeId`, `depth`, `role`, `title`, `description`, `value`,
     `id`/`resourceId`, `bounds`, `actionable`, `invokable`, `selectable`,
     `settable`, `valueWritable`, `focused`, `selected`, `enabled`,
     `className`, `patterns`). Performs `ACTION_CLICK`/`ACTION_SELECT`
     (`invoke`), `ACTION_SELECT`, and `ACTION_SET_TEXT` (+ `ACTION_FOCUS`) on
     the main looper with a 1.2 s bounded wait. Records `onAccessibilityEvent`
     window/content events in a 64-entry ring buffer with monotonic `seq`
     returned via `events?since=`.
   - `src/com/futureos/cua/MainActivity.kt` — launcher opening the system
     Accessibility settings page.
   - `AndroidManifest.xml`, `res/xml/accessibility_service_config.xml`,
     `res/values/strings.xml` — `BIND_ACCESSIBILITY_SERVICE` service
     declaration and capability flags (window content, view ids, interactive
     windows, all event types).
   - `README.md` — user enablement / accessibility permission, protocol
     reference, node field mapping, event forwarding, build (`gradle
     :app:assembleDebug`) and `adb forward tcp:17331 tcp:17331` dispatch notes.
   - `settings.gradle.kts`, `build.gradle.kts`, `app/build.gradle.kts` — minimal
     Gradle skeleton (minSdk 24, compileSdk 34); no APK build performed on this
     host.
   - Prototype only: no APK build and no device runtime were available.

2. **Optional Rust service client** (`computer-use-helper/native/src/backend/android_service.rs`,
   compiled on every target so its tests run on the macOS host):
   - `AndroidServiceEndpoint::parse` accepts `host:port`, `tcp://host:port`,
     `host` (default port 17331), bracketed IPv6; rejects empty host/port 0.
   - `encode_service_request` emits one newline-terminated JSON line with `id`
     and `op`. `parse_service_line` parses reply (`ok` bool, `result`, `error`),
     event lines (`event` key) and rejects malformed lines.
   - `AndroidServiceClient` connects per operation with 300 ms connect timeout
     and 900 ms read/write timeouts, skips up to 8 interleaved event lines,
     checks reply id, maps errors to `Err(String)`.
   - `parse_tree_result` converts service JSON nodes to `AxNode`/`AxTree`
     lines via `ax_line` and an actionable target map keyed by node id (bounds
     center + service node id), enforcing `maxElements`/`maxDepth` locally.
   - `parse_status_result` / `parse_frontmost_result` reuse helper layouts.
   - `select_android_route(configured, probe_reachable)` and
     `service_or_fallback` encode the pure fallback rule.

3. **AndroidBackend native-service path** (`computer-use-helper/native/src/backend/android.rs`):
   - Reads `FUTURE_CUA_ANDROID_SERVICE=host:port` at construction. On the first
     operation it probes with a bounded `ping`; only a configured, reachable
     service selects the native route. Any service error resets the probe and
     the operation immediately runs the existing shell path.
   - Native-service path covers `status` (display size), `frontmost`
     (package/pid/window title), `ax_tree` (service tree + node targets),
     `ax_invoke` / `ax_select` / `ax_set_value` (native accessibility actions
     when the tree node carries a service id). If `ax_elements` came from the
     shell/uiautomator XML (no service id) or the service call fails, the
     existing foreground `input tap` / select-all/delete/type shell path runs.
   - Existing shell mode remains the default when the env var is unset.
   - Receipts stay truthful: `directed_input_route()` remains `"system"` for
     foreground shell input; native action receipts are only emitted with an
     `accessibility action` message after the service action succeeded.
   - `ax_perform_action`/`ax_list_actions` stay shell-compatible (`tap`).

4. **Module wiring**: `backend/mod.rs` adds `pub mod android_service;` (no
   target cfg, host-testable).

## Exact commands and results

Pinned toolchain (`export PATH="$HOME/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH"` → `rustc 1.99.1`):

- `cargo check -p future-computer-use-helper --target aarch64-linux-android --all-targets`
  → exit 0 (`Finished dev profile`).
- `cargo fmt -p future-computer-use-helper --check` → exit 0 (`FMT_OK`).
- `cargo test -p future-computer-use-helper` → exit 0: **42 passed, 0 failed**
  (includes 9 new `backend::android_service::tests::*`: endpoint parsing,
  one-line request encoding, reply/error/event parsing, route selection and
  fallback, tree conversion, status/frontmost parsing, loopback round trip with
  interleaved event line, unavailable-service fallback).
- `cargo clippy -p future-computer-use-helper --all-targets -- -D warnings`
  → exit 0 (host).
- `cargo clippy -p future-computer-use-helper --target aarch64-linux-android --all-targets -- -D warnings`
  → fails only on pre-existing `android.rs` lints (lines 468/1528/1713/1994/2696,
  none touched by this change); `cargo check` on the same target is clean.
- `git diff --check 857f70266..HEAD` → exit 0 (after commit).

## Device gaps / uncertainties

- No Android device/emulator runtime on this host: service TCP server, binder
  accessibility calls and event forwarding were compile-reviewed only; the Kotlin
  source and Gradle skeleton were not compiled into an APK (no Android SDK used).
- Host `cargo test` executes only the shared `android_service` module and app
  tests; `android.rs` device tests are cfg(target_os="android") and were compile
  checked only via `cargo check --target aarch64-linux-android --all-targets`.
- Native service `tree` returns only the active window root (interactive windows
  root as fallback); multi-window trees remain a possible follow-up.
- `setValue` via service uses `ACTION_SET_TEXT` without keystroke emulation;
  shell fallback still uses its existing select-all/delete/type sequence.
- `invoke` on service uses `ACTION_CLICK` with `ACTION_SELECT` fallback; nodes
  without click/select support return `ok:false` and fall back to shell tap.
- `FUTURE_CUA_ANDROID_SERVICE` is the only configuration source (env var); no
  config-file key was added.
- Shell fallback remains the default when the service is unreachable; repeated
  operations re-probe with a bounded ping, so a dead localhost port adds at most
  the 300 ms connect timeout before shell execution.
