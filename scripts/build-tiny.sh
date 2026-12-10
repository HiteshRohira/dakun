#!/usr/bin/env bash
set -euo pipefail

# Ultra-compact release build (~300 KB on Apple Silicon macOS). Set TARGET=<triple> to cross-build.
# Rebuilds libstd with optimize_for_size + panic=immediate-abort and places _main on page 0.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ORDER_FILE="$(mktemp)"
trap 'rm -f "$ORDER_FILE"' EXIT
printf "_main\n" > "$ORDER_FILE"

TARGET="${TARGET:-$(rustc -vV | awk '/^host:/ { print $2 }')}"
FLAGS="-C force-unwind-tables=no -C panic=immediate-abort -Z unstable-options"
if [[ "$TARGET" == *apple-darwin* ]]; then
  FLAGS="$FLAGS -C link-arg=-Wl,-dead_strip -C link-arg=-Wl,-order_file,$ORDER_FILE"
fi

RUSTC_BOOTSTRAP=1 RUSTFLAGS="$FLAGS" cargo build \
  --manifest-path "$ROOT/Cargo.toml" \
  --release \
  --target "$TARGET" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size

BIN="$ROOT/target/$TARGET/release/dakun"
mkdir -p "$ROOT/target/release"
cp "$BIN" "$ROOT/target/release/dakun"
ls -lh "$ROOT/target/release/dakun"
