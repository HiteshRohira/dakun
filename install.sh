#!/bin/sh
# dakun installer for macOS and Linux.
#   curl -fsSL https://raw.githubusercontent.com/HiteshRohira/dakun/main/install.sh | sh
# Options (environment variables):
#   DAKUN_VERSION=v0.2.0      install a specific release (default: latest)
#   DAKUN_INSTALL_DIR=/path   install location (default: ~/.local/bin)
#   DAKUN_LIBC=gnu|musl       override Linux libc detection
set -eu

REPO="HiteshRohira/dakun"
VERSION="${DAKUN_VERSION:-latest}"
DIR="${DAKUN_INSTALL_DIR:-$HOME/.local/bin}"

err() { echo "dakun install: $*" >&2; exit 1; }

detect_linux_libc() {
  if [ -n "${DAKUN_LIBC:-}" ]; then
    echo "$DAKUN_LIBC"
    return
  fi
  if command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
    echo "musl"
    return
  fi
  for p in /lib64/ld-linux-*.so.2 /lib/*/ld-linux-*.so.2 /lib/ld-linux-*.so.1; do
    if [ -e "$p" ]; then
      echo "gnu"
      return
    fi
  done
  for p in /lib/ld-musl-*.so.1; do
    if [ -e "$p" ]; then
      echo "musl"
      return
    fi
  done
  echo "gnu"
}

check_glibc_version() {
  ver=""
  if command -v getconf >/dev/null 2>&1; then
    ver="$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{print $2}' || true)"
  fi
  if [ -z "$ver" ]; then
    return 0
  fi
  major="$(echo "$ver" | cut -d. -f1)"
  minor="$(echo "$ver" | cut -d. -f2)"
  case "$major$minor" in
    *[!0-9]*|"") return 0 ;;
  esac
  if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 17 ]; }; then
    err "dakun requires glibc 2.17 or newer (found glibc $ver); upgrade your OS or build from source"
  fi
}

case "$(uname -s)" in
  Darwin) os=apple-darwin ;;
  Linux)
    libc="$(detect_linux_libc)"
    case "$libc" in
      gnu)
        check_glibc_version
        os="unknown-linux-gnu"
        ;;
      musl) os="unknown-linux-musl" ;;
      *) err "unsupported DAKUN_LIBC '$libc' (expected gnu or musl)" ;;
    esac
    ;;
  *) err "unsupported OS '$(uname -s)'. On Windows run: irm https://raw.githubusercontent.com/$REPO/main/install.ps1 | iex" ;;
esac
case "$(uname -m)" in
  arm64|aarch64) arch=aarch64 ;;
  x86_64|amd64)  arch=x86_64 ;;
  *) err "unsupported architecture '$(uname -m)'" ;;
esac
# Apple Silicon under Rosetta reports x86_64; prefer the native build.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  arch=aarch64
fi

asset="dakun-$arch-$os.tar.gz"
if [ "$VERSION" = latest ]; then
  base="https://github.com/$REPO/releases/latest/download"
else
  base="https://github.com/$REPO/releases/download/$VERSION"
fi

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -qO "$2" "$1"; }
else
  err "need curl or wget"
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $asset ($VERSION)..."
fetch "$base/$asset" "$tmp/$asset" || err "download failed: $base/$asset"
fetch "$base/$asset.sha256" "$tmp/$asset.sha256" || err "checksum download failed"

expected="$(awk '{print $1}' "$tmp/$asset.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
else
  actual="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
fi
[ "$expected" = "$actual" ] || err "checksum mismatch (expected $expected, got $actual)"

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$DIR"
install -m 755 "$tmp/dakun" "$DIR/dakun" 2>/dev/null || { cp "$tmp/dakun" "$DIR/dakun" && chmod 755 "$DIR/dakun"; }

echo "Installed $("$DIR/dakun" --version) to $DIR/dakun"
case ":$PATH:" in
  *":$DIR:"*) ;;
  *) echo "Add it to your PATH:  export PATH=\"$DIR:\$PATH\"" ;;
esac

# Warn about other copies (for example an old `cargo install`) that this install does not update.
old_ifs=$IFS; IFS=:
for d in $PATH; do
  [ -n "$d" ] && [ -x "$d/dakun" ] || continue
  [ "$d/dakun" -ef "$DIR/dakun" ] && continue
  echo "Note: another dakun is at $d/dakun ($("$d/dakun" --version 2>/dev/null || echo "unknown version")). Remove it if it is older."
done
IFS=$old_ifs

cat <<'EOS'

Add these lines to your agent's instructions (AGENTS.md, CLAUDE.md or a system prompt):

- Before writing a throwaway script, run `dakun list` to check for a built-in command. Use `dakun <domain> --help` for usage.
- If no built-in fits and the script will be useful again, check `dakun script list` for an existing one, then reuse it with `dakun script run <name>`, or save the new script with `dakun script save <name>`.
EOS
