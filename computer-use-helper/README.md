# FutureOS Computer Use helper

Computer Use is an opt-in FutureOS capability (`computerUse.enabled`, default
`false`) that gives vision-capable models a single `computer` tool: screenshot
observation plus mouse/keyboard actions using integer pixels in the latest
screenshot. When the switch is off, no helper is launched, no OS permission is
queried, and the tool list and system prompt are unchanged.

The helper is a **separate process with its own OS identity**, never compiled
into the `future` CLI binary or the Tauri sidecar. That is what makes macOS TCC
grants stable and correctly attributed.

## Layout

```text
computer-use-helper/
  macos/
    main.swift          AppKit helper: ScreenCaptureKit-compatible screencapture,
                        Accessibility check, CGEvent input, JSON-lines socket
    Info.plist          bundle id com.futureos.computer-use
  README.md
scripts/build/build-computer-use-helper.sh
scripts/install/install-computer-use-helper.sh
```

Canonical per-user install location, shared by the Desktop app and CLI:

```text
~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app
```

On macOS, `make install`, `make install-cli`, `make install-desktop`,
`make install-local` and `make install-desktop-headless` build and install the
helper; `make uninstall` removes it. `future computer-use install [--from APP]`
does the same copy from an already built app.

## Protocol (v1)

One JSON object per line over a user-private Unix socket:

```text
$FUTURE_COMPUTER_USE_SOCKET
  or $FUTURE_HOME/run/computer-use.sock
  or ~/.future/run/computer-use.sock
```

The helper is launched through `open -g` so macOS attributes TCC permissions
to `FutureOS Computer Use`, not to Terminal, the Agent sidecar or `future`.
The socket directory is created with the user's umask; the helper is
single-instance per socket and ignores a second launch.

Requests (`{"command": ...}`):

| command | effect |
|---|---|
| `status` | protocol, version, Screen Recording + Accessibility flags, frontmost app |
| `request_permissions` | triggers the two macOS permission prompts |
| `open_settings` (`pane`: `screen_recording` \| `accessibility`) | opens the matching System Settings pane |
| `frontmost` | `{app, bundleId, pid}` for the frontmost application |
| `screenshot` (`maxWidth` default 1280) | JPEG, image width/height, transform back to screen points |
| `zoom` (`x`, `y`, `w`, `h`, `maxWidth`) | enlarged crop; coordinates then refer to the zoomed image |
| `click` / `double_click` / `right_click` (`x`, `y`) | mouse click in latest screenshot pixels |
| `drag` (`x1`, `y1`, `x2`, `y2`) | left-button drag |
| `type` (`text`) | Unicode keyboard text |
| `key` (`key`, e.g. `cmd+s`) | key combination |
| `scroll` (`dy`, `dx`, optional `x`, `y`) | wheel scroll |
| `wait` (`ms`, max 10000) | sleep |
| `shutdown` | stop the helper |

Responses are `{ "ok": true, ... }` or `{ "ok": false, "code": "...", "error": "..." }`.
Screenshot responses always carry `imageWidth`/`imageHeight`; the Agent writes
those dimensions into the caption of the image attached to the next model
request so the model never mixes up pixel and point coordinate systems.

The Agent captures a fresh screenshot after every mutating action (after a
short settle wait) and attaches it as an ephemeral multimodal user message to
the next request. It is never written to the session journal.

Safety enforced by the helper/Agent:

- mutating input to FutureOS's own windows (`com.futureos.*`) is refused;
- typing is refused while macOS secure event input is active (password fields);
- the user explicitly approves each application the first time in a session,
  even when the general permission level is `all`;
- sensitive prompts (system auth, payment, 2FA) are left to the user.

## macOS packaging

Ad-hoc signing is used by default for development (`FUTURE_CODESIGN_IDENTITY=-`).
TCC tracks the code signing designated requirement, so rebuilding with ad-hoc
signing can reset the grant; use a stable signing identity for day-to-day local
development and `Developer ID Application: ...` in release builds. Release
automation should sign and notarize the `.app` before staging it beside the CLI
or inside `FutureOS.app/Contents/Helpers/`.

## Windows backend (planned; same protocol over a named pipe)

Windows has no TCC bundle identity equivalent, so the helper is a signed
`future-computer-use-helper.exe` staged beside `future.exe` (and inside the
Desktop install directory). Transport: current-user-only named pipe
`\\.\pipe\futureos-computer-use-<SID>` (or loopback TCP with a per-user token),
same JSON-lines framing.

- **Screen capture**: Windows Graphics Capture (`Windows.Graphics.Capture`) for
  the primary monitor, falling back to GDI `BitBlt`; encode JPEG with Windows
  Imaging Component and publish `imageWidth`/`imageHeight` plus virtual-desktop
  origin/scale.
- **Input**: `SendInput` for mouse/keyboard, `SetCursorPos` + `mouse_event`
  fallback; Unicode text via `KEYEVENTF_UNICODE`; key combos mapped to virtual
  keys. No separate permission prompt today, but the Agent's per-app consent
  gate still applies.
- **App identity**: `GetForegroundWindow` → process id → executable path and
  product name; block `futureos.exe` and the helper itself. DPI awareness must
  be per-monitor v2 so screenshot pixels map to physical pixels correctly.
- **Permissions/status**: helper reports `screenRecording: true`,
  `accessibility: true` (not applicable) and a diagnostic if capture fails.
- **Packaging**: `make install-cli` / `make install` copy the signed `.exe`
  beside `future.exe`; `future computer-use status` explains the backend and
  `install` verifies the Authenticode signature.

## Linux backend (planned; same protocol over Unix socket)

Ship a signed/checksummed helper binary beside `future` and install it to
`~/.local/libexec/futureos/computer-use-helper` (or the package's libexec dir).
Socket: `$XDG_RUNTIME_DIR/futureos/computer-use.sock` or the existing
`$FUTURE_HOME/run/computer-use.sock`; same JSON-lines protocol.

Two display-server paths:

- **X11**: capture with XShm/XGetImage on the default root window, input with
  the XTest extension (`XTestFakeMotionEvent`, `XTestFakeButtonEvent`,
  `XTestFakeKeyEvent`), Unicode typing via `xdotool`-style keysym remapping or
  XIM; DPI scale from XRandR. No system permission prompt; report
  `screenRecording`/`accessibility` as true when the display is reachable.
- **Wayland**: use `xdg-desktop-portal` `org.freedesktop.portal.RemoteDesktop` +
  `ScreenCast` (PipeWire frames) and `libei`/`InputEmulation` for input. The
  portal shows its own user consent dialog once and returns a restore token,
  which the helper persists under `$XDG_STATE_HOME/futureos/portal-token`; the
  Agent surfaces the portal denial as a clear permission error. XWayland-only
  windows fall back to the X11 path. A session without a portal (or without
  PipeWire) reports `platformSupported: false` with an actionable error rather
  than silently doing nothing.

Platform detection lives in `agent/src/computer_use/mod.rs`: macOS is implemented;
Windows and Linux currently return `platformSupported: false` with the backend
plan in the status error until their helpers land. The CLI, settings switch,
RPCs, tool schema, approval gate and prompt are platform-neutral and already
shared by all three backends.
