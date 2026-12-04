# dakun

An ultra-small, ultra-fast cross-platform utility CLI built in Rust specifically for AI agents.

Every command in `dakun` is backed by empirical recurrence across real macOS and Windows agent transcripts, replacing recurring multi-line Python, PowerShell, AppleScript, and Win32 scripts with one native, JSON-first binary plus a self-managed portable tool cache (`~/.dakun/tools`).

## Top-Level Power Tools

| Command | Purpose |
| :--- | :--- |
| `dakun bench` | Built-in command benchmarker (`--runs`, `--warmup` -> `min`, `p50`, `p95`, `p99`, `mean`, `stddev` ms) |
| `dakun run` | Managed start-wait-test-teardown server runner (`--kill-port`, `--wait`, `--then`) and hard-timeout command runner |
| `dakun log` | Smart log error/panic/exception extractor and deduplicator with counts, line numbers, and context |

## Domains

| Domain | Commands | Purpose |
| :--- | :--- | :--- |
| `img` | `info`, `resize`, `crop`, `diff`, `blank`, `grid`, `annotate`, `raster` | Visual QA: downscaling, format conversion (PNG/JPEG/WebP), pixel diffs, heatmaps, blank checks, contact grids, annotations, SVG/icon rasterization |
| `media` | `probe`, `frames`, `fixture`, `analyze`, `trim`, `transcode` | Stream probing, timestamped frame contact sheets, synthetic test media, loudness/silence/black-frame/SSIM checks, H.264/WebM/GIF transcode |
| `screen` | `displays`, `windows`, `focus`, `move`, `capture`, `record` | Native CoreGraphics (macOS) & Win32 (Windows) display/window queries, focus/move, screenshots, bounded recording |
| `data` | `json`, `diff`, `convert`, `sqlite`, `utf8`, `calc` | Cross-platform JSON query/diff, YAML/TOML/CSV/TSV/Plist conversion, SQLite JSON queries, UTF-16LE/BOM/cp1252 repair, math/stats |
| `sys` | `ports`, `free-port`, `ps`, `kill`, `du`, `info`, `settings`, `doctor` | Listening port lookup, safe process termination, fast parallel disk usage, hardware info, OS settings, PATH doctor |
| `net` | `fetch`, `probe`, `extract`, `serve`, `wait`, `cdp` | Native-TLS HTTP timing probes, HTML/OG/JSON-LD extraction, byte-range static HTTP server, readiness waiter, Chrome/WebView2 CDP probe |
| `bin` | `list`, `unpack`, `pack`, `info`, `strings`, `hash`, `sign` | Pure-Rust ZIP/TAR.GZ/ASAR/APK handling, Mach-O/PE/ELF/APK inspection with entropy, ASCII + UTF-16LE strings, digests, code signatures |
| `env` | `list`, `which`, `ensure`, `dotenv`, `path`, `doctor` | Portable on-demand tool cache (`~/.dakun/tools`), secret-safe `.env` auditing, PATH diagnostics |

## Agent Self-Discovery

```bash
dakun list           # Compact JSON catalog of all commands
dakun list img       # Filter to one domain
dakun <domain> help  # Detailed flags and usage
```

## Building

```bash
# Standard release build
cargo build --release

# Ultra-compact release build (~297 KB on Apple Silicon macOS)
./scripts/build-tiny.sh
```
