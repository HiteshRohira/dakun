# Performance baseline

## v0.2.0 Linux binary size, launch time, and per-command results

Measured 2026-12-10 on an AMD Ryzen 5 5600 (12 logical cores, 17 GB RAM host, Ubuntu 26.04.1 LTS on WSL2, Rust 1.100.1, `zig cc` targeting `glibc 2.17` for gnu and `lld` on Alpine for musl) using `scripts/build-tiny.sh` (`build-std=std,panic_abort`, `optimize_for_size`, `panic=immediate-abort`, `opt-level=z`, fat LTO, `strip=symbols`).

### Linux binary sizes (before vs after)

"After" sizes are the release CI artifacts (GitHub Actions `ubuntu-latest` and `ubuntu-24.04-arm`, same `scripts/build-tiny.sh`) and include the saved scripts domain.

| Target | Before (static musl + vendored OpenSSL + image) | After (dynamic libc + lazy dlopen + full-parity codecs/X11) | `.tar.gz` | Dynamic deps (`readelf -d` / `readelf -V`) |
| :--- | ---: | ---: | ---: | :--- |
| `x86_64-unknown-linux-gnu` | 6,504,928 B (6.20 MiB) | 527,360 B (515.0 KiB) | 284,632 B (278 KiB) | `libm.so.6`, `libpthread.so.0`, `libc.so.6`, `libdl.so.2` (`<= GLIBC_2.17`) |
| `aarch64-unknown-linux-gnu` | — | 437,920 B (427.7 KiB) | 277,649 B (271 KiB) | `libm.so.6`, `libpthread.so.0`, `libc.so.6`, `libdl.so.2` (`<= GLIBC_2.17`) |
| `x86_64-unknown-linux-musl` | 6,493,192 B (6.19 MiB) | 522,256 B (510.0 KiB) | 282,615 B (276 KiB) | `libc.musl-x86_64.so.1` |
| `aarch64-unknown-linux-musl` | — | 433,600 B (423.4 KiB) | 275,987 B (270 KiB) | `libc.musl-aarch64.so.1` |

### Linux launch time

Measured 2026-12-10 on the same Ubuntu 26.04.1 LTS WSL2 machine with `dakun bench --runs 100 --warmup 5` on the `x86_64-unknown-linux-gnu` binary.

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 0.63 | 0.62 | 0.76 | 0.92 |
| `dakun --help` | 0.63 | 0.61 | 0.75 | 0.85 |
| `dakun list --minify` | 0.62 | 0.59 | 0.77 | 0.92 |
| `python3 -c pass` (comparison) | 11.93 | 11.92 | 13.44 | 13.69 |

### Linux per-command results (50 runs)

Measured 2026-12-10 on the same Ubuntu 26.04.1 LTS WSL2 machine with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command against an earlier 486,152-byte `x86_64-unknown-linux-gnu` (`GLIBC_2.17`) build that predates the saved scripts domain, local fixtures, local HTTP and mock CDP servers, and headless `Xvfb` + `openbox` + `xeyes` (`DISPLAY=:97`) for `screen`. "Before mean" is the first Linux 50-run pass before fixing WSL2 9P PATH scanning (`env list`, `env doctor`, `sys doctor`, `img raster`), multi-process `media frames`, and full-package `dpkg --verify` in `bin sign`.

Spread columns: **CV** is stddev / mean. **max/p50** shows the worst single run against the typical run. Anything with CV above 10% or max/p50 above 1.5 is flagged.

