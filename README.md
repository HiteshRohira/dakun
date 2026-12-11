# dakun

![dakun: the toolkit your agents need. 61 JSON-first commands in one Rust binary for macOS, Linux and Windows.](docs/poster.png)

**The toolkit your agents need.** An ultra-small, ultra-fast cross-platform utility CLI built in Rust specifically for AI agents. Runs on macOS, Linux and Windows.

Every command in `dakun` is backed by empirical recurrence across real macOS and Windows agent transcripts, replacing recurring multi-line Python, PowerShell, AppleScript, and Win32 scripts with one native, JSON-first binary plus a self-managed portable tool cache (`~/.dakun/tools`).

- **346 KiB** single binary on Apple Silicon, linked only against `libSystem` (system frameworks load on demand)
- **1.9 ms** cold launch (`dakun --version`, mean of 100 runs); `python3 -c pass` takes 18.8 ms on the same machine
- **61 commands** (`dakun list`); measured 50-run averages are listed below

## Install

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/HiteshRohira/dakun/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/HiteshRohira/dakun/main/install.ps1 | iex
```

Both scripts pick the right build for your OS and CPU, verify its SHA-256, and install to `~/.local/bin` (Windows: `%LOCALAPPDATA%\dakun\bin`, added to your user PATH). Set `DAKUN_VERSION=v0.2.0` to pin a release or `DAKUN_INSTALL_DIR` to change the location, for example `curl -fsSL .../install.sh | DAKUN_VERSION=v0.2.0 sh`.

To uninstall, delete the binary and the tool cache: `rm ~/.local/bin/dakun; rm -rf ~/.dakun` (Windows: `Remove-Item -Recurse "$env:LOCALAPPDATA\dakun", "$HOME\.dakun"`, then remove `%LOCALAPPDATA%\dakun\bin` from your user PATH).

Prebuilt binaries are on the [latest release](https://github.com/HiteshRohira/dakun/releases/latest):

| Platform | Asset |
| :--- | :--- |
| macOS Apple Silicon | `dakun-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `dakun-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 (glibc) | `dakun-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 (glibc) | `dakun-aarch64-unknown-linux-gnu.tar.gz` |
| Linux x86_64 (Alpine / musl) | `dakun-x86_64-unknown-linux-musl.tar.gz` |
| Linux ARM64 (Alpine / musl) | `dakun-aarch64-unknown-linux-musl.tar.gz` |
| Windows x86_64 | `dakun-x86_64-pc-windows-msvc.zip` |
| Windows ARM64 | `dakun-aarch64-pc-windows-msvc.zip` |

The Linux binaries are dynamically linked against `libc`/`libm` (`gnu` targets glibc 2.17+ so it runs on Ubuntu 20.04+, Debian 11+, RHEL 8+, Amazon Linux 2 and CentOS 7+; `musl` links only `libc.musl` for Alpine/musl) and load `libz.so.1`, `libssl.so.3`/`4`/`1.1` (or `libcurl.so.4`), `libX11.so.6`/`libXrandr.so.2`, and optionally `libwebp.so.7` on demand via `dlopen`. `install.sh` selects `gnu` or `musl` automatically (override with `DAKUN_LIBC=gnu|musl`) and checks the glibc version before installing. In stripped containers without `libssl` or `libcurl`, HTTPS commands exit 1 with a JSON error while plain HTTP and all other commands keep working. If you download a macOS binary through a browser, clear the quarantine flag once: `xattr -d com.apple.quarantine ~/.local/bin/dakun`.

### Platform support

