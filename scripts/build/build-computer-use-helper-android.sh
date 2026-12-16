#!/usr/bin/env bash
# Cross-compile the native Computer Use helper for Android.
#
# Output: target/computer-use/android/<target>/future-computer-use-helper
# Default target is aarch64-linux-android (phones and arm64 emulators).
# The helper runs as a local Android executable (adb shell / Termux / root)
# and talks JSON-lines over a Unix socket; permissions differ from desktop OSes.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET="${FUTURE_ANDROID_TARGET:-aarch64-linux-android}"
API_LEVEL="${FUTURE_ANDROID_API:-24}"

if [[ -z "${ANDROID_NDK_HOME:-}" && -n "${ANDROID_NDK_ROOT:-}" ]]; then
  ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"
fi
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
  for sdk in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" \
    "$HOME/Library/Android/sdk" "$HOME/Android/Sdk" "/usr/local/lib/android/sdk"; do
    if [[ -n "$sdk" && -d "$sdk/ndk" ]]; then
      for ndk in "$sdk"/ndk/*/; do
        if [[ -d "$ndk" ]]; then
          ANDROID_NDK_HOME="${ndk%/}"
        fi
      done
    fi
    if [[ -n "${ANDROID_NDK_HOME:-}" ]]; then
      break
    fi
  done
fi
if [[ -z "${ANDROID_NDK_HOME:-}" || ! -d "$ANDROID_NDK_HOME" ]]; then
  echo "build-computer-use-helper-android: Android NDK not found; set ANDROID_NDK_HOME" >&2
  exit 1
fi

TOOLCHAIN_DIR="$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -maxdepth 1 -mindepth 1 -type d -print -quit)"
if [[ -z "$TOOLCHAIN_DIR" ]]; then
  echo "build-computer-use-helper-android: NDK LLVM prebuilt not found under $ANDROID_NDK_HOME" >&2
  exit 1
fi

case "$TARGET" in
  aarch64-linux-android) CLANG_PREFIX="aarch64-linux-android" ;;
  armv7-linux-androideabi) CLANG_PREFIX="armv7a-linux-androideabi" ;;
  x86_64-linux-android) CLANG_PREFIX="x86_64-linux-android" ;;
  i686-linux-android) CLANG_PREFIX="i686-linux-android" ;;
  *)
    echo "build-computer-use-helper-android: unsupported target $TARGET" >&2
    exit 1
    ;;
esac

CLANG="$TOOLCHAIN_DIR/bin/${CLANG_PREFIX}${API_LEVEL}-clang"
if [[ ! -x "$CLANG" ]]; then
  echo "build-computer-use-helper-android: clang not found at $CLANG" >&2
  exit 1
fi

TARGET_ENV="$(printf '%s' "$TARGET" | tr '[:lower:]-' '[:upper:]_')"
export "CC_${TARGET_ENV}=$CLANG"
export "AR_${TARGET_ENV}=$TOOLCHAIN_DIR/bin/llvm-ar"
export "CARGO_TARGET_${TARGET_ENV}_LINKER=$CLANG"
export "CARGO_TARGET_${TARGET_ENV}_AR=$TOOLCHAIN_DIR/bin/llvm-ar"

RUST_TOOLCHAIN="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml" | head -n 1)"
if [[ -z "$RUST_TOOLCHAIN" ]]; then
  RUST_TOOLCHAIN="stable"
fi

echo "  building future-computer-use-helper for $TARGET (API $API_LEVEL)"
cd "$ROOT"
if command -v rustup >/dev/null 2>&1; then
  rustup run "$RUST_TOOLCHAIN" cargo build --release -p future-computer-use-helper --target "$TARGET"
else
  cargo build --release -p future-computer-use-helper --target "$TARGET"
fi

OUT_DIR="$ROOT/target/computer-use/android/$TARGET"
mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/future-computer-use-helper"
cp "$ROOT/target/$TARGET/release/future-computer-use-helper" "$OUT"
chmod 755 "$OUT"
echo "  built $OUT"