| Domain | Command | Before mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 0.69 | 0.73 | 0.70 | 0.87 | 1.01 | 11.2% | 1.44 | 0 | jitter |
| meta | `--help` | 0.72 | 0.71 | 0.68 | 0.85 | 0.95 | 10.3% | 1.41 | 0 | jitter |
| meta | `list` | 0.70 | 0.70 | 0.67 | 0.81 | 0.83 | 8.1% | 1.24 | 0 | |
| top | `bench` | 1.25 | 1.25 | 1.22 | 1.40 | 1.58 | 7.4% | 1.30 | 0 | |
| top | `run` | 1.25 | 1.29 | 1.27 | 1.50 | 1.56 | 7.7% | 1.23 | 0 | |
| top | `log` | 0.76 | 0.80 | 0.75 | 1.01 | 1.03 | 11.2% | 1.37 | 0 | jitter |
| img | `info` | 1.18 | 1.19 | 1.16 | 1.41 | 1.43 | 9.5% | 1.23 | 0 | |
| img | `resize` | 1.50 | 1.58 | 1.60 | 1.84 | 2.24 | 11.5% | 1.40 | 0 | jitter |
| img | `crop` | 1.28 | 1.36 | 1.35 | 1.56 | 1.61 | 9.1% | 1.19 | 0 | |
| img | `diff` | 1.96 | 2.04 | 2.02 | 2.32 | 2.47 | 8.6% | 1.23 | 0 | |
| img | `blank` | 1.04 | 1.01 | 0.97 | 1.19 | 1.22 | 7.8% | 1.26 | 0 | |
| img | `grid` | 2.13 | 2.09 | 2.08 | 2.23 | 2.52 | 4.5% | 1.21 | 0 | |
| img | `annotate` | 1.59 | 1.62 | 1.56 | 1.85 | 2.06 | 8.5% | 1.32 | 0 | |
| img | `raster` | 71.03 | 12.41 | 10.61 | 20.83 | 41.27 | 53.9% | 3.89 | 0 | **spiky**, ext |
| media | `probe` | 35.26 | 38.59 | 37.17 | 46.05 | 56.66 | 10.9% | 1.52 | 0 | **spiky**, ext |
| media | `frames` | 106.55 | 67.70 | 66.58 | 80.04 | 86.62 | 8.2% | 1.30 | 0 | ext |
| media | `fixture` | 34.80 | 34.26 | 33.94 | 36.98 | 38.38 | 4.0% | 1.13 | 0 | ext |
| media | `analyze` | 36.33 | 36.72 | 36.62 | 39.42 | 41.45 | 3.6% | 1.13 | 0 | ext |
| media | `trim` | 37.19 | 36.03 | 35.40 | 40.88 | 45.08 | 6.3% | 1.27 | 0 | ext |
| media | `transcode` | 62.10 | 56.97 | 56.23 | 61.34 | 75.58 | 6.1% | 1.34 | 0 | ext |
| screen | `displays` | — | 2.20 | 2.24 | 2.36 | 2.40 | 5.4% | 1.07 | 0 | |
| screen | `windows` | — | 2.75 | 2.75 | 2.96 | 3.05 | 4.6% | 1.11 | 0 | |
| screen | `focus` | — | 2.80 | 2.72 | 3.36 | 3.56 | 7.5% | 1.31 | 0 | |
| screen | `move` | — | 2.58 | 2.57 | 2.76 | 2.89 | 3.4% | 1.13 | 0 | |
| screen | `capture` | — | 2.23 | 2.22 | 2.42 | 2.53 | 4.5% | 1.14 | 0 | |
| screen | `record (help only)` | — | 0.75 | 0.73 | 0.88 | 0.89 | 7.1% | 1.23 | 0 | |
| data | `json` | 0.78 | 0.81 | 0.78 | 1.01 | 1.07 | 10.6% | 1.37 | 0 | jitter |
| data | `diff` | 0.75 | 0.91 | 0.88 | 1.14 | 1.73 | 18.2% | 1.97 | 0 | jitter |
| data | `convert` | 0.71 | 0.79 | 0.77 | 0.97 | 0.99 | 10.2% | 1.29 | 0 | jitter |
| data | `sqlite` | 2.35 | 2.14 | 2.12 | 2.36 | 2.80 | 7.3% | 1.32 | 0 | ext |
| data | `utf8` | 0.89 | 0.84 | 0.81 | 0.99 | 1.06 | 10.4% | 1.31 | 0 | jitter |
| data | `calc` | 0.83 | 0.76 | 0.75 | 0.90 | 0.98 | 10.1% | 1.31 | 0 | jitter |
| sys | `ports` | 3.52 | 3.32 | 3.38 | 3.76 | 4.32 | 9.8% | 1.28 | 0 | |
| sys | `free-port` | 0.75 | 0.79 | 0.80 | 0.93 | 1.03 | 10.4% | 1.30 | 0 | jitter |
| sys | `ps` | 1.39 | 1.59 | 1.59 | 1.85 | 1.95 | 10.4% | 1.23 | 0 | jitter |
| sys | `kill` | 0.73 | 0.74 | 0.71 | 0.84 | 0.87 | 7.8% | 1.23 | 0 | |
| sys | `du` | 0.84 | 0.91 | 0.83 | 1.10 | 1.21 | 14.2% | 1.46 | 0 | jitter |
| sys | `info` | 0.92 | 0.96 | 0.92 | 1.11 | 1.20 | 8.2% | 1.31 | 0 | |
| sys | `settings` | — | 3.41 | 3.37 | 3.71 | 4.05 | 5.2% | 1.20 | 0 | ext |
| sys | `doctor` | 561.10 | 1.04 | 1.02 | 1.19 | 1.24 | 8.3% | 1.21 | 0 | |
| net | `fetch` | 1.42 | 1.10 | 1.08 | 1.24 | 1.28 | 6.7% | 1.18 | 0 | |
| net | `probe` | 1.31 | 1.13 | 1.04 | 1.43 | 3.39 | 30.3% | 3.26 | 0 | jitter |
| net | `extract` | 1.37 | 1.20 | 1.14 | 1.46 | 1.48 | 12.1% | 1.30 | 0 | jitter |
| net | `serve (to ready)` | 0.82 | 0.80 | 0.81 | 0.93 | 0.98 | 9.4% | 1.21 | 0 | |
| net | `wait` | 0.86 | 0.81 | 0.78 | 0.90 | 1.11 | 7.9% | 1.42 | 0 | |
| net | `cdp eval` | 1.68 | 1.61 | 1.59 | 1.75 | 1.89 | 5.0% | 1.18 | 0 | |
| bin | `list` | 0.78 | 0.73 | 0.71 | 0.84 | 0.88 | 5.7% | 1.23 | 0 | |
| bin | `unpack` | 0.98 | 1.01 | 0.99 | 1.16 | 1.37 | 9.6% | 1.39 | 0 | |
| bin | `pack` | 1.00 | 1.03 | 1.00 | 1.19 | 1.30 | 8.5% | 1.30 | 0 | |
| bin | `info` | 3.21 | 3.68 | 3.50 | 4.30 | 5.25 | 11.1% | 1.50 | 0 | jitter |
| bin | `strings` | 0.74 | 0.78 | 0.77 | 0.91 | 0.96 | 8.5% | 1.25 | 0 | |
| bin | `hash` | 1.16 | 1.29 | 1.28 | 1.46 | 1.56 | 8.8% | 1.22 | 0 | |
| bin | `sign` | — | 54.45 | 53.92 | 58.57 | 62.23 | 4.1% | 1.15 | 0 | ext |
| env | `list` | 557.37 | 1.05 | 1.04 | 1.18 | 1.25 | 8.4% | 1.20 | 0 | |
| env | `which` | 0.79 | 0.76 | 0.73 | 0.90 | 1.00 | 9.6% | 1.36 | 0 | |
| env | `ensure (present)` | 0.77 | 0.78 | 0.77 | 0.94 | 0.97 | 9.9% | 1.26 | 0 | |
| env | `dotenv` | 0.76 | 0.78 | 0.77 | 0.87 | 0.88 | 8.1% | 1.15 | 0 | |
| env | `path` | 0.77 | 0.76 | 0.74 | 0.91 | 0.96 | 9.7% | 1.30 | 0 | |
| env | `doctor` | 563.11 | 1.03 | 1.02 | 1.20 | 1.26 | 9.7% | 1.23 | 0 | |

