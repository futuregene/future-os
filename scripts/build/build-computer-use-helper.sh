#!/usr/bin/env bash
# Build the macOS Computer Use helper app bundle.
#
# Output: target/computer-use/FutureOS Computer Use.app
# Signing: ad-hoc by default for local development. Release builds set
# FUTURE_CODESIGN_IDENTITY="Developer ID Application: ..." and notarize the app.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT_DIR="${FUTURE_HELPER_OUT_DIR:-$ROOT/target/computer-use}"
APP_NAME="FutureOS Computer Use"
APP="$OUT_DIR/$APP_NAME.app"
SRC="$ROOT/computer-use-helper/macos/main.swift"
PLIST="$ROOT/computer-use-helper/macos/Info.plist"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-computer-use-helper: macOS only (Swift/AppKit helper)" >&2
  exit 1
fi

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$PLIST" "$APP/Contents/Info.plist"

echo "  building $APP_NAME"
xcrun swiftc -O -swift-version 5 \
  -framework Foundation \
  -framework AppKit \
  -framework ApplicationServices \
  -framework CoreGraphics \
  -framework Carbon \
  -framework ScreenCaptureKit \
  "$SRC" -o "$APP/Contents/MacOS/FutureOSComputerUse"

IDENTITY="${FUTURE_CODESIGN_IDENTITY:-}"
if [[ -z "$IDENTITY" ]]; then
  IDENTITIES=()
  while IFS= read -r identity; do
    [[ -n "$identity" ]] && IDENTITIES[${#IDENTITIES[@]}]="$identity"
  done < <(security find-identity -v -p codesigning 2>/dev/null \
    | awk -F'"' '/Developer ID Application:/ { print $2 }')
  if [[ ${#IDENTITIES[@]} -eq 1 ]]; then
    IDENTITY="${IDENTITIES[0]}"
  else
    IDENTITY="-"
  fi
fi
if [[ "$IDENTITY" == "-" ]]; then
  echo "  note: ad-hoc signing resets macOS Screen Recording / Accessibility grants on rebuild." >&2
  echo "        Set FUTURE_CODESIGN_IDENTITY=\"Developer ID Application: ...\" for a stable TCC identity." >&2
fi
echo "  signing $APP_NAME ($IDENTITY)"
SIGN_ARGS=(--force --deep --sign "$IDENTITY" --identifier "com.futureos.computer-use")
if [[ "$IDENTITY" != "-" ]]; then
  # The helper is nested inside FutureOS.app; notarization requires every nested
  # executable to carry hardened runtime and a secure timestamp.
  SIGN_ARGS+=(--options runtime --timestamp)
fi
codesign "${SIGN_ARGS[@]}" "$APP" >/dev/null
codesign --verify --deep --strict "$APP"
echo "  built $APP"