| Domain | macOS | Linux | Windows |
| :--- | :--- | :--- | :--- |
| `data`, `net`, `log`, `run`, `bench` | Full | Full (HTTPS loads system `libssl` or `libcurl`; `data sqlite` uses sqlite3, `env ensure sqlite3` downloads a portable build) | Full (`data sqlite` needs sqlite3; `env ensure sqlite3` downloads a portable build) |
| `bin` | Full (`sign` uses codesign) | Full (`sign` checks kernel module sigs, IMA/EVM xattrs, detached GPG/minisign and dpkg/rpm; ZIP/gzip loads `libz`) | Full (`sign` verifies Authenticode natively via WinVerifyTrust) |
| `img` | Full: PNG, JPEG, WebP, GIF, BMP, TIFF; `raster` via Quick Look / sips | Full: PNG (1–16 bit + Adam7 via `libz`), baseline & progressive JPEG, lossless WebP (lossy WebP loads `libwebp`), GIF, BMP and TIFF built in; `raster` needs resvg or rsvg-convert | Full: PNG, JPEG, GIF, BMP, TIFF via WIC; lossless WebP built in (lossy WebP uses the Windows "WebP Image Extensions" codec); `raster` needs resvg or rsvg-convert |
| `media` | Full, needs ffmpeg (`env ensure ffmpeg` installs it with Homebrew) | Full, needs ffmpeg (`env ensure ffmpeg` downloads a static build) | Full, needs ffmpeg (`env ensure ffmpeg` downloads a portable build) |
| `sys` | Full | Full (`settings` uses gsettings/dconf; `ports`, `ps` and `kill` read `/proc`) | Full (native Win32/NT APIs for `ps`, `ports`, `kill`, `settings`, `info`) |
| `screen` | Full | Full (X11/XWayland via dlopened `libX11`/`libXrandr`; Wayland fallback via `grim`/`wf-recorder`/portal; `record` needs ffmpeg or wf-recorder) | Full (Win32 and GDI; `record` needs ffmpeg) |
| `env` | Full: portable rg, adb, jadx; Homebrew fallback | Full: portable rg, ffmpeg/ffprobe, sqlite3, adb, jadx; apt/dnf/apk/pacman fallback | Full: portable rg, adb, jadx, ffmpeg, sqlite3; WinGet fallback |
| `script` | Full (`cmd` is Windows-only) | Full (`cmd` is Windows-only) | Full (`sh`/`bash` use Git Bash) |

CI smoke-tests every build on macOS, Windows and Ubuntu (including headless Xvfb screen checks), runs the glibc Linux build on Ubuntu 20.04, Debian and Fedora, and runs the musl Linux builds on Alpine.

Build from source:

```bash
cargo build --release          # standard build
./scripts/build-tiny.sh        # ultra-compact build (346 KiB macOS arm64, 438 KiB Windows x86_64, 428 KiB Linux arm64, 515 KiB Linux x86_64; needs rust-src for build-std)
sh scripts/smoke.sh ./target/release/dakun   # cross-platform smoke test
```

## Use with agents

Agents use dakun when their instructions mention it. Add this to `AGENTS.md`, `CLAUDE.md` or your system prompt:

```markdown
## Command-line tools

`dakun` is on PATH. Use it instead of writing one-off Python, PowerShell or shell scripts for: freeing ports and killing processes, screenshots and image diffs, probing media, HTTP checks and readiness waits, archives and binaries, JSON queries, hard timeouts, and build-log triage.

- `dakun list` prints every command; `dakun <domain> help` prints flags.
- Output is JSON. Exit code 1 means failure, with the reason in "error".
- Prefer `dakun run --timeout N -- <cmd>` for anything that might hang.
- If a task isn't built in and you expect to run it again, save it once with `dakun script save <name>` and reuse it with `dakun script run <name>`.
```

When an agent keeps repeating a project- or machine-specific workflow that isn't a built-in command, it can save the script once with `dakun script save` (globally in `~/.dakun/scripts`, or per-repo in `./.dakun/scripts` with `--local`) and invoke it later with `dakun script run <name>`. Declared arguments are validated before execution and passed both as `DAKUN_ARG_<NAME>` environment variables and positional arguments, timeouts tear down the process tree, and valid JSON stdout is parsed directly into `result`.

## Conventions

- Output is JSON. It is pretty-printed in a terminal and single-line when piped or captured (what agents see). `--pretty` and `--minify` force either form. A few commands print plain text where that is the point (`net fetch` prints the body, `bin strings` and `env path` print lines); pass `--json` to wrap them.
- Errors go to stderr as `{"ok":false,"error":"..."}` with exit code 1. Commands that return a result object on failure (`run`, `script run`, `bin hash --expect`, `net fetch -o/--json`) print one object with `"ok": false` and an `error` field instead, still exiting 1.
- Short flags: `-o` out, `-n` limit, `-m` match, `-t` timeout, `-X` method, `-H` header, `-d` data, `-w` width, `-c` cols, `-r` raw, `-f` force.
- `dakun list [domain]` prints the machine-readable catalog; `dakun <domain> help` prints flags for a domain and `dakun <domain> <command> --help` for one command.

## Runtime figures

