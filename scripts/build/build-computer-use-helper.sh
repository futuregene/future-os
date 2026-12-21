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

IDENTITY="${FUTURE_CODESIGN_IDENTITY:--}"
echo "  signing $APP_NAME ($IDENTITY)"
codesign --force --deep --sign "$IDENTITY" --identifier "com.futureos.computer-use" "$APP" >/dev/null
codesign --verify --deep --strict "$APP"
echo "  built $APP"
