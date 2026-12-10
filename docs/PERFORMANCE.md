# Performance baseline

## v0.2.0 launch time

Measured 2026-12-10 on the same Apple M1 Pro (16 GB, macOS 27.2) with `dakun bench --runs 100 --warmup 5`, which spawns each command directly (no Python harness). Binary: `scripts/build-tiny.sh` for aarch64-apple-darwin, 320,288 bytes (313 KiB).

| Command | Mean | p50 | p95 | Max |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 2.12 | 2.07 | 2.42 | 3.81 |
| `dakun --help` | 2.10 | 2.03 | 2.56 | 3.19 |
| `dakun list --minify` | 2.17 | 2.10 | 2.81 | 3.39 |
| `python3 -c pass` (Python 3.12.10, for comparison) | 21.14 | 21.16 | 21.69 | 22.27 |

## Windows x86_64 binary size and launch time

Measured 2026-12-10 on Windows 10.0.26300 (AMD Ryzen 5 5600 6-Core / 12 logical cores, 16 GB RAM, Rust 1.100.1, MSVC 14.44).

- Before (`cargo build --release --target x86_64-pc-windows-msvc` with `RUSTFLAGS="-C target-feature=+crt-static"`): **1,281,536 bytes** (1,251.5 KiB; 1,282,560 bytes in CI).
- After (`TARGET=x86_64-pc-windows-msvc ./scripts/build-tiny.sh`, zero external crate dependencies, lazy WinHTTP + WIC, pure-Rust RFC 1951 deflate/inflate, direct Win32 process/thread/stdio/entry, `build-std` with `optimize_for_size,compiler-builtins-mem`, linking only OS DLLs including `api-ms-win-crt-math-l1-1-0.dll`): **362,496 bytes** (354.0 KiB), **198,725 bytes** zipped (-71.7%).

Cold launch measured with `dakun bench --runs 100 --warmup 5` on the 362,496-byte binary:

| Command | Mean (ms) | p50 (ms) | p95 (ms) | Max (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `dakun --version` | 10.32 | 10.02 | 12.87 | 16.60 |
| `dakun --help` | 9.78 | 9.61 | 11.56 | 12.69 |
| `dakun list --minify` | 11.00 | 9.93 | 16.55 | 28.07 |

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

Live `screen record`, the success path of `screen move`, `env ensure` downloads, real internet fetches, `sys kill` by port or name, `run --wait/--then`, and Windows builds.
