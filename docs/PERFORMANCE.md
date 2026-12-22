# Performance baseline

## Summary across platforms (latest 50-run passes)

All three desktop platforms pass 67/67 benchmarked commands (50 measured runs plus 3 warmup each = 3,350 runs per OS, 10,050 total) with **0 failures**.

| Platform | Binary (`scripts/build-tiny.sh`) | Archive | Cold launch (`--version` p50) | 50-run failures |
| :--- | ---: | ---: | ---: | ---: |
| macOS (`aarch64-apple-darwin`) | 352,592 B (344.3 KiB) | - | 1.89 ms | 0 / 3,350 |
| Linux (`x86_64-unknown-linux-gnu`) | 542,120 B (529.4 KiB) | 294,874 B (`.tar.gz`) | 0.65 ms | 0 / 3,350 |
| Windows (`x86_64-pc-windows-msvc`) | 470,016 B (459.0 KiB) | 255,673 B (`.zip`) | 8.46 ms | 0 / 3,350 |

Spread columns in all per-command tables: **CV** is stddev / mean. **max/p50** shows the worst single run against the typical run. Anything with max/p50 above 1.5 is flagged **spiky**; CV above 10% alone is flagged jitter. `ext` marks commands bound by an external tool.

## Linux binary size, launch time, and per-command results

Measured 2026-12-13 on an AMD Ryzen 5 5600 (12 logical cores, 16 GB RAM host, Ubuntu 26.04.1 LTS on WSL2, Rust 1.100.1, `zig 0.14.1` targeting `glibc 2.17`) using `scripts/build-tiny.sh` (`build-std=std,panic_abort`, `optimize_for_size`, `panic=immediate-abort`, `location-detail=none`, `fmt-debug=none`, `opt-level=z`, fat LTO, `strip=symbols`).

### Linux binary size and dynamic deps

| Target | v0.2.0 | Current | `.tar.gz` (`-9`) | Dynamic deps (`readelf -d` / `readelf -V`) |
| :--- | ---: | ---: | ---: | :--- |
| `x86_64-unknown-linux-gnu` | 527,360 B (515.0 KiB) | 542,120 B (529.4 KiB) | 294,874 B (288.0 KiB) | `libm.so.6`, `libpthread.so.0`, `libc.so.6`, `libdl.so.2` (`<= GLIBC_2.17`) |

Optional system libraries (`libsqlite3.so.0`, `libssl`, `libcrypto`, `libz`, `libX11`) are loaded lazily via `dlopen` only by the commands that need them.

### Linux launch time

Measured on native WSL2 ext4 with `dakun bench --runs 100 --warmup 5` on the 542,120-byte `x86_64-unknown-linux-gnu` binary.

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 0.69 | 0.65 | 0.84 | 1.07 |
| `dakun --help` | 0.70 | 0.64 | 0.97 | 1.08 |
| `dakun list --minify` | 0.67 | 0.63 | 0.85 | 1.05 |

### Linux per-command results (50 runs)

Measured on native WSL2 ext4 with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command, local fixtures, local HTTP and mock CDP servers, and headless `Xvfb` + `openbox` + `xeyes` (`DISPLAY=:97`) for `screen`.

