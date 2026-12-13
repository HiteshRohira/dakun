#!/usr/bin/env bash
set -euo pipefail

# Ultra-compact release build (~300 KB on Apple Silicon macOS). Set TARGET=<triple> to cross-build.
# Rebuilds libstd with optimize_for_size + panic=immediate-abort and places _main on page 0.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ORDER_FILE="$(mktemp)"
ZIG_WRAPPER=""
trap 'rm -f "$ORDER_FILE" "$ZIG_WRAPPER"' EXIT
printf "_main\n" > "$ORDER_FILE"

TARGET="${TARGET:-$(rustc -vV | awk '/^host:/ { print $2 }')}"
GLIBC_BASELINE="${GLIBC_BASELINE:-2.17}"
STD_FEATURES="optimize_for_size"
EXT=""
if [[ "$TARGET" == *windows-msvc* ]]; then
  FLAGS="--cfg dakun_no_crt -C target-feature=-crt-static -C panic=immediate-abort -Z unstable-options -Z location-detail=none -Z fmt-debug=none -C link-arg=/DEBUG:NONE -C link-arg=/NOCOFFGRPINFO -C link-arg=/EMITTOOLVERSIONINFO:NO -C link-arg=/ENTRY:dakun_entry -C link-arg=/SUBSYSTEM:CONSOLE -C link-arg=/NODEFAULTLIB:msvcrt.lib -C link-arg=/NODEFAULTLIB:vcruntime.lib -C link-arg=/DEFAULTLIB:ucrt.lib -C link-arg=chkstk.obj"
  STD_FEATURES="optimize_for_size,compiler-builtins-mem"
  EXT=".exe"
else
  FLAGS="-C force-unwind-tables=no -C panic=immediate-abort -Z unstable-options -Z location-detail=none -Z fmt-debug=none -C llvm-args=--machine-outliner-reruns=4"
  if [[ "$TARGET" == *apple-darwin* ]]; then
    FLAGS="$FLAGS -C link-arg=-Wl,-dead_strip -C link-arg=-Wl,-order_file,$ORDER_FILE -C link-arg=-Wl,-no_function_starts -C link-arg=-Wl,-no_data_const"
    if [[ "$TARGET" == aarch64-apple-darwin ]]; then
      FLAGS="$FLAGS -C link-arg=-Wl,-fixup_chains"
    fi
  elif [[ "$TARGET" == *unknown-linux* ]]; then
    FLAGS="$FLAGS -C link-arg=-Wl,--gc-sections -C link-arg=-Wl,--as-needed -C link-arg=-Wl,--build-id=none"
    if [[ "$TARGET" == *unknown-linux-musl* ]]; then
      # Dynamic musl so the binary can dlopen system libssl/libz on Alpine (links only libc.musl).
      FLAGS="$FLAGS -C target-feature=-crt-static"
      if command -v ld.lld >/dev/null 2>&1; then
        FLAGS="$FLAGS -C link-arg=-fuse-ld=lld -C link-arg=-Wl,--icf=all"
      fi
    elif command -v zig >/dev/null 2>&1; then
      # Target glibc 2.17 baseline via zig cc so gnu binaries run on Ubuntu 20.04, Debian 11, RHEL 8, AL2, CentOS 7+.
      ARCH="${TARGET%%-*}"
      ZIG_WRAPPER="$(mktemp)"
      cat > "$ZIG_WRAPPER" <<EOF
#!/usr/bin/env bash
args=()
for a in "\$@"; do
  case "\$a" in
    -Wl,--fix-cortex-a53-843419|--fix-cortex-a53-843419|-fuse-ld=lld) continue ;;
    *) args+=("\$a") ;;
  esac
done
exec zig cc -target ${ARCH}-linux-gnu.${GLIBC_BASELINE} "\${args[@]}"
EOF
      chmod +x "$ZIG_WRAPPER"
      FLAGS="$FLAGS -C linker=$ZIG_WRAPPER"
    else
      if [[ "${REQUIRE_GLIBC_BASELINE:-0}" == "1" ]]; then
        echo "error: zig is required to build against glibc ${GLIBC_BASELINE}" >&2
        exit 1
      fi
      if command -v ld.lld >/dev/null 2>&1; then
        FLAGS="$FLAGS -C link-arg=-fuse-ld=lld -C link-arg=-Wl,--icf=all"
      fi
    fi
  fi
fi

RUSTC_BOOTSTRAP=1 RUSTFLAGS="$FLAGS" cargo build \
  --manifest-path "$ROOT/Cargo.toml" \
  --release \
  --target "$TARGET" \
  -Z build-std=std,panic_abort \
  -Z build-std-features="$STD_FEATURES"

BIN="$ROOT/target/$TARGET/release/dakun${EXT}"
mkdir -p "$ROOT/target/release"
cp "$BIN" "$ROOT/target/release/dakun${EXT}"
ls -lh "$ROOT/target/release/dakun${EXT}"