**Avg** is the mean of 50 measured runs (+3 warmup) of the v0.2.0 build (354,480 bytes, measured 2026-12-11) on an Apple M1 Pro (16 GB, macOS 27.2) with local fixtures. Each figure includes about 1 ms of process-spawn overhead from the Python harness (`scripts/bench_all.py`). Commands that call an external tool (ffmpeg, lsof, ps, codesign, osascript, qlmanage) are marked with `ext:` and are bound by that tool's runtime. The full spread analysis (p50, p95, max, variance, failures) is in [docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## Command reference

### Top level

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `--version` | `dakun --version` | Print version | 2.97 ms (native 1.94) |
| `--help` | `dakun --help` | Print domain overview | 2.89 ms (native 1.89) |
| `list` | `dakun list [domain] [--minify]` | JSON catalog of every domain and command | 3.05 ms (native 1.92) |
| `doctor` | `dakun doctor` | Alias of `env doctor` | 3.18 ms |
| `bench` | `dakun bench [--runs 5] [--warmup 1] -- <cmd...>` | Benchmark any command: min, p50, p95, p99, max, mean, stddev, failures | 4.46 ms (1 run of `true`) |
| `run` | `dakun run [--timeout 60] [--kill-port P] [--wait url\|port] [--wait-timeout 30] [--then "cmd"] -- <cmd...>` | Hard-timeout runner, or start server, wait until ready, run `--then`, always tear down | 4.66 ms (`true`) |
| `log` | `dakun log [file\|stdin] [--match text] [--context 1] [--limit 30] [--all]` | Extract and dedupe errors, panics, failures (with `--all`, warnings too) with counts and line numbers | 3.15 ms (200 lines) |

### `img`: visual QA

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `info` | `img info <img...>` | Dimensions, aspect, alpha, mean luma, stddev, average color, size | 3.30 ms |
| `resize` | `img resize <in> -o <out> [--max N \| --width W --height H]` | Downscale and/or convert by extension (PNG, JPEG, WebP, GIF, BMP, TIFF) | 3.75 ms |
| `crop` | `img crop <in> -o <out> --box x,y,w,h` | Crop a region. Errors if the box starts outside the image or is empty; a box running past the edge is clipped and reported (`clipped`, `requested`) | 3.63 ms |
| `diff` | `img diff <a> <b> [-o diff.png] [--threshold 10]` | Changed pixels, percent, MAE, bounding box, optional heatmap | 4.20 ms |
| `blank` | `img blank <img...> [--threshold 4]` | Classify black, white, solid color, or content | 3.11 ms |
| `grid` | `img grid <img...> -o <out> [--cols N] [--width 480]` | Labeled contact sheet / before-after strip | 4.19 ms |
| `annotate` | `img annotate <in> -o <out> [--box "x,y,w,h:label;..."] [--point "x,y;..."]` | Draw boxes, labels, crosshairs | 3.85 ms |
| `raster` | `img raster <svg\|icns\|pdf> -o <out.png> [--size 512]` | Rasterize via resvg, rsvg-convert, sips, or Quick Look | ext: 196 ms |

### `media`: audio and video QA

Needs ffmpeg on PATH or in `~/.dakun/tools`. `dakun env ensure ffmpeg` downloads a portable/static build on Linux and Windows and installs it with Homebrew on macOS.

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `probe` | `media probe <file> [--raw]` | Normalized streams, codecs, fps, duration, bitrate, tags | ext: 35.0 ms |
| `frames` | `media frames <file> (--at 0,2,5 \| --count 6 --fps 1) [-o dir] [--grid out.png --cols 3 --width 420]` | Extract frames and optional labeled contact sheet | ext: 42.6 ms (2 frames) |
| `fixture` | `media fixture <video\|audio\|silence> -o <out> [--duration 3] [--size 1280x720] [--fps 30] [--freq 440]` | Deterministic test media | ext: 35.4 ms |
| `analyze` | `media analyze <file> [--ssim ref \| --black \| --silence]` | Volume (default), SSIM, black frames, silence | ext: 35.8 ms |
| `trim` | `media trim <in> -o <out> [--start 0] [--duration 5]` | Stream-copy trim | ext: 35.3 ms |
| `transcode` | `media transcode <in> -o <out> [--crf 26] [--width W] [--fps 12]` | H.264/AAC, or palette GIF when `out` ends in `.gif` | ext: 42.4 ms |

