#!/usr/bin/env bash
# Install the built Computer Use helper into the stable per-user location the
# CLI and desktop app launch from.
#
#   macOS:   ~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app
#   Linux:   ~/.local/libexec/futureos/future-computer-use-helper
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OS_NAME="$(uname -s)"

if [[ "$OS_NAME" == "Darwin" ]]; then
  APP_NAME="FutureOS Computer Use"
  SRC="${FUTURE_COMPUTER_USE_HELPER_SRC:-$ROOT/target/computer-use/$APP_NAME.app}"
  DEST_DIR="${FUTURE_COMPUTER_USE_HELPER_DIR:-$HOME/Library/Application Support/FutureOS/Helpers}"
  DEST="$DEST_DIR/$APP_NAME.app"

  if [[ ! -d "$SRC" ]]; then
    echo "install-computer-use-helper: helper not built at $SRC" >&2
    exit 1
  fi

  mkdir -p "$DEST_DIR"
  rm -rf "$DEST"
  # `cp -R` over a fresh destination is fine; the TCC identity is the signed
  # bundle id + team/designated requirement, not the inode.
  cp -R "$SRC" "$DEST"
  codesign --verify --deep --strict "$DEST"
  if codesign -dv "$DEST" 2>&1 | grep -q '^Signature=adhoc'; then
    echo "  warning: $APP_NAME is ad-hoc signed; rebuilding it reset the macOS" >&2
    echo "           Screen Recording / Accessibility grants. Sign with a stable" >&2
    echo "           identity (FUTURE_CODESIGN_IDENTITY=...) to keep them." >&2
  fi
  echo "  installed $DEST"
  exit 0
fi

if [[ "$OS_NAME" == "Linux" ]]; then
  SRC="${FUTURE_COMPUTER_USE_HELPER_SRC:-$ROOT/target/computer-use-helper/release/future-computer-use-helper}"
  DEST_DIR="${FUTURE_COMPUTER_USE_HELPER_DIR:-$HOME/.local/libexec/futureos}"
  DEST="$DEST_DIR/future-computer-use-helper"

  if [[ ! -f "$SRC" ]]; then
    echo "install-computer-use-helper: helper not built at $SRC" >&2
    exit 1
  fi

  mkdir -p "$DEST_DIR"
  rm -f "$DEST"
  cp "$SRC" "$DEST"
  chmod 755 "$DEST"
  echo "  installed $DEST"
  exit 0
fi

echo "install-computer-use-helper: unsupported host OS: $OS_NAME (use install-computer-use-helper.mjs on Windows)" >&2
exit 1