| Domain | Command | v0.2.0 mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 0.73 | 0.81 | 0.80 | 0.99 | 1.04 | 11.1% | 1.30 | 0 | jitter |
| meta | `--help` | 0.71 | 0.79 | 0.77 | 0.99 | 1.12 | 13.9% | 1.45 | 0 | jitter |
| meta | `list` | 0.70 | 0.78 | 0.76 | 0.91 | 0.93 | 10.3% | 1.22 | 0 | jitter |
| top | `bench` | 1.25 | 1.43 | 1.40 | 1.62 | 1.67 | 7.0% | 1.19 | 0 |  |
| top | `run` | 1.29 | 1.42 | 1.40 | 1.65 | 1.72 | 7.7% | 1.23 | 0 |  |
| top | `run --wait --then` | - | 24.72 | 24.67 | 25.34 | 25.83 | 1.3% | 1.05 | 0 |  |
| top | `log` | 0.80 | 0.91 | 0.92 | 1.04 | 1.12 | 11.0% | 1.22 | 0 | jitter |
| img | `info` | 1.19 | 1.39 | 1.40 | 1.62 | 1.99 | 12.2% | 1.42 | 0 | jitter |
| img | `resize` | 1.58 | 1.69 | 1.73 | 2.00 | 2.02 | 11.8% | 1.17 | 0 | jitter |
| img | `crop` | 1.36 | 1.49 | 1.49 | 1.74 | 1.91 | 10.7% | 1.28 | 0 | jitter |
| img | `diff` | 2.04 | 2.12 | 2.06 | 2.53 | 2.55 | 10.8% | 1.24 | 0 | jitter |
| img | `blank` | 1.01 | 1.14 | 1.17 | 1.30 | 1.50 | 10.5% | 1.28 | 0 | jitter |
| img | `grid` | 2.09 | 2.31 | 2.29 | 2.70 | 2.81 | 10.4% | 1.23 | 0 | jitter |
| img | `annotate` | 1.62 | 1.72 | 1.71 | 2.07 | 2.32 | 13.4% | 1.36 | 0 | jitter |
| img | `raster` | 12.41 | 7.80 | 7.57 | 9.17 | 9.97 | 9.1% | 1.32 | 0 | ext |
| media | `probe (mp4)` | 38.59 | 0.86 | 0.88 | 1.03 | 1.11 | 12.8% | 1.26 | 0 | jitter |
| media | `probe (wav)` | - | 0.91 | 0.91 | 1.08 | 1.24 | 13.2% | 1.36 | 0 | jitter |
| media | `frames` | 67.70 | 72.14 | 71.09 | 83.67 | 98.65 | 7.7% | 1.39 | 0 | ext |
| media | `fixture` | 34.26 | 41.80 | 41.24 | 48.12 | 50.53 | 6.8% | 1.23 | 0 | ext |
| media | `analyze` | 36.72 | 44.30 | 43.98 | 50.11 | 54.82 | 7.6% | 1.25 | 0 | ext |
| media | `trim` | 36.03 | 41.93 | 41.52 | 47.51 | 50.90 | 5.6% | 1.23 | 0 | ext |
| media | `transcode` | 56.97 | 62.37 | 60.52 | 71.53 | 87.46 | 10.1% | 1.45 | 0 | jitter, ext |
| screen | `displays` | 2.20 | 2.26 | 2.23 | 2.66 | 2.71 | 8.4% | 1.22 | 0 |  |
| screen | `windows` | 2.75 | 2.87 | 2.84 | 3.19 | 3.35 | 7.0% | 1.18 | 0 |  |
| screen | `focus` | 2.80 | 2.92 | 2.90 | 3.18 | 3.35 | 5.8% | 1.16 | 0 |  |
| screen | `move (missing)` | 2.58 | 2.87 | 2.90 | 3.09 | 3.29 | 5.6% | 1.13 | 0 |  |
| screen | `capture` | 2.23 | 2.40 | 2.40 | 2.62 | 2.74 | 5.4% | 1.14 | 0 |  |
| screen | `record (help only)` | 0.75 | 0.77 | 0.76 | 0.93 | 1.09 | 11.7% | 1.43 | 0 | jitter |
| data | `json` | 0.81 | 0.81 | 0.76 | 1.00 | 1.07 | 11.1% | 1.41 | 0 | jitter |
| data | `diff` | 0.91 | 0.83 | 0.77 | 1.08 | 1.22 | 14.5% | 1.58 | 0 | **spiky** |
| data | `convert` | 0.79 | 0.79 | 0.76 | 0.97 | 0.99 | 11.4% | 1.30 | 0 | jitter |
| data | `sqlite` | 2.14 | 1.19 | 1.17 | 1.45 | 1.71 | 15.1% | 1.46 | 0 | jitter |
| data | `utf8` | 0.84 | 0.86 | 0.87 | 1.01 | 1.16 | 12.8% | 1.33 | 0 | jitter |
| data | `calc` | 0.76 | 0.83 | 0.81 | 1.00 | 1.14 | 13.3% | 1.41 | 0 | jitter |
| sys | `ports` | 3.32 | 3.68 | 3.58 | 4.43 | 5.20 | 11.7% | 1.45 | 0 | jitter |
| sys | `free-port` | 0.79 | 0.83 | 0.80 | 1.01 | 1.05 | 13.3% | 1.31 | 0 | jitter |
| sys | `ps` | 1.59 | 1.71 | 1.67 | 2.30 | 2.38 | 15.2% | 1.43 | 0 | jitter |
| sys | `kill (pid)` | 0.74 | 0.85 | 0.82 | 1.03 | 1.11 | 12.9% | 1.35 | 0 | jitter |
| sys | `kill :port` | - | 4.07 | 3.98 | 4.64 | 4.76 | 7.9% | 1.20 | 0 |  |
| sys | `du` | 0.91 | 1.04 | 1.01 | 1.21 | 2.07 | 19.2% | 2.05 | 0 | **spiky** |
| sys | `info` | 0.96 | 1.13 | 1.17 | 1.32 | 1.38 | 10.6% | 1.18 | 0 | jitter |
| sys | `settings` | 3.41 | 3.98 | 3.98 | 4.67 | 5.29 | 9.3% | 1.33 | 0 | ext |
| sys | `doctor` | 1.04 | 1.00 | 0.98 | 1.18 | 1.23 | 11.0% | 1.26 | 0 | jitter |
| net | `fetch` | 1.10 | 1.27 | 1.26 | 1.47 | 1.50 | 7.9% | 1.19 | 0 |  |
| net | `probe` | 1.13 | 1.22 | 1.23 | 1.41 | 1.42 | 8.2% | 1.15 | 0 |  |
| net | `extract` | 1.20 | 1.27 | 1.26 | 1.48 | 1.50 | 7.1% | 1.19 | 0 |  |
| net | `serve (to ready)` | 0.80 | 0.79 | 0.79 | 0.91 | 0.99 | 10.1% | 1.25 | 0 | jitter |
| net | `wait` | 0.81 | 0.94 | 0.95 | 1.11 | 1.27 | 11.7% | 1.34 | 0 | jitter |
| net | `cdp eval` | 1.61 | 2.00 | 1.87 | 2.22 | 7.39 | 40.5% | 3.95 | 0 | **spiky** |
| bin | `list` | 0.73 | 0.84 | 0.82 | 0.96 | 1.15 | 10.7% | 1.40 | 0 | jitter |
| bin | `unpack` | 1.01 | 1.05 | 1.04 | 1.22 | 2.51 | 22.9% | 2.41 | 0 | **spiky** |
| bin | `pack` | 1.03 | 1.14 | 1.16 | 1.42 | 1.70 | 14.0% | 1.47 | 0 | jitter |
| bin | `info` | 3.68 | 4.34 | 4.18 | 5.52 | 5.55 | 12.7% | 1.33 | 0 | jitter |
| bin | `strings` | 0.78 | 0.87 | 0.85 | 1.07 | 1.32 | 13.8% | 1.55 | 0 | **spiky** |
| bin | `hash` | 1.29 | 1.48 | 1.52 | 1.77 | 1.85 | 12.8% | 1.22 | 0 | jitter |
| bin | `sign` | 54.45 | 40.83 | 39.66 | 49.76 | 58.29 | 11.6% | 1.47 | 0 | jitter |
| script | `save` | - | 1.03 | 1.01 | 1.19 | 2.44 | 22.3% | 2.42 | 0 | **spiky** |
| script | `list` | - | 0.89 | 0.86 | 1.08 | 1.10 | 10.1% | 1.28 | 0 | jitter |
| script | `show` | - | 0.90 | 0.89 | 1.10 | 1.24 | 11.1% | 1.39 | 0 | jitter |
| script | `run` | - | 1.72 | 1.73 | 1.93 | 2.09 | 8.7% | 1.21 | 0 |  |
| script | `rm` | - | 0.93 | 0.94 | 1.04 | 1.09 | 8.6% | 1.16 | 0 |  |
| env | `list` | 1.05 | 1.03 | 1.05 | 1.16 | 1.26 | 9.7% | 1.20 | 0 |  |
| env | `which` | 0.76 | 0.92 | 0.90 | 1.13 | 1.15 | 10.9% | 1.28 | 0 | jitter |
| env | `ensure (present)` | 0.78 | 0.85 | 0.84 | 1.02 | 1.21 | 12.9% | 1.44 | 0 | jitter |
| env | `dotenv` | 0.78 | 0.88 | 0.90 | 1.01 | 1.10 | 10.2% | 1.22 | 0 | jitter |
| env | `path` | 0.76 | 0.84 | 0.84 | 1.02 | 1.04 | 10.7% | 1.24 | 0 | jitter |
| env | `doctor` | 1.03 | 1.01 | 0.99 | 1.17 | 1.32 | 9.9% | 1.33 | 0 |  |

