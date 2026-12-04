# dakun

An ultra-small, ultra-fast cross-platform utility CLI built in Rust specifically for AI agents.

Built directly from empirical audits of real macOS and Windows agent transcripts, `dakun` replaces recurring ad-hoc Python, PowerShell, AppleScript, and Win32 scripts with one native, JSON-first binary plus a self-managed portable tool cache (`~/.dakun/tools`).

## Domains

| Domain | Commands | Purpose |
| :--- | :--- | :--- |
| `img` | `info`, `resize`, `convert`, `crop`, `diff`, `blank`, `grid`, `annotate`, `pixel` | Visual QA for vision models: downscaling, pixel diffs, diff heatmaps, blank-screen checks, contact sheets, and bounding-box/crosshair annotations |
| `media` | `probe`, `frames`, `fixture`, `analyze`, `trim`, `transcode`, `gif` | Stream probing, timestamped frame contact sheets, synthetic test videos/audio, loudness/silence/black-frame/SSIM checks |
| `screen` | `displays`, `windows`, `focus`, `move`, `capture`, `record`, `clip` | Native CoreGraphics (macOS) & Win32 (Windows) window/display inspection, screenshots, bounded recording, clipboard |
| `data` | `json`, `diff`, `convert`, `sqlite`, `utf8`, `calc`, `encode` | Cross-platform JSON query/diff, YAML/TOML/CSV/TSV/Plist conversion, SQLite inspection, UTF-16LE/BOM/cp1252 repair, math/stats |
| `sys` | `ports`, `free-port`, `ps`, `kill`, `info`, `settings`, `doctor` | Listening port lookup, safe process termination by PID/port/name, hardware inventory, OS defaults/Registry |
| `net` | `fetch`, `probe`, `extract`, `serve`, `echo`, `ftp`, `wait`, `cdp` | HTTP/HTTPS timing probes, structured HTML/OG/JSON-LD extraction, local HTTP (with byte Range) / FTP / Echo fixture servers, port readiness wait, Chrome/WebView2 CDP probe |
| `bin` | `list`, `unpack`, `pack`, `info`, `strings`, `hash`, `sign` | Universal ZIP/TAR.GZ/ASAR/APK/7z/Inno unpacking, Mach-O/PE/ELF/APK inspection with section entropy, ASCII + UTF-16LE strings, hashing, code signatures |
| `env` | `list`, `which`, `ensure`, `path`, `doctor` | Portable on-demand tool cache (`~/.dakun/tools`) for `rg`, `ffmpeg`, `adb`, `jadx`, `innoextract`, `7z`, `gh`, `sqlite3` |
| `device` | `list`, `apk`, `adb-screen`, `adb-logs`, `vm` | Unified Android ADB, iOS Simulator, VirtualBox/Tart VM, Docker inventory, and pure-Rust APK inspection |
| `git` | `summary`, `release-download` | Single-JSON repo/worktree/branch snapshot and GitHub release asset download with automatic SHA-256 verification |

## Agent Self-Discovery

```bash
dakun list           # Compact JSON catalog of all domains and commands
dakun list img       # Filter to one domain
dakun <domain> help  # Detailed flags and usage for one domain
```

## Build (Smallest & Fastest Release)

```bash
cargo build --release
```
