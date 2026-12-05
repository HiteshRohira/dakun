# dakun

An ultra-small, ultra-fast cross-platform utility CLI built in Rust specifically for AI agents.

Every command in `dakun` is backed by empirical recurrence across real macOS and Windows agent transcripts, replacing recurring multi-line Python, PowerShell, AppleScript, and Win32 scripts with one native, JSON-first binary plus a self-managed portable tool cache (`~/.dakun/tools`).

- **297 KiB** single binary on Apple Silicon, linked only against `libSystem` (system frameworks load on demand)
- **~1.9 ms** cold launch (native harness, 100 runs), about 2x faster than v0 (3.9 ms)
- **59 commands**, every one benchmarked 50 times; averages and improvement targets are listed below

## Install

Download the prebuilt binary from the [latest release](https://github.com/HiteshRohira/dakun/releases/latest):

```bash
# macOS Apple Silicon
curl -fsSL -o /tmp/dakun.tar.gz \
  https://github.com/HiteshRohira/dakun/releases/latest/download/dakun-aarch64-apple-darwin.tar.gz
tar -xzf /tmp/dakun.tar.gz -C /tmp
install -m 755 /tmp/dakun ~/.local/bin/dakun   # or /usr/local/bin
dakun --version
```

If you downloaded it through a browser, clear the quarantine flag once: `xattr -d com.apple.quarantine ~/.local/bin/dakun`.

Build from source:

```bash
cargo build --release          # standard build
./scripts/build-tiny.sh        # ultra-compact build (~297 KiB, needs rust-src for build-std)
```

## Conventions

- Output is JSON by default (pretty). Add `--minify` for single-line JSON.
- Errors go to stderr as `{"ok":false,"error":"..."}` with exit code 1.
- Short flags: `-o` out, `-n` limit, `-m` match, `-t` timeout, `-X` method, `-H` header, `-d` data, `-w` width, `-c` cols, `-r` raw, `-f` force.
- `dakun list [domain]` prints the machine-readable catalog; `dakun <domain> help` prints flags.

## Runtime figures

**Avg** is the mean of 50 measured runs (+3 warmup) on an Apple M1 Pro (16 GB, macOS 27.2) with local fixtures. Each figure includes about 1 ms of process-spawn overhead from the Python harness (`scripts/bench_all.py`). **Target** is the next goal for that command. Commands that call an external tool (ffmpeg, lsof, ps, codesign, osascript, qlmanage) are marked with `ext:` and are bound by that tool's runtime. The full spread analysis (p50, p95, max, variance, failures) is in [docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## Command reference

### Top level

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `--version` | `dakun --version` | Print version | 3.47 ms (native 2.07) | 3.0 ms |
| `--help` | `dakun --help` | Print domain overview | 3.15 ms (native 1.89) | 3.0 ms |
| `list` | `dakun list [domain] [--minify]` | JSON catalog of every domain and command | 3.08 ms (native 1.92) | 3.0 ms |
| `doctor` | `dakun doctor` | Alias of `env doctor` | 3.70 ms | 3.0 ms |
| `bench` | `dakun bench [--runs 5] [--warmup 1] -- <cmd...>` | Benchmark any command: min, p50, p95, p99, max, mean, stddev, failures | 4.22 ms (1 run of `true`) | 3.5 ms |
| `run` | `dakun run [--timeout 60] [--kill-port P] [--wait url\|port] [--wait-timeout 30] [--then "cmd"] -- <cmd...>` | Hard-timeout runner, or start server, wait until ready, run `--then`, always tear down | 4.86 ms (`true`) | 3.5 ms |
| `log` | `dakun log [file\|stdin] [--match text] [--context 1] [--limit 30] [--all]` | Extract and dedupe errors, panics, failures (with `--all`, warnings too) with counts and line numbers | 2.99 ms (200 lines) | 3.0 ms |

### `img`: visual QA

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `info` | `img info <img...>` | Dimensions, aspect, alpha, mean luma, stddev, average color, size | 3.22 ms | 3.0 ms |
| `resize` | `img resize <in> -o <out> [--max N \| --width W --height H]` | Downscale and/or convert by extension (PNG, JPEG, WebP, GIF, BMP, TIFF) | 3.49 ms | 3.0 ms |
| `crop` | `img crop <in> -o <out> --box x,y,w,h` | Crop a region | 3.64 ms | 3.0 ms |
| `diff` | `img diff <a> <b> [-o diff.png] [--threshold 10]` | Changed pixels, percent, MAE, bounding box, optional heatmap | 3.98 ms | 3.5 ms |
| `blank` | `img blank <img...> [--threshold 4]` | Classify black, white, solid color, or content | 3.07 ms | 3.0 ms |
| `grid` | `img grid <img...> -o <out> [--cols N] [--width 480]` | Labeled contact sheet / before-after strip | 4.56 ms | 3.5 ms |
| `annotate` | `img annotate <in> -o <out> [--box "x,y,w,h:label;..."] [--point "x,y;..."]` | Draw boxes, labels, crosshairs | 4.31 ms | 3.5 ms |
| `raster` | `img raster <svg\|icns\|pdf> -o <out.png> [--size 512]` | Rasterize via resvg, rsvg-convert, sips, or Quick Look | ext: 192 ms | 50 ms |

### `media`: audio/video QA (needs ffmpeg; `dakun env ensure ffmpeg`)

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `probe` | `media probe <file> [--raw]` | Normalized streams, codecs, fps, duration, bitrate, tags | ext: 34.7 ms | ext floor |
| `frames` | `media frames <file> (--at 0,2,5 \| --count 6 --fps 1) [-o dir] [--grid out.png --cols 3 --width 420]` | Extract frames and optional labeled contact sheet | ext: 78.4 ms (2 frames) | 40 ms |
| `fixture` | `media fixture <video\|audio\|silence> -o <out> [--duration 3] [--size 1280x720] [--fps 30] [--freq 440]` | Deterministic test media | ext: 35.1 ms | ext floor |
| `analyze` | `media analyze <file> [--ssim ref \| --black \| --silence]` | Volume (default), SSIM, black frames, silence | ext: 36.1 ms | ext floor |
| `trim` | `media trim <in> -o <out> [--start 0] [--duration 5]` | Stream-copy trim | ext: 35.2 ms | ext floor |
| `transcode` | `media transcode <in> -o <out> [--crf 26] [--width W] [--fps 12]` | H.264/AAC, or palette GIF when `out` ends in `.gif` | ext: 42.4 ms | ext floor |

### `screen`: displays, windows, capture

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `displays` | `screen displays` | Displays with bounds, pixel size, main flag | 41.2 ms | 15 ms |
| `windows` | `screen windows [--app name]` | Visible windows: id, pid, app, title, bounds | 59.5 ms | 20 ms |
| `focus` | `screen focus <app>` | Bring app to front (macOS `open -a`, AppleScript fallback; Win32 on Windows) | ext: 50.5 ms | 15 ms |
| `move` | `screen move <app> --box x,y,w,h` | Move and resize front window (System Events on macOS, Win32 on Windows) | ext: 1,725 ms* | 100 ms |
| `capture` | `screen capture -o <out.png> [--display N \| --window ID \| --box x,y,w,h]` | Screenshot display, window, or region | ext: 93.5 ms | 40 ms |
| `record` | `screen record -o <out.mp4> [--duration 5] [--fps 30] [--display 1:none]` | Bounded recording via ffmpeg | bound by `--duration` | n/a |

\* measured on the error path (nonexistent app) so no real windows were moved.

### `data`: structured data, SQLite, encodings, math

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `json` | `data json [expr] [file\|-] [--raw] [--sort-keys] [--jsonl] [--pretty\|--minify]` | jq-style query: paths, `[]`, `keys`, `length`, `select()`, `map()`, `unique`, `flatten`, pipes | 3.18 ms | 3.0 ms |
| `diff` | `data diff <a.json> <b.json>` | Structural diff (added, removed, changed paths) | 3.30 ms | 3.0 ms |
| `convert` | `data convert <file\|-> --to <json\|yaml\|toml\|csv\|tsv\|plist> [--from fmt] [-o out]` | Convert between formats | 3.44 ms | 3.0 ms |
| `sqlite` | `data sqlite <db> ["SQL"]` | Header info and tables, or a read-only query as JSON | ext: 7.30 ms | 3.5 ms |
| `utf8` | `data utf8 <file> [--fix] [--lf\|--crlf] [-o out]` | Detect BOM, UTF-16LE/BE, cp1252, line endings; normalize | 3.42 ms | 3.0 ms |
| `calc` | `data calc "<expr>" [--raw]` / `data calc --stats "1,2,3"` | Math with functions, hex, unit suffixes (KB..TB); stats mode | 3.10 ms | 3.0 ms |

### `sys`: processes, ports, system

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `ports` | `sys ports [--port N]` | Listening TCP ports with pid and process | ext: 35.3 ms | 5 ms |
| `free-port` | `sys free-port [--raw]` | A free localhost TCP port | 3.33 ms | 3.0 ms |
| `ps` | `sys ps [--match text] [--limit 100]` | Processes with pid, ppid, RSS, CPU, command line | ext: 44.7 ms | 5 ms |
| `kill` | `sys kill <pid\|:port\|name> [--force]` | Terminate by pid, listening port, or name | 3.32 ms (by pid) | 3.0 ms |
| `du` | `sys du [dir] [--top 20]` | Size breakdown of a directory's children | 3.40 ms | 3.0 ms |
| `info` | `sys info` | OS, version, arch, CPU, cores, RAM, hostname | 3.38 ms | 3.0 ms |
| `settings` | `sys settings <domain> [key]` | macOS defaults, or Windows registry | ext: 10.2 ms | 4 ms |
| `doctor` | `sys doctor` | Alias of `env doctor` | 3.68 ms | 3.0 ms |

### `net`: HTTP, servers, readiness, CDP

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `fetch` | `net fetch <url> [-o file] [--json] [-X METHOD] [-H "K: V"] [-d body] [--timeout 30] [--no-follow]` | HTTP/HTTPS fetch with redirects | 3.80 ms (local) | 3.0 ms |
| `probe` | `net probe <url> [--timeout 20] [--no-follow]` | DNS, connect, TLS, TTFB, total timings, headers, range support | 4.02 ms (local) | 3.5 ms |
| `extract` | `net extract <url\|file> [--limit 4000]` | Title, OpenGraph/meta, JSON-LD, links, readable text | 3.84 ms (local) | 3.0 ms |
| `serve` | `net serve [dir] [--port 0] [--host 127.0.0.1]` | Static HTTP/1.1 server with byte ranges; prints ready JSON | 3.14 ms (to ready) | 3.0 ms |
| `wait` | `net wait <host:port\|url> [--timeout 30]` | Block until a port or URL is ready | 3.32 ms (already up) | 3.0 ms |
| `cdp` | `net cdp <list\|eval "expr"> [--port 9222]` | List Chrome/Edge/WebView2 targets or evaluate JS | 4.28 ms (mock) | 3.5 ms |

Network figures use a local server. A real HTTPS probe of example.com took about 133 ms, almost all of it network time.

### `bin`: archives and binary forensics

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `list` | `bin list <archive> [--limit 200]` | List ZIP/APK, TAR.GZ, ASAR (7z via 7z) | 3.18 ms | 3.0 ms |
| `unpack` | `bin unpack <archive> [-o dir]` | Extract ZIP, TAR.GZ, ASAR (7z via 7z), zip-slip safe | 3.50 ms | 3.0 ms |
| `pack` | `bin pack <dir\|files...> -o <out.zip>` | Create a ZIP | 3.93 ms | 3.5 ms |
| `info` | `bin info <file>` | Format (Mach-O, PE, ELF, APK, ZIP...), arch, sections, entropy, linked libs, SHA-256 | 5.80 ms (1.1 MB file) | 4.5 ms |
| `strings` | `bin strings <file> [--min 5] [--limit 500] [--match text] [--ascii-only] [--json]` | ASCII and UTF-16LE strings | 3.89 ms | 3.0 ms |
| `hash` | `bin hash <file> [--expect digest]` | SHA-256, SHA-1, MD5, CRC32, or verify | 4.05 ms | 3.5 ms |
| `sign` | `bin sign <file>` | macOS codesign + xattrs, or Windows Authenticode + MOTW | ext: 25.8 ms | 6 ms |

### `env`: tool cache and environment

| Command | Usage | What it does | Avg | Target |
| :--- | :--- | :--- | ---: | ---: |
| `list` | `env list` | Managed tools and where each resolves | 3.61 ms | 3.0 ms |
| `which` | `env which <tool> [--raw]` | Resolve in `~/.dakun/tools`, PATH, Homebrew, WinGet | 3.29 ms | 3.0 ms |
| `ensure` | `env ensure <tool> [--force]` | Download a portable tool (rg, adb, jadx, ffmpeg on Windows) or install via brew/winget | 3.27 ms (already present) | 3.0 ms |
| `dotenv` | `env dotenv [file] [--example .env.example]` | Masked `.env` audit: empty and missing keys, never prints secrets | 3.36 ms | 3.0 ms |
| `path` | `env path [--json]` | Print `~/.dakun/tools/bin` for PATH export | 3.34 ms | 3.0 ms |
| `doctor` | `env doctor` | OS, tool availability, PATH warnings | 3.70 ms | 3.0 ms |

## Reproducing the benchmarks

```bash
python3 scripts/bench_all.py /tmp/dakun-bench ./target/release/dakun /tmp/dakun-bench.json 50
```
