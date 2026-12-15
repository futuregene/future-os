#!/usr/bin/env bash
# Install the built macOS Computer Use helper into the stable per-user location
# both the CLI and the desktop app launch from:
#   ~/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP_NAME="FutureOS Computer Use"
SRC="${FUTURE_COMPUTER_USE_HELPER_SRC:-$ROOT/target/computer-use/$APP_NAME.app}"
DEST_DIR="${FUTURE_COMPUTER_USE_HELPER_DIR:-$HOME/Library/Application Support/FutureOS/Helpers}"
DEST="$DEST_DIR/$APP_NAME.app"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "install-computer-use-helper: macOS only" >&2
  exit 1
fi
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
echo "  installed $DEST"