Linux notes:
- Skipping WSL2 Windows `/mnt/[a-z]/` 9P PATH directories during native Linux tool scans cut `env list`, `env doctor`, and `sys doctor` from ~560 ms to ~1.04 ms (540x faster), and cut `img raster` (which checks for `resvg` before `rsvg-convert`) from 71.03 ms to 12.41 ms (p50 10.61 ms).
- Extracting all `--at` timestamps in a single `ffmpeg` invocation cut `media frames` from 106.55 ms to 67.70 ms.
- Verifying a single file against `/var/lib/dpkg/info/<pkg>.md5sums` with built-in MD5 instead of running `dpkg --verify <pkg>` across all files in `rust-coreutils` cut `bin sign /bin/ls` from 1,758.96 ms to 54.45 ms (28 ms `dpkg -S` + 25 ms MD5 over the 10 MB multicall binary).
- All sub-2 ms commands flagged `jitter` have under 0.3 ms of absolute stddev from process spawn and WSL2 scheduling; `img raster` (`rsvg-convert`) and `media probe` (`ffprobe`) reflect external tool startup variance.

## v0.2.0 launch time

Measured 2026-12-10 on the same Apple M1 Pro (16 GB, macOS 27.2) with `dakun bench --runs 100 --warmup 5`, which spawns each command directly (no Python harness). Binary: `scripts/build-tiny.sh` for aarch64-apple-darwin, 320,288 bytes (313 KiB).

| Command | Mean | p50 | p95 | Max |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 2.12 | 2.07 | 2.42 | 3.81 |
| `dakun --help` | 2.10 | 2.03 | 2.56 | 3.19 |
| `dakun list --minify` | 2.17 | 2.10 | 2.81 | 3.39 |
| `python3 -c pass` (Python 3.12.10, for comparison) | 21.14 | 21.16 | 21.69 | 22.27 |

## Saved scripts (`script` domain)

Measured 2026-12-11 on the same Apple M1 Pro (16 GB, macOS 27.2) with `dakun bench --runs 50 --warmup 3` against a trivial `sh` script (`echo ok`) in a temp `DAKUN_SCRIPTS_DIR`. Binary: `scripts/build-tiny.sh` for aarch64-apple-darwin, 354,384 bytes (346 KiB). For comparison, main at 19b2ac4 (before saved scripts) builds to 320,352 bytes. The 320,288-byte figure above is v0.2.0.

| Command | Mean | p50 | p95 | Max | Stddev | Fail |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `script save` (`--force`) | 2.99 | 2.79 | 3.48 | 6.69 | 0.62 | 0 |
| `script list` | 1.97 | 1.94 | 2.17 | 2.18 | 0.08 | 0 |
| `script show` | 2.00 | 1.95 | 2.28 | 2.47 | 0.12 | 0 |
| `script run` (`sh`, `echo ok`) | 6.54 | 6.75 | 6.92 | 7.27 | 0.55 | 0 |