Linux notes:
- Native MP4/MOV and WAV probing cut `media probe` from 38.59 ms to 0.86 ms (45x faster) and works with an empty `PATH` (no `ffprobe` required).
- Lazy `dlopen` of `libsqlite3.so.0` cut `data sqlite` from 2.14 ms to 1.19 ms and works with an empty `PATH` (no `sqlite3` CLI required).
- Direct scanning of `/var/lib/dpkg/info/*.list` removed the `dpkg -S` subprocess (~30 ms) from `bin sign`, cutting `/bin/ls` (an 11 MB `rust-coreutils` multicall binary where MD5 hashing dominates) from 54.45 ms to 40.83 ms, and verifying `/usr/bin/bash` in 5.74 ms.
- `img raster` falls back to the built-in geometric SVG renderer when no external SVG tool is on `PATH` (and refuses unsupported SVG features such as `<path>` with a `dakun env ensure resvg` hint).
- Smoke suite (`bash scripts/smoke.sh ./target/release/dakun`): 99 passed, 0 failed; unit tests: 29 passed, 0 failed.

## Windows x86_64 binary size, launch time, and per-command results

Measured 2026-12-13 on Windows 11 Pro 10.0.26300 (AMD Ryzen 5 5600 6-Core / 12 logical cores, 16 GB RAM, Rust 1.100.1, MSVC 17.14.45).