### `screen`: displays, windows, capture

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `displays` | `screen displays` | Displays with bounds, pixel size, main flag (CoreGraphics on macOS, XRandR/X11 on Linux, Win32 on Windows) | 40.3 ms |
| `windows` | `screen windows [--app name]` | Visible windows: id, pid, app, title, bounds | 59.4 ms |
| `focus` | `screen focus <app>` | Bring app or window to front (macOS `open -a`/AppleScript, X11 EWMH on Linux, Win32 on Windows) | ext: 47.5 ms |
| `move` | `screen move <app> --box x,y,w,h` | Move and resize front window (System Events on macOS, X11 on Linux, Win32 on Windows) | ext: 1,698 ms* |
| `capture` | `screen capture -o <out.png> [--display N \| --window ID \| --box x,y,w,h]` | Screenshot display, window, or region (`screencapture` on macOS, X11/grim/portal on Linux, GDI on Windows) | ext: 94.9 ms |
| `record` | `screen record -o <out.mp4> [--duration 5] [--fps 30] [--display 1:none]` | Bounded recording via ffmpeg (`avfoundation`/`x11grab`/`gdigrab`) or `wf-recorder` on Wayland | bound by `--duration` |

\* measured on the error path (nonexistent app) so no real windows were moved.

### `data`: structured data, SQLite, encodings, math

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `json` | `data json [expr] [file\|-] [--raw] [--sort-keys] [--jsonl] [--pretty\|--minify]` | jq-style query: paths (`.a.b[2]` or `a.b.2`), `[]`, `keys`, `length`, `select()`, `map()`, `sort`, `sort_by()`, `group_by()`, `min`, `max`, `add`, `unique`, `flatten`, pipes | 3.35 ms |
| `diff` | `data diff <a.json> <b.json>` | Structural diff (added, removed, changed paths) | 3.15 ms |
| `convert` | `data convert <file\|-> --to <json\|yaml\|toml\|csv\|tsv\|plist> [--from fmt] [-o out]` | Convert between formats | 2.93 ms |
| `sqlite` | `data sqlite <db> ["SQL"]` | Header info and tables, or a read-only query as JSON | ext: 7.02 ms |
| `utf8` | `data utf8 <file> [--fix] [--lf\|--crlf] [-o out]` | Detect BOM, UTF-16LE/BE, cp1252, line endings; normalize | 3.06 ms |
| `calc` | `data calc "<expr>" [--raw]` / `data calc "<expr> to <unit>"` / `data calc --stats 1,2,3` | Math with functions, hex, byte suffixes (KB..TB); unit and base conversion (`"10 km to mi"`, `"98.6 f to c"`, `"1.5GB to mb"`, `"255 to hex"`); stats mode (commas or spaces) | 2.88 ms |

### `sys`: processes, ports, system

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `ports` | `sys ports [--port N]` | Listening TCP ports with pid and process | ext: 38.3 ms |
| `free-port` | `sys free-port [--raw]` | A free localhost TCP port | 2.97 ms |
| `ps` | `sys ps [--match name] [--args] [--full] [--limit 100]` | Processes with pid, ppid, RSS, CPU, command line. `--match` compares the process name; `--args` also searches command lines; commands are cut at 160 chars unless `--full` | ext: 33.6 ms |
| `kill` | `sys kill <pid\|:port\|name> [--force]` | Terminate by pid, listening port, or name. On Windows, a process that ignores the graceful close (console apps such as dev servers) is then terminated | 2.96 ms (by pid) |
| `du` | `sys du [dir] [--top 20]` | Size breakdown of a directory's children (bytes plus a readable size) | 3.03 ms |
| `info` | `sys info` | OS, version, arch, CPU, cores, RAM, hostname | 2.85 ms |
| `settings` | `sys settings <domain> [key]` | macOS defaults, Linux gsettings/dconf, or Windows registry (domain = key path, key = value name); returns `{domain, key, value}` | ext: 9.30 ms |
| `doctor` | `sys doctor` | Alias of `env doctor` | 3.41 ms |