`script save --force` builds the new entry in a temp directory and swaps it in with two renames. Across three 50-run passes, one or two runs per pass took 6 to 8 ms in that swap; p50 stayed at 2.8 to 2.9 ms.

## Windows x86_64 binary size, launch time, and per-command results

Measured 2026-12-11 on Windows 10.0.26300 (AMD Ryzen 5 5600 6-Core / 12 logical cores, 16 GB RAM, Rust 1.100.1, MSVC 14.44).

- Baseline (`cargo build --release --target x86_64-pc-windows-msvc` with `RUSTFLAGS="-C target-feature=+crt-static"`): **1,281,536 bytes** (1,251.5 KiB; 1,282,560 bytes in CI).
- Initial tiny build (`TARGET=x86_64-pc-windows-msvc ./scripts/build-tiny.sh`, zero external crate dependencies, lazy WinHTTP + WIC, pure-Rust RFC 1951 deflate/inflate, direct Win32 process/thread/stdio/entry, `build-std` with `optimize_for_size,compiler-builtins-mem`): **362,496 bytes** (354.0 KiB).
- After replacing PowerShell/netstat/reg/taskkill subprocesses with native Win32/NT APIs (`NtQuerySystemInformation`, `NtQueryInformationProcess`, `GetExtendedTcpTable`, `RegOpenKeyExW`/`RegQueryValueExW`, `WinVerifyTrust`, `TerminateProcess`), fast pure-Rust PNG codec, blocking pipe capture, and single-pass PATH scanning: **395,264 bytes** (386.0 KiB), **214,800 bytes** zipped (-69.2% vs baseline).
- Current release CI artifacts, which add the saved scripts domain and a built-in lossless WebP decoder: x86_64 **448,512 bytes** (438.0 KiB), **236,355 bytes** zipped; aarch64 **395,776 bytes** (386.5 KiB), **221,788 bytes** zipped.

Cold launch measured with `dakun bench --runs 100 --warmup 5` on the 395,264-byte binary:

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 9.72 | 9.44 | 11.25 | 15.84 |
| `dakun --help` | 12.43 | 10.43 | 20.75 | 75.36 |
| `dakun list --minify` | 9.82 | 9.68 | 11.21 | 13.33 |

### Windows x86_64 per-command results

Measured 2026-12-11 on the same Windows 10.0.26300 host with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command, local fixtures, local HTTP and mock CDP servers, and portable `sqlite3` installed via `dakun env ensure sqlite3`. "Before mean" is the 362,496-byte build before native Win32 replacements (where `data sqlite` exited 1 without `sqlite3` installed). "Mean" through "Flag" are the 395,264-byte build. Anything with CV above 10% or max/p50 above 1.5 is flagged.