- Compact release binary (`TARGET=x86_64-pc-windows-msvc scripts/build-tiny.sh`): **470,016 bytes** (459.0 KiB; +21,504 B vs v0.2.0's 448,512 B), **255,673 bytes** zipped (249.7 KiB, deflate level 9).

### Windows launch time

Measured with `dakun.exe bench --runs 100 --warmup 5` on the 470,016-byte binary:

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun.exe --version` | 8.58 | 8.46 | 10.02 | 13.75 |
| `dakun.exe --help` | 8.59 | 8.55 | 9.88 | 10.21 |
| `dakun.exe list --minify` | 8.67 | 8.51 | 10.62 | 12.17 |

### Windows x86_64 per-command results (50 runs)

Measured with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command, local fixtures, local HTTP and mock CDP servers, with neither `resvg` nor `rsvg-convert` installed on the host. `img raster`, `sys doctor`, `env list`, and `env doctor` reflect the post-fix single-pass directory scan and batched SVG tool lookup (50 runs + 3 warmup via `dakun.exe bench`).

| Domain | Command | v0.2.0 mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 8.91 | 8.77 | 8.69 | 10.06 | 11.06 | 7.2% | 1.27 | 0 |  |
| meta | `--help` | 8.83 | 8.98 | 8.78 | 10.79 | 13.96 | 11.2% | 1.59 | 0 | **spiky** |
| meta | `list` | 8.93 | 9.23 | 8.87 | 11.87 | 17.38 | 15.9% | 1.96 | 0 | **spiky** |
| top | `bench` | 21.89 | 20.89 | 19.89 | 29.52 | 30.07 | 12.8% | 1.51 | 0 | **spiky** |
| top | `run` | 21.08 | 20.47 | 19.57 | 25.66 | 35.12 | 13.2% | 1.79 | 0 | **spiky** |
| top | `run --wait --then` | - | 583.75 | 584.87 | 604.18 | 609.04 | 1.8% | 1.04 | 0 |  |
| top | `log` | 9.84 | 9.90 | 9.86 | 10.99 | 13.14 | 8.3% | 1.33 | 0 |  |
| img | `info` | 11.58 | 12.22 | 11.88 | 14.08 | 14.50 | 9.1% | 1.22 | 0 |  |
| img | `resize` | 12.25 | 13.56 | 13.05 | 16.84 | 17.91 | 11.9% | 1.37 | 0 | jitter |
| img | `crop` | 12.09 | 11.24 | 11.04 | 12.41 | 13.69 | 5.6% | 1.24 | 0 |  |
| img | `diff` | 15.64 | 14.91 | 13.61 | 19.70 | 34.39 | 22.6% | 2.53 | 0 | **spiky** |
| img | `blank` | 11.28 | 9.64 | 9.24 | 11.44 | 15.13 | 12.5% | 1.64 | 0 | **spiky** |
| img | `grid` | 14.70 | 13.79 | 13.56 | 15.59 | 17.19 | 7.3% | 1.27 | 0 |  |
| img | `annotate` | 12.75 | 12.05 | 11.69 | 14.22 | 15.70 | 9.5% | 1.34 | 0 |  |
| img | `raster` | fail (50/50) | 19.50 | 19.04 | 23.36 | 24.22 | 7.9% | 1.27 | 0 | builtin |
| media | `probe (mp4)` | 51.81 | 9.15 | 9.08 | 11.15 | 12.60 | 9.7% | 1.39 | 0 |  |
| media | `probe (wav)` | - | 8.93 | 8.79 | 10.40 | 10.56 | 7.3% | 1.20 | 0 |  |
| media | `frames` | 115.48 | 75.48 | 74.42 | 84.15 | 103.78 | 7.2% | 1.39 | 0 | ext |
| media | `fixture` | 55.30 | 55.04 | 52.87 | 67.31 | 75.48 | 10.4% | 1.43 | 0 | jitter, ext |
| media | `analyze` | 56.54 | 56.19 | 55.02 | 64.44 | 81.64 | 8.7% | 1.48 | 0 | ext |
| media | `trim` | 53.55 | 54.02 | 52.01 | 63.62 | 94.59 | 13.8% | 1.82 | 0 | **spiky**, ext |
| media | `transcode` | 70.20 | 68.04 | 66.61 | 78.56 | 85.26 | 7.3% | 1.28 | 0 | ext |
| screen | `displays` | 9.16 | 9.37 | 9.37 | 10.34 | 10.64 | 5.5% | 1.14 | 0 |  |
| screen | `windows` | 9.69 | 10.21 | 9.96 | 12.39 | 15.41 | 10.2% | 1.55 | 0 | **spiky** |
| screen | `focus` | 10.37 | 10.38 | 10.33 | 11.41 | 13.53 | 7.2% | 1.31 | 0 |  |
| screen | `move (missing)` | 10.29 | 11.04 | 10.64 | 13.85 | 18.85 | 13.9% | 1.77 | 0 | **spiky** |
| screen | `capture` | 17.73 | 24.32 | 23.59 | 31.92 | 35.49 | 17.9% | 1.50 | 0 | **spiky** |
| screen | `record (help only)` | 9.19 | 10.13 | 9.94 | 12.31 | 14.10 | 10.0% | 1.42 | 0 | not measured live |
| data | `json` | 9.24 | 11.47 | 10.74 | 14.71 | 29.71 | 25.6% | 2.77 | 0 | **spiky** |
| data | `diff` | 9.58 | 11.71 | 11.62 | 13.65 | 14.69 | 9.0% | 1.26 | 0 |  |
| data | `convert` | 9.97 | 10.29 | 10.17 | 12.52 | 12.81 | 8.8% | 1.26 | 0 |  |
| data | `sqlite` | 23.30 | 11.99 | 11.79 | 13.65 | 14.52 | 8.0% | 1.23 | 0 |  |
| data | `utf8` | 10.63 | 10.70 | 10.58 | 12.35 | 14.32 | 8.4% | 1.35 | 0 |  |
| data | `calc` | 10.32 | 9.84 | 9.72 | 10.89 | 11.76 | 6.2% | 1.21 | 0 |  |
| sys | `ports` | 10.39 | 11.67 | 11.28 | 14.86 | 19.36 | 13.4% | 1.72 | 0 | **spiky** |
| sys | `free-port` | 10.87 | 11.32 | 11.23 | 12.47 | 13.11 | 5.9% | 1.17 | 0 |  |
| sys | `ps` | 16.76 | 17.14 | 16.45 | 19.76 | 40.10 | 20.4% | 2.44 | 0 | **spiky** |
| sys | `kill (pid)` | 13.05 | 14.28 | 13.99 | 15.88 | 19.69 | 8.4% | 1.41 | 0 |  |
| sys | `kill :port` | - | 15.36 | 15.19 | 17.39 | 18.26 | 5.9% | 1.20 | 0 |  |
| sys | `du` | 9.62 | 11.15 | 10.66 | 13.52 | 19.66 | 14.8% | 1.84 | 0 | **spiky** |
| sys | `info` | 9.55 | 10.45 | 10.34 | 12.22 | 13.74 | 9.4% | 1.33 | 0 |  |
| sys | `settings` | 9.36 | 10.33 | 10.13 | 11.73 | 12.48 | 7.7% | 1.23 | 0 |  |
| sys | `doctor` | 21.77 | 19.24 | 18.62 | 22.01 | 24.76 | 8.7% | 1.33 | 0 |  |
| net | `fetch` | 12.45 | 12.54 | 12.44 | 13.48 | 16.88 | 6.5% | 1.36 | 0 |  |
| net | `probe` | 11.48 | 12.35 | 12.16 | 14.39 | 15.38 | 7.7% | 1.26 | 0 |  |
| net | `extract` | 11.54 | 13.49 | 13.11 | 16.14 | 20.51 | 11.7% | 1.56 | 0 | **spiky** |
| net | `serve (to ready)` | 10.08 | 9.30 | 9.22 | 10.45 | 10.66 | 5.8% | 1.16 | 0 |  |
| net | `wait` | 10.70 | 12.64 | 11.41 | 16.79 | 45.19 | 39.4% | 3.96 | 0 | **spiky** |
| net | `cdp eval` | 11.99 | 12.27 | 11.78 | 16.01 | 17.10 | 12.0% | 1.45 | 0 | jitter |
| bin | `list` | 9.64 | 9.35 | 9.31 | 10.45 | 10.71 | 5.8% | 1.15 | 0 |  |
| bin | `unpack` | 11.33 | 12.53 | 11.97 | 17.39 | 20.68 | 14.9% | 1.73 | 0 | **spiky** |
| bin | `pack` | 11.10 | 10.53 | 10.29 | 11.58 | 11.84 | 5.8% | 1.15 | 0 |  |
| bin | `info` | 11.88 | 13.47 | 12.86 | 15.88 | 17.89 | 9.9% | 1.39 | 0 |  |
| bin | `strings` | 9.80 | 9.62 | 9.08 | 11.34 | 20.90 | 19.1% | 2.30 | 0 | **spiky** |
| bin | `hash` | 9.81 | 9.62 | 9.42 | 11.10 | 12.09 | 7.2% | 1.28 | 0 |  |
| bin | `sign` | 38.47 | 38.14 | 36.74 | 45.48 | 51.73 | 10.3% | 1.41 | 0 | jitter |
| script | `save` | - | 15.41 | 15.23 | 17.32 | 17.79 | 5.1% | 1.17 | 0 |  |
| script | `list` | - | 10.55 | 10.33 | 12.75 | 13.32 | 7.8% | 1.29 | 0 |  |
| script | `show` | - | 10.55 | 10.34 | 12.07 | 12.44 | 7.0% | 1.20 | 0 |  |
| script | `run` | - | 38.11 | 34.87 | 60.18 | 98.10 | 28.1% | 2.81 | 0 | **spiky** |
| script | `rm` | - | 11.03 | 10.62 | 13.04 | 14.29 | 8.8% | 1.35 | 0 |  |
| env | `list` | 22.66 | 19.07 | 18.40 | 22.57 | 23.89 | 8.5% | 1.30 | 0 |  |
| env | `which` | 10.98 | 9.88 | 9.77 | 10.80 | 12.14 | 6.3% | 1.24 | 0 |  |
| env | `ensure (present)` | 11.57 | 9.95 | 9.74 | 11.27 | 13.48 | 8.0% | 1.38 | 0 |  |
| env | `dotenv` | 9.97 | 8.95 | 8.97 | 9.81 | 10.37 | 5.3% | 1.16 | 0 |  |
| env | `path` | 10.34 | 9.19 | 8.86 | 10.82 | 13.83 | 10.8% | 1.56 | 0 | **spiky** |
| env | `doctor` | 23.40 | 19.45 | 18.67 | 22.44 | 24.03 | 8.3% | 1.29 | 0 |  |

Windows notes:
- `img raster` went from 50/50 failures in v0.2.0 to 0/50 failures via the built-in geometric SVG fallback (19.50 ms mean), and `dakun env ensure resvg` was verified in an isolated minimal-`PATH` environment downloading portable `resvg.exe` and rendering `<path>` SVGs.
- `data sqlite` now loads `winsqlite3.dll` directly (verified with `sqlite3.exe` absent from `PATH`), cutting query time from 23.30 ms to 11.99 ms with zero external CLI dependency.
- Native MP4 and WAV probing cut `media probe` from 51.81 ms to 9.15 ms (5.7x faster) and works without `ffprobe`.
- Restoring single-pass directory scanning for multi-tool lookup on Windows kept `env list` (19.07 ms), `env doctor` (19.45 ms), and `sys doctor` (19.24 ms) faster and far less spiky than v0.2.0 (max under 25 ms vs 44 to 72 ms previously).
- `run --wait --then` (583.75 ms) reflects Windows loopback TCP connect refusal latency when polling before the freshly spawned server binds.
- Unit tests: 31 passed, 0 failed; `bench_all.py` 5-run verification with forward-slash relative path: 67/67 passed, 0 failed.

## macOS binary size, launch time, and per-command results

Measured 2026-12-13 on an Apple M1 Pro (16 GB, macOS 27.2). Binary: `scripts/build-tiny.sh` for `aarch64-apple-darwin`, **352,592 bytes** (344.3 KiB), which is **1,904 bytes smaller than v0.2.0** (354,496 bytes) even after adding native SQLite, geometric SVG fallback, native macOS Accessibility window moving, native kernel port and process listing, native Security signature inspection, and native MP4/WAV probing.

### macOS launch time

Measured with `dakun bench --runs 100 --warmup 5`, which spawns each command directly (no Python harness):

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 1.90 | 1.89 | 2.04 | 2.23 |
| `dakun --help` | 1.89 | 1.88 | 1.98 | 2.18 |
| `dakun list --minify` | 1.96 | 1.92 | 2.15 | 2.62 |

### macOS per-command results (50 runs)

Measured with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command, local fixtures, local HTTP and mock CDP servers, display awake. All times are wall-clock per invocation and include about 1 ms of Python process-spawn overhead. `screen focus` reflects the post-fix ordering (`open -a` before Accessibility fallback, measured via the same 50-run Python harness).

| Domain | Command | v0.2.0 mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 2.97 | 2.99 | 2.97 | 3.13 | 3.20 | 2.5% | 1.08 | 0 |  |
| meta | `--help` | 2.89 | 2.98 | 2.97 | 3.08 | 3.13 | 1.7% | 1.05 | 0 |  |
| meta | `list` | 3.05 | 3.13 | 3.06 | 3.73 | 4.11 | 7.6% | 1.34 | 0 |  |
| top | `bench` | 4.46 | 4.66 | 4.53 | 5.93 | 6.15 | 9.4% | 1.36 | 0 |  |
| top | `run` | 4.66 | 4.55 | 4.38 | 5.53 | 6.02 | 10.0% | 1.37 | 0 | jitter |
| top | `run --wait --then` | - | 35.61 | 35.78 | 38.99 | 40.68 | 6.1% | 1.14 | 0 |  |
| top | `log` | 3.15 | 3.28 | 3.18 | 3.97 | 4.37 | 8.5% | 1.38 | 0 |  |
| img | `info` | 3.30 | 3.72 | 3.59 | 4.29 | 4.42 | 8.1% | 1.23 | 0 |  |
| img | `resize` | 3.75 | 3.96 | 3.87 | 4.70 | 5.07 | 9.0% | 1.31 | 0 |  |
| img | `crop` | 3.63 | 3.76 | 3.67 | 4.25 | 4.61 | 6.5% | 1.26 | 0 |  |
| img | `diff` | 4.20 | 4.47 | 4.37 | 5.16 | 5.20 | 6.4% | 1.19 | 0 |  |
| img | `blank` | 3.11 | 3.47 | 3.32 | 4.04 | 4.83 | 9.8% | 1.45 | 0 |  |
| img | `grid` | 4.19 | 4.28 | 4.25 | 4.50 | 4.82 | 2.9% | 1.13 | 0 |  |
| img | `annotate` | 3.85 | 3.94 | 3.88 | 4.42 | 5.04 | 6.0% | 1.30 | 0 |  |
| img | `raster` | 196.09 | 193.96 | 163.38 | 249.83 | 253.89 | 23.4% | 1.55 | 0 | **spiky**, ext |
| media | `probe (mp4)` | 35.02 | 3.32 | 3.27 | 3.78 | 3.85 | 6.1% | 1.18 | 0 |  |
| media | `probe (wav)` | - | 3.34 | 3.25 | 3.97 | 4.30 | 7.6% | 1.32 | 0 |  |
| media | `frames` | 42.64 | 42.63 | 42.49 | 44.02 | 45.12 | 1.8% | 1.06 | 0 | ext |
| media | `fixture` | 35.38 | 36.29 | 35.56 | 37.42 | 64.06 | 11.2% | 1.80 | 0 | **spiky**, ext |
| media | `analyze` | 35.82 | 37.64 | 37.53 | 40.04 | 42.28 | 3.8% | 1.13 | 0 | ext |
| media | `trim` | 35.34 | 34.80 | 34.29 | 36.78 | 41.25 | 4.2% | 1.20 | 0 | ext |
| media | `transcode` | 42.43 | 42.47 | 42.23 | 43.99 | 46.46 | 2.4% | 1.10 | 0 | ext |
| screen | `displays` | 40.29 | 38.53 | 38.13 | 44.15 | 45.85 | 8.8% | 1.20 | 0 |  |
| screen | `windows` | 59.42 | 56.11 | 55.37 | 62.28 | 63.23 | 6.0% | 1.14 | 0 |  |
| screen | `focus` | 47.49 | 51.90 | 48.54 | 56.74 | 218.71 | 46.7% | 4.51 | 0 | **spiky**, ext |
| screen | `move (missing)` | 1697.60 | 5.71 | 5.59 | 6.58 | 7.18 | 6.7% | 1.28 | 0 |  |
| screen | `capture` | 94.89 | 91.45 | 89.06 | 107.53 | 129.81 | 9.5% | 1.46 | 0 | ext |
| screen | `record (help only)` | 2.92 | 4.04 | 3.58 | 5.70 | 17.34 | 49.4% | 4.85 | 0 | **spiky** |
| data | `json` | 3.35 | 3.76 | 3.64 | 4.58 | 6.34 | 14.1% | 1.74 | 0 | **spiky** |
| data | `diff` | 3.15 | 3.21 | 3.17 | 3.50 | 4.05 | 5.4% | 1.28 | 0 |  |
| data | `convert` | 2.93 | 3.66 | 3.35 | 4.52 | 9.69 | 28.1% | 2.89 | 0 | **spiky** |
| data | `sqlite` | 7.02 | 4.71 | 4.59 | 5.47 | 6.50 | 8.3% | 1.41 | 0 |  |
| data | `utf8` | 3.06 | 3.44 | 3.35 | 3.99 | 5.40 | 10.9% | 1.61 | 0 | **spiky** |
| data | `calc` | 2.88 | 3.38 | 3.36 | 3.84 | 4.25 | 8.6% | 1.26 | 0 |  |
| sys | `ports` | 38.27 | 5.01 | 4.95 | 5.74 | 5.80 | 7.6% | 1.17 | 0 |  |
| sys | `free-port` | 2.97 | 3.24 | 3.11 | 4.10 | 4.38 | 9.5% | 1.41 | 0 |  |
| sys | `ps` | 33.63 | 4.01 | 3.83 | 4.78 | 5.27 | 9.8% | 1.38 | 0 |  |
| sys | `kill (pid)` | 2.96 | 3.40 | 3.29 | 4.15 | 4.34 | 8.4% | 1.32 | 0 |  |
| sys | `kill :port` | - | 5.51 | 5.41 | 6.10 | 6.61 | 6.4% | 1.22 | 0 |  |
| sys | `du` | 3.03 | 3.39 | 3.27 | 3.83 | 4.69 | 8.2% | 1.44 | 0 |  |
| sys | `info` | 2.85 | 3.21 | 3.13 | 3.69 | 3.81 | 6.7% | 1.22 | 0 |  |
| sys | `settings` | 9.30 | 10.16 | 9.94 | 11.82 | 11.90 | 8.7% | 1.20 | 0 | ext |
| sys | `doctor` | 3.41 | 3.54 | 3.44 | 4.01 | 4.53 | 8.2% | 1.32 | 0 |  |
| net | `fetch` | 3.60 | 3.87 | 3.78 | 4.61 | 4.87 | 7.6% | 1.29 | 0 |  |
| net | `probe` | 3.54 | 3.83 | 3.75 | 4.20 | 5.05 | 6.9% | 1.35 | 0 |  |
| net | `extract` | 3.43 | 4.05 | 3.88 | 5.09 | 5.24 | 10.0% | 1.35 | 0 | jitter |
| net | `serve (to ready)` | 2.68 | 3.07 | 2.87 | 3.77 | 7.33 | 22.7% | 2.56 | 0 | **spiky** |
| net | `wait` | 3.04 | 3.39 | 3.37 | 3.75 | 3.83 | 4.6% | 1.13 | 0 |  |
| net | `cdp eval` | 3.73 | 3.83 | 3.81 | 4.03 | 4.24 | 2.9% | 1.11 | 0 |  |
| bin | `list` | 2.93 | 3.16 | 3.09 | 3.61 | 4.28 | 8.0% | 1.39 | 0 |  |
| bin | `unpack` | 3.46 | 3.54 | 3.45 | 4.21 | 4.53 | 7.5% | 1.31 | 0 |  |
| bin | `pack` | 3.19 | 3.49 | 3.40 | 4.12 | 4.54 | 7.1% | 1.33 | 0 |  |
| bin | `info` | 5.00 | 5.11 | 5.11 | 5.24 | 5.32 | 1.3% | 1.04 | 0 |  |
| bin | `strings` | 2.91 | 3.28 | 3.11 | 3.91 | 4.20 | 10.1% | 1.35 | 0 | jitter |
| bin | `hash` | 3.61 | 4.01 | 3.85 | 5.05 | 5.13 | 9.0% | 1.33 | 0 |  |
| bin | `sign` | 24.62 | 10.25 | 10.08 | 11.41 | 11.91 | 4.7% | 1.18 | 0 |  |
| script | `save` | 3.86 | 4.27 | 4.15 | 4.87 | 5.31 | 7.5% | 1.28 | 0 |  |
| script | `list` | 3.03 | 3.47 | 3.38 | 4.00 | 4.36 | 8.2% | 1.29 | 0 |  |
| script | `show` | 3.03 | 3.62 | 3.56 | 4.52 | 4.72 | 11.0% | 1.33 | 0 | jitter |
| script | `run` | 7.78 | 8.16 | 8.08 | 8.80 | 11.29 | 7.5% | 1.40 | 0 |  |
| script | `rm` | 3.24 | 3.55 | 3.52 | 3.86 | 4.01 | 3.9% | 1.14 | 0 |  |
| env | `list` | 3.21 | 3.44 | 3.32 | 4.08 | 4.59 | 8.5% | 1.38 | 0 |  |
| env | `which` | 2.91 | 3.27 | 3.14 | 4.01 | 4.14 | 9.3% | 1.32 | 0 |  |
| env | `ensure (present)` | 2.94 | 3.11 | 3.08 | 3.29 | 3.36 | 2.8% | 1.09 | 0 |  |
| env | `dotenv` | 3.04 | 3.23 | 3.16 | 3.71 | 3.90 | 6.1% | 1.23 | 0 |  |
| env | `path` | 3.02 | 3.06 | 3.05 | 3.18 | 3.39 | 2.5% | 1.11 | 0 |  |
| env | `doctor` | 3.18 | 3.29 | 3.27 | 3.38 | 3.68 | 2.4% | 1.13 | 0 |  |

macOS notes:
- `screen move (missing)` dropped from 1,697.60 ms to 5.71 ms (297x faster) by checking running processes natively before invoking Accessibility; live window moves run natively via Accessibility in ~52 ms with zero `osascript`.
- `media probe` dropped from 35.02 ms to 3.32 ms (10.5x faster) via native MP4/MOV/WAV container probing.
- `sys ports` dropped from 38.27 ms to 5.01 ms (7.6x faster) and `sys ps` from 33.63 ms to 4.01 ms (8.4x faster) by replacing `lsof` and `ps` subprocesses with native `libSystem` kernel APIs.
- `bin sign` dropped from 24.62 ms to 10.25 ms (2.4x faster) via lazy-loaded `Security.framework` plus direct extended-attribute syscalls.
- `data sqlite` dropped from 7.02 ms to 4.71 ms via lazy-loaded `libsqlite3.dylib`.
- `screen record` now auto-detects the active `Capture screen` AVFoundation device index when `--display` is omitted (verified with a live 1-second capture where Continuity Camera shifted the screen device to index 3).
- `img raster` remains bimodal via Quick Look (150 to 250 ms) unless `resvg` is installed via `dakun env ensure resvg`.
- Smoke suite (`bash scripts/smoke.sh ./target/release/dakun`): 87 passed, 0 failed; unit tests: 23 passed, 0 failed.

### Not yet covered by default in `bench_all.py`

Live `screen record` (available via `--include-live-screen`), the success path of `screen move` (non-destructive on user desktops), `env ensure` downloads, real internet fetches, and `sys kill` by name.