### `net`: HTTP, servers, readiness, CDP

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `fetch` | `net fetch <url> [-o file] [--json] [-X METHOD] [-H "K: V"] [-d body] [--timeout 30] [--no-follow] [--no-fail]` | HTTP/HTTPS fetch with redirects. HTTP 4xx/5xx exits 1 with the status in the error (the body is still printed) unless `--no-fail` | 3.60 ms (local) |
| `probe` | `net probe <url> [--timeout 20] [--no-follow]` | DNS, connect, TLS, TTFB, total timings, headers, range support | 3.54 ms (local) |
| `extract` | `net extract <url\|file> [--limit 4000]` | Title, OpenGraph/meta, JSON-LD, links, readable text | 3.43 ms (local) |
| `serve` | `net serve [dir] [--port 0] [--host 127.0.0.1]` | Static HTTP/1.1 server with byte ranges; prints ready JSON | 2.68 ms (to ready) |
| `wait` | `net wait <host:port\|url> [--timeout 30]` | Block until a port or URL is ready | 3.04 ms (already up) |
| `cdp` | `net cdp <list\|eval "expr"> [--port 9222]` | List Chrome/Edge/WebView2 targets or evaluate JS | 3.73 ms (mock) |

Network figures use a local server. A real HTTPS probe of example.com took about 133 ms, almost all of it network time.

### `bin`: archives and binary forensics

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `list` | `bin list <archive> [--limit 200]` | List ZIP/APK, TAR.GZ, ASAR (7z via 7z) | 2.93 ms |
| `unpack` | `bin unpack <archive> [-o dir]` | Extract ZIP, TAR.GZ, ASAR (7z via 7z), zip-slip safe | 3.46 ms |
| `pack` | `bin pack <dir\|files...> -o <out.zip>` | Create a ZIP | 3.19 ms |
| `info` | `bin info <file>` | Format (Mach-O, PE, ELF, APK, ZIP...), arch, sections, entropy, linked libs, SHA-256 | 5.00 ms (1.1 MB file) |
| `strings` | `bin strings <file> [--min 5] [--limit 500] [--match text] [--ascii-only] [--json]` | ASCII and UTF-16LE strings | 2.91 ms |
| `hash` | `bin hash <file> [--expect digest]` | SHA-256, SHA-1, MD5, CRC32, or verify | 3.61 ms |
| `sign` | `bin sign <file>` | macOS codesign + xattrs, Linux kmod/IMA/GPG/dpkg/rpm, or Windows Authenticode + MOTW | ext: 24.6 ms |

### `env`: tool cache and environment

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `list` | `env list` | Managed tools and where each resolves | 3.21 ms |
| `which` | `env which <tool> [--raw]` | Resolve in `~/.dakun/tools`, PATH, Homebrew, WinGet | 2.91 ms |
| `ensure` | `env ensure <tool> [--force]` | Download a portable tool (rg, adb, jadx; plus ffmpeg and sqlite3 on Linux and Windows) or install via brew/apt/dnf/apk/pacman/winget | 2.94 ms (already present) |
| `dotenv` | `env dotenv [file] [--example .env.example]` | `.env` audit: set and empty keys, duplicate keys with line numbers, keys missing from or not in the example. Never prints values, prefixes or lengths | 3.04 ms |
| `path` | `env path [--json]` | Print `~/.dakun/tools/bin` for PATH export | 3.02 ms |
| `doctor` | `env doctor` | OS, tool availability, PATH warnings | 3.18 ms |

### `script`: saved scripts

Stores reusable scripts in `~/.dakun/scripts` (override with `DAKUN_SCRIPTS_DIR`) or `./.dakun/scripts` with `--local` (resolved by walking up to `.git` or the filesystem root; local overrides global).

| Command | Usage | What it does | Avg |
| :--- | :--- | :--- | ---: |
| `save` | `script save <name> [--file path \| --body "..." \| -] [--lang sh\|bash\|python\|node\|pwsh\|cmd] [--desc "text"] [--arg name[=default] ...] [--timeout N] [--local] [--force]` | Save a script with metadata and SHA-256; infers `--lang` from extension or shebang; refuses overwrite without `--force` | 3.86 ms |
| `run` | `script run <name> [--timeout N] [--cwd dir] [--arg k=v ...] [key=value ...] [-- args...]` | Run a saved script with declared args as `DAKUN_ARG_<NAME>` and positionals, hard timeout, and JSON stdout parsed into `result` | 7.78 ms (`sh`) |
| `list` | `script list [--local \| --global]` | List saved scripts with scope, metadata, run counts, and local shadowing | 3.03 ms |
| `show` | `script show <name>` | Print metadata and full script body (local first, then global) | 3.03 ms |
| `rm` | `script rm <name> [--local]` | Delete one saved script | 3.24 ms |

## Reproducing the benchmarks

```bash
python3 scripts/bench_all.py /tmp/dakun-bench ./target/release/dakun /tmp/dakun-bench.json 50
```