| Domain | Command | Before mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 10.50 | 8.91 | 8.88 | 9.99 | 10.14 | 5.6% | 1.14 | 0 | |
| meta | `--help` | 10.82 | 8.83 | 8.74 | 10.03 | 10.16 | 6.7% | 1.16 | 0 | |
| meta | `list` | 9.84 | 8.93 | 8.84 | 10.38 | 11.41 | 7.8% | 1.29 | 0 | |
| top | `bench` | 22.66 | 21.89 | 20.09 | 24.12 | 85.19 | 42.4% | 4.24 | 0 | **spiky** |
| top | `run` | 32.14 | 21.08 | 20.13 | 22.89 | 47.56 | 19.7% | 2.36 | 0 | **spiky** |
| top | `log` | 10.41 | 9.84 | 9.43 | 13.32 | 16.69 | 15.5% | 1.77 | 0 | **spiky** |
| img | `info` | 17.20 | 11.58 | 11.43 | 14.07 | 14.19 | 8.5% | 1.24 | 0 | |
| img | `resize` | 21.58 | 12.25 | 12.05 | 15.31 | 16.26 | 10.4% | 1.35 | 0 | jitter |
| img | `crop` | 20.62 | 12.09 | 11.68 | 14.15 | 16.67 | 9.9% | 1.43 | 0 | |
| img | `diff` | 21.30 | 15.64 | 14.99 | 19.89 | 20.48 | 13.8% | 1.37 | 0 | **spiky** |
| img | `blank` | 17.25 | 11.28 | 10.83 | 15.69 | 18.12 | 18.1% | 1.67 | 0 | **spiky** |
| img | `grid` | 22.22 | 14.70 | 14.39 | 17.94 | 18.53 | 9.3% | 1.29 | 0 | |
| img | `annotate` | 21.48 | 12.75 | 12.47 | 16.14 | 16.87 | 11.7% | 1.35 | 0 | jitter |
| img | `raster` | 16.38 | 15.64 | 15.22 | 17.78 | 19.29 | 7.7% | 1.27 | 50 | no resvg |
| media | `probe` | 71.73 | 51.81 | 51.43 | 55.82 | 67.37 | 6.3% | 1.31 | 0 | ext |
| media | `frames` | 145.15 | 115.48 | 113.18 | 125.72 | 130.81 | 4.2% | 1.16 | 0 | ext |
| media | `fixture` | 63.83 | 55.30 | 52.77 | 62.12 | 106.69 | 14.6% | 2.02 | 0 | ext, **spiky** |
| media | `analyze` | 63.90 | 56.54 | 55.06 | 65.00 | 66.79 | 6.9% | 1.21 | 0 | ext |
| media | `trim` | 65.97 | 53.55 | 53.03 | 60.26 | 60.84 | 5.8% | 1.15 | 0 | ext |
| media | `transcode` | 81.18 | 70.20 | 67.13 | 88.42 | 132.49 | 16.9% | 1.97 | 0 | ext, **spiky** |
| screen | `displays` | 10.23 | 9.16 | 9.01 | 10.56 | 11.06 | 6.8% | 1.23 | 0 | |
| screen | `windows` | 10.55 | 9.69 | 9.79 | 10.80 | 10.88 | 5.3% | 1.11 | 0 | |
| screen | `focus` | 10.74 | 10.37 | 10.00 | 12.02 | 19.42 | 14.7% | 1.94 | 0 | **spiky** |
| screen | `move` | 10.30 | 10.29 | 9.89 | 12.62 | 15.09 | 11.1% | 1.53 | 0 | **spiky** |
| screen | `capture` | 25.41 | 17.73 | 16.62 | 22.63 | 23.95 | 14.6% | 1.44 | 0 | **spiky** |
| screen | `record` (help only) | 9.89 | 9.19 | 8.77 | 11.38 | 12.04 | 10.8% | 1.37 | 0 | not measured live, jitter |
| data | `json` | 11.16 | 9.24 | 9.08 | 10.70 | 12.30 | 8.3% | 1.35 | 0 | |
| data | `diff` | 10.72 | 9.58 | 9.35 | 11.40 | 12.50 | 8.4% | 1.34 | 0 | |
| data | `convert` | 10.04 | 9.97 | 9.40 | 12.11 | 18.35 | 17.0% | 1.95 | 0 | **spiky** |
| data | `sqlite` | 13.77 | 23.30 | 22.66 | 28.67 | 30.24 | 9.4% | 1.33 | 0 | ext |
| data | `utf8` | 10.82 | 10.63 | 10.32 | 12.30 | 15.33 | 11.1% | 1.48 | 0 | **spiky** |
| data | `calc` | 9.91 | 10.32 | 9.96 | 13.47 | 15.24 | 15.7% | 1.53 | 0 | **spiky** |
| sys | `ports` | 49.45 | 10.39 | 10.26 | 11.95 | 12.59 | 6.6% | 1.23 | 0 | |
| sys | `free-port` | 11.11 | 10.87 | 10.51 | 12.84 | 13.71 | 10.3% | 1.30 | 0 | jitter |
| sys | `ps` | 1181.95 | 16.76 | 15.59 | 23.83 | 26.31 | 20.0% | 1.69 | 0 | **spiky** |
| sys | `kill` | 85.67 | 13.05 | 12.48 | 15.74 | 16.69 | 9.6% | 1.34 | 0 | |
| sys | `du` | 10.97 | 9.62 | 9.50 | 10.92 | 11.53 | 6.1% | 1.21 | 0 | |
| sys | `info` | 9.71 | 9.55 | 9.35 | 11.02 | 11.67 | 8.4% | 1.25 | 0 | |
| sys | `settings` | 31.42 | 9.36 | 9.20 | 10.86 | 11.73 | 8.2% | 1.27 | 0 | |
| sys | `doctor` | 39.41 | 21.77 | 20.98 | 26.96 | 27.21 | 11.7% | 1.30 | 0 | **spiky** |
| net | `fetch` | 12.70 | 12.45 | 11.99 | 15.38 | 18.02 | 12.0% | 1.50 | 0 | **spiky** |
| net | `probe` | 11.75 | 11.48 | 11.13 | 13.81 | 14.98 | 9.2% | 1.35 | 0 | |
| net | `extract` | 12.45 | 11.54 | 11.40 | 12.91 | 13.17 | 5.6% | 1.16 | 0 | |
| net | `serve` (to ready) | 9.66 | 10.08 | 9.55 | 13.72 | 17.57 | 16.4% | 1.84 | 0 | **spiky** |
| net | `wait` | 11.85 | 10.70 | 10.58 | 12.03 | 12.19 | 5.7% | 1.15 | 0 | |
| net | `cdp eval` | 12.54 | 11.99 | 11.74 | 14.05 | 14.80 | 8.4% | 1.26 | 0 | |
| bin | `list` | 10.47 | 9.64 | 9.44 | 12.39 | 15.01 | 12.8% | 1.59 | 0 | **spiky** |
| bin | `unpack` | 12.15 | 11.33 | 11.15 | 13.10 | 14.33 | 7.9% | 1.29 | 0 | |
| bin | `pack` | 11.26 | 11.10 | 10.76 | 13.74 | 14.51 | 10.2% | 1.35 | 0 | jitter |
| bin | `info` | 12.66 | 11.88 | 11.86 | 12.95 | 13.04 | 5.0% | 1.10 | 0 | |
| bin | `strings` | 10.34 | 9.80 | 9.59 | 11.44 | 11.93 | 7.8% | 1.24 | 0 | |
| bin | `hash` | 10.77 | 9.81 | 9.74 | 10.84 | 10.95 | 5.5% | 1.12 | 0 | |
| bin | `sign` | 1041.68 | 38.47 | 37.79 | 43.62 | 44.33 | 6.3% | 1.17 | 0 | |
| env | `list` | 45.48 | 22.66 | 20.11 | 37.04 | 72.12 | 38.6% | 3.59 | 0 | **spiky** |
| env | `which` | 11.97 | 10.98 | 10.78 | 13.66 | 14.03 | 11.4% | 1.30 | 0 | jitter |
| env | `ensure` (present) | 11.49 | 11.57 | 11.25 | 14.09 | 19.40 | 13.9% | 1.72 | 0 | **spiky** |
| env | `dotenv` | 11.46 | 9.97 | 9.61 | 11.89 | 12.67 | 9.3% | 1.32 | 0 | |
| env | `path` | 11.04 | 10.34 | 10.41 | 12.66 | 13.56 | 12.6% | 1.30 | 0 | jitter |
| env | `doctor` | 41.34 | 23.40 | 22.47 | 37.00 | 44.02 | 21.2% | 1.96 | 0 | **spiky** |

Notes on Windows measurements:
- `img raster` failed 50/50 because neither `resvg` nor `rsvg-convert` was installed on the test machine.
- `data sqlite` failed 50/50 on the "before" run (no `sqlite3` CLI present, returning an immediate error at 13.77 ms) and passed 50/50 at 23.30 ms after `dakun env ensure sqlite3`.
- Isolated single-run outliers on otherwise ~9–20 ms commands (such as `bench` max 85.2 ms vs p95 24.1 ms, `run` max 47.6 ms vs p95 22.9 ms, `env list` max 72.1 ms vs p50 20.1 ms, and `media fixture`/`transcode` file-write runs) reflect Windows scheduler and real-time Defender scan pauses on process creation and newly written files.
- Removing `Sleep(1)`/`Sleep(2)` pipe-polling loops (which quantize to Windows' 15.6 ms timer tick) cut `run` from 32.14 ms to 21.08 ms and cut 8–30 ms from every `media` subcommand.

## v0.1.0 per-command results

Measured 2026-12-05 on an Apple M1 Pro (16 GB, macOS 27.2) with `scripts/bench_all.py`: 50 measured runs plus 3 warmup per command, local fixtures, local HTTP and mock CDP servers. All times are wall-clock per invocation and include about 1 ms of Python process-spawn overhead. "Before" is the v0 build (1,124,944 bytes). "After" is v0.1.0 (303,616 bytes).

Screen commands were re-measured with the display awake. During the first overnight run the display was asleep, which made `screen capture` fail 50 of 50 times and made `screen displays` return an empty list (see Failures).

### Full results (after)

Spread columns: **CV** is stddev / mean. **max/p50** shows the worst single run against the typical run. Anything with CV above 10% or max/p50 above 1.5 is flagged.

| Domain | Command | Before mean | Mean | p50 | p95 | Max | CV | max/p50 | Fail | Flag |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| meta | `--version` | 4.75 | 3.47 | 3.48 | 4.08 | 4.13 | 8.5% | 1.19 | 0 | |
| meta | `--help` | 4.79 | 3.15 | 2.94 | 3.86 | 3.97 | 11.3% | 1.35 | 0 | jitter |
| meta | `list` | 4.71 | 3.08 | 2.94 | 3.98 | 4.12 | 10.6% | 1.40 | 0 | jitter |
| top | `bench` | 6.05 | 4.22 | 4.18 | 4.70 | 5.19 | 5.5% | 1.24 | 0 | |
| top | `run` | 57.86 | 4.86 | 4.78 | 6.21 | 7.17 | 11.5% | 1.50 | 0 | jitter |
| top | `log` | 5.14 | 2.99 | 2.98 | 3.07 | 3.21 | 2.1% | 1.08 | 0 | |
| img | `info` | 5.27 | 3.22 | 3.21 | 3.31 | 3.47 | 1.8% | 1.08 | 0 | |
| img | `resize` | 6.21 | 3.49 | 3.48 | 3.60 | 3.75 | 2.1% | 1.08 | 0 | |
| img | `crop` | 5.58 | 3.64 | 3.50 | 4.14 | 4.87 | 8.5% | 1.39 | 0 | |
| img | `diff` | 6.42 | 3.98 | 3.99 | 4.10 | 4.14 | 1.5% | 1.04 | 0 | |
| img | `blank` | 4.86 | 3.07 | 3.06 | 3.17 | 3.23 | 1.9% | 1.06 | 0 | |
| img | `grid` | 7.62 | 4.56 | 4.53 | 5.18 | 5.67 | 7.9% | 1.25 | 0 | |
| img | `annotate` | 6.12 | 4.31 | 4.28 | 4.67 | 5.15 | 5.2% | 1.20 | 0 | |
| img | `raster` | 183.75 | 192.34 | 158.28 | 262.38 | 293.56 | 24.6% | 1.85 | 0 | **spiky, slow** |
| media | `probe` | 35.09 | 34.72 | 34.09 | 36.97 | 37.25 | 3.9% | 1.09 | 0 | ext |
| media | `frames` | 79.62 | 78.38 | 78.02 | 82.26 | 82.51 | 2.9% | 1.06 | 0 | **slow** |
| media | `fixture` | 36.18 | 35.13 | 34.82 | 36.93 | 37.16 | 3.5% | 1.07 | 0 | ext |
| media | `analyze` | 36.94 | 36.08 | 35.86 | 37.88 | 38.07 | 2.8% | 1.06 | 0 | ext |
| media | `trim` | 35.74 | 35.21 | 34.30 | 37.37 | 37.48 | 3.8% | 1.09 | 0 | ext |
| media | `transcode` | 43.30 | 42.44 | 42.30 | 44.13 | 44.49 | 2.1% | 1.05 | 0 | ext |
| screen | `displays` | 61.15 | 41.23 | 41.11 | 44.30 | 47.07 | 4.6% | 1.15 | 0 | **slow** |
| screen | `windows` | 85.92 | 59.46 | 59.41 | 64.27 | 66.35 | 4.9% | 1.12 | 0 | **slow** |
| screen | `focus` | 2144.97 | 50.46 | 49.28 | 58.95 | 65.46 | 8.8% | 1.33 | 0 | slow |
| screen | `move` | 1741.90 | 1724.88 | 1724.66 | 1737.60 | 1742.63 | 0.4% | 1.01 | 0 | **very slow** |
| screen | `capture` | 355.27 | 93.52 | 90.91 | 109.40 | 134.78 | 9.5% | 1.48 | 0 | **slow** |
| screen | `record` (help only) | 5.66 | 3.07 | 2.99 | 3.49 | 3.61 | 7.1% | 1.21 | 0 | not measured live |
| data | `json` | 5.98 | 3.18 | 3.12 | 3.79 | 3.99 | 9.1% | 1.28 | 0 | |
| data | `diff` | 5.91 | 3.30 | 3.21 | 4.06 | 4.75 | 11.2% | 1.48 | 0 | jitter |
| data | `convert` | 5.99 | 3.44 | 3.38 | 3.95 | 4.05 | 8.7% | 1.20 | 0 | |
| data | `sqlite` | 10.45 | 7.30 | 7.22 | 7.91 | 8.14 | 4.8% | 1.13 | 0 | ext |
| data | `utf8` | 5.54 | 3.42 | 3.40 | 3.93 | 4.07 | 6.5% | 1.20 | 0 | |
| data | `calc` | 5.75 | 3.10 | 2.97 | 3.49 | 3.60 | 7.4% | 1.21 | 0 | |
| sys | `ports` | 37.24 | 35.31 | 35.37 | 37.15 | 37.47 | 2.8% | 1.06 | 0 | **slow** |
| sys | `free-port` | 6.23 | 3.33 | 3.30 | 3.69 | 3.71 | 5.6% | 1.12 | 0 | |
| sys | `ps` | 48.94 | 44.70 | 44.24 | 47.51 | 49.02 | 3.5% | 1.11 | 0 | **slow** |
| sys | `kill` | 7.73 | 3.32 | 3.25 | 3.70 | 3.81 | 6.1% | 1.17 | 0 | |
| sys | `du` | 5.95 | 3.40 | 3.38 | 3.81 | 3.85 | 6.0% | 1.14 | 0 | |
| sys | `info` | 20.40 | 3.38 | 3.39 | 3.79 | 3.96 | 8.1% | 1.17 | 0 | |
| sys | `settings` | 13.02 | 10.21 | 10.04 | 11.32 | 11.84 | 5.0% | 1.18 | 0 | ext |
| sys | `doctor` | 6.02 | 3.68 | 3.61 | 4.09 | 4.35 | 5.8% | 1.20 | 0 | |
| net | `fetch` | 6.47 | 3.80 | 3.75 | 4.22 | 4.28 | 7.0% | 1.14 | 0 | |
| net | `probe` | 6.57 | 4.02 | 4.01 | 4.56 | 4.67 | 6.5% | 1.17 | 0 | |
| net | `extract` | 6.42 | 3.84 | 3.83 | 4.33 | 4.50 | 7.3% | 1.17 | 0 | |
| net | `serve` (to ready) | 5.14 | 3.14 | 3.11 | 3.46 | 3.53 | 6.0% | 1.13 | 0 | |
| net | `wait` | 5.59 | 3.32 | 3.28 | 3.76 | 3.96 | 7.4% | 1.21 | 0 | |
| net | `cdp eval` | 6.31 | 4.28 | 4.25 | 4.69 | 4.90 | 5.4% | 1.15 | 0 | |
| bin | `list` | 5.64 | 3.18 | 3.19 | 3.54 | 3.74 | 6.3% | 1.18 | 0 | |
| bin | `unpack` | 5.82 | 3.50 | 3.47 | 4.02 | 4.12 | 6.7% | 1.19 | 0 | |
| bin | `pack` | 5.82 | 3.93 | 3.90 | 4.52 | 4.74 | 6.8% | 1.22 | 0 | |
| bin | `info` | 24.08 | 5.80 | 5.70 | 6.30 | 7.47 | 6.2% | 1.31 | 0 | |
| bin | `strings` | 5.56 | 3.89 | 3.85 | 5.00 | 5.38 | 11.4% | 1.39 | 0 | jitter |
| bin | `hash` | 6.64 | 4.05 | 4.03 | 4.46 | 5.06 | 6.5% | 1.26 | 0 | |
| bin | `sign` | 29.13 | 25.83 | 25.53 | 27.11 | 32.62 | 4.5% | 1.28 | 0 | **slow** |
| env | `list` | 5.76 | 3.61 | 3.49 | 4.23 | 4.45 | 8.1% | 1.27 | 0 | |
| env | `which` | 5.71 | 3.29 | 3.19 | 3.71 | 3.96 | 7.6% | 1.24 | 0 | |
| env | `ensure` (present) | 5.53 | 3.27 | 3.19 | 3.70 | 3.87 | 6.8% | 1.21 | 0 | |
| env | `dotenv` | 5.64 | 3.36 | 3.30 | 3.83 | 3.94 | 6.5% | 1.19 | 0 | |
| env | `path` | 5.65 | 3.34 | 3.34 | 3.71 | 3.89 | 6.7% | 1.16 | 0 | |
| env | `doctor` | 5.95 | 3.70 | 3.67 | 4.16 | 4.26 | 6.0% | 1.16 | 0 | |

Native launch (100 runs, `dakun bench`, no Python overhead): `--version` 3.96 to 2.07 ms, `--help` 3.92 to 1.89 ms, `list --minify` 3.91 to 1.92 ms.

### Spiky and uneven runs

| Command | What happened | Likely cause |
| :--- | :--- | :--- |
| `img raster` | Bimodal: runs cluster near 150 ms and near 255 ms; max 294 ms is 1.85x p50; CV about 25%. Same on before and after. | Quick Look (`qlmanage`) is a daemon round trip; some calls generate a fresh thumbnail, others hit a warm path. |
| `screen capture` (before) | One run took **9,601 ms** against a 118 ms p50 (82x). Mean 355 ms is 3x the median. | `screencapture` subprocess stalled once (window server / TCC check). |
| `screen capture` (after) | Max 135 ms vs p50 91 ms (1.48x), CV 9.5%. | Subprocess plus PNG write by `screencapture`. |
| `screen displays` / `windows` (before) | CV 22% and 20%, max up to 131 ms. | Eager framework linking plus window server connection on every launch. |
| `data convert` (first run) | One 8.16 ms run against a 3.60 ms p50 (2.27x). | Did not reproduce in a second 50-run pass (max 4.05 ms), so it was system noise, not code. |
| `run`, `--help`, `list`, `data diff`, `bin strings` | CV 10 to 12%, worst runs 1.35 to 1.5x p50. | Under 1.5 ms of absolute jitter from process spawn and scheduler. `run` also spawns a child. |
| `screen focus` | Max 65 ms vs p50 49 ms (1.33x). | `open -a` goes through LaunchServices. |
| `bin sign` | Max 32.6 ms vs p50 25.5 ms (1.28x). | Two subprocesses (`codesign` and `xattr`). |

### Failures

| Command | Runs failed | Cause | Status |
| :--- | :--- | :--- | :--- |
| `screen capture` | 50/50, before and after, overnight run | Display was asleep: `screencapture` returned "could not create image from rect". Passed 50/50 once the display was awake. | Open |
| `screen displays` | Not counted as failure, but returned `{"count":0}` while the display slept, on both builds | The display list API returns nothing when displays are asleep. | Open |
| `screen record` | 50/50 on the before build | Old build had no `help` path, so the benchmark call tried to record and failed. | Fixed |
| `media frames` | 50/50 on both builds in the first attempt | A requested timestamp at or past the end of a short clip made ffmpeg fail, and the whole command failed. | Open |

### Not yet covered by the benchmark

Live `screen record`, the success path of `screen move`, `env ensure` downloads, real internet fetches, `sys kill` by port or name, and `run --wait/--then`.
