#!/usr/bin/env python3
"""Exhaustive benchmarker for every dakun command.

Usage: python3 scripts/bench_all.py <work_dir> <dakun_binary> <out.json> [runs=50] [--include-live-screen]
Builds local fixtures in <work_dir> (needs ffmpeg for media), starts local HTTP and mock CDP servers,
then runs every command <runs> times (+3 warmup) and writes min/p50/p95/max/mean/stddev/failures.
"""

import argparse
import base64
import hashlib
import http.server
import json
import math
import os
import shutil
import socket
import socketserver
import sqlite3
import statistics
import struct
import subprocess
import sys
import tarfile
import threading
import time
import zipfile
from pathlib import Path

def parse_args():
    ap = argparse.ArgumentParser(description="Exhaustive benchmarker for every dakun command.")
    ap.add_argument("work_dir", type=Path)
    ap.add_argument("dakun_binary")
    ap.add_argument("out_json", type=Path)
    ap.add_argument("runs", nargs="?", type=int, default=50)
    ap.add_argument(
        "--include-live-screen",
        action="store_true",
        help="Also run a short live screen record (0.5s) and verify the resulting MP4 with media probe",
    )
    return ap.parse_args()


ARGS = parse_args()
SCRATCH = ARGS.work_dir
BINARY = str(Path(ARGS.dakun_binary).resolve())
OUT_JSON = ARGS.out_json
RUNS = ARGS.runs
INCLUDE_LIVE_SCREEN = ARGS.include_live_screen
WARMUP = 3
IS_WIN = sys.platform == "win32"

FIX = SCRATCH / "bench_fixtures"
OUT = SCRATCH / "bench_out"


def make_png(path: Path, w: int, h: int, mode: str = "grad"):
    import zlib

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            if mode == "blank":
                r, g, b, a = 12, 12, 12, 255
            elif mode == "grad":
                r = (x * 255) // max(w - 1, 1)
                g = (y * 255) // max(h - 1, 1)
                b = ((x + y) * 127) // max(w + h - 2, 1)
                a = 255
            else:
                r = (x * 255) // max(w - 1, 1)
                g = (y * 255) // max(h - 1, 1)
                b = ((x + y) * 127) // max(w + h - 2, 1)
                if 20 <= x <= 60 and 20 <= y <= 60:
                    r, g, b = 250, 40, 40
                a = 255
            raw.extend((r, g, b, a))

    def chunk(tag: bytes, data: bytes) -> bytes:
        c = tag + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 1)) + chunk(b"IEND", b"")
    path.write_bytes(png)


def make_asar(path: Path):
    payload = b"console.log('hello dakun');\n"
    header = json.dumps({"files": {"index.js": {"size": len(payload), "offset": "0"}}}).encode()
    # Chromium pickle format: 4-byte payload size, 4-byte string len, string + padding
    str_len = len(header)
    pad = (4 - (str_len % 4)) % 4
    inner_size = 4 + str_len + pad
    outer_size = 4 + inner_size
    blob = struct.pack("<IIII", 4, outer_size, inner_size, str_len) + header + (b"\x00" * pad) + payload
    path.write_bytes(blob)


def setup_fixtures(binary: str):
    if FIX.exists():
        shutil.rmtree(FIX)
    if OUT.exists():
        shutil.rmtree(OUT)
    FIX.mkdir(parents=True)
    OUT.mkdir(parents=True)

    # Images
    make_png(FIX / "a.png", 128, 128, "grad")
    make_png(FIX / "b.png", 128, 128, "diff")
    make_png(FIX / "blank.png", 128, 128, "blank")
    (FIX / "icon.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">'
        '<rect width="64" height="64" fill="#3b82f6"/>'
        '<circle cx="32" cy="32" r="18" fill="#ffffff"/></svg>'
    )

    # Data fixtures
    (FIX / "a.json").write_text(json.dumps({
        "name": "dakun",
        "version": "0.1.0",
        "items": [{"id": i, "score": i * 10, "ok": i % 2 == 0} for i in range(1, 21)],
    }, indent=2))
    (FIX / "b.json").write_text(json.dumps({
        "name": "dakun",
        "version": "0.2.0",
        "items": [{"id": i, "score": i * 10 + (1 if i == 5 else 0), "ok": i % 2 == 0} for i in range(1, 21)],
        "extra": True,
    }, indent=2))
    (FIX / "sample.yaml").write_text("name: dakun\nversion: 1\ntags:\n  - fast\n  - small\n")
    (FIX / "sample.csv").write_text("id,name,score\n1,alpha,99.5\n2,beta,88.0\n3,gamma,91.2\n")

    # SQLite DB
    conn = sqlite3.connect(FIX / "sample.db")
    conn.execute("CREATE TABLE tools (id INTEGER PRIMARY KEY, name TEXT, ms REAL)")
    conn.executemany("INSERT INTO tools (name, ms) VALUES (?, ?)", [("img", 2.1), ("data", 1.2), ("net", 3.4)])
    conn.commit()
    conn.close()

    # UTF-8 BOM + CRLF file
    (FIX / "dirty.txt").write_bytes(b"\xef\xbb\xbfhello world\r\nsecond line\r\nthird line\r\n")

    # Log file
    log_lines = []
    for i in range(200):
        if i % 15 == 0:
            log_lines.append(f"2026-12-05T01:00:{i%60:02d} ERROR connection refused to 127.0.0.1:{8000+i}")
        elif i % 37 == 0:
            log_lines.append(f"2026-12-05T01:00:{i%60:02d} panic: index out of bounds at line {i}")
        else:
            log_lines.append(f"2026-12-05T01:00:{i%60:02d} INFO processed request #{i}")
    (FIX / "app.log").write_text("\n".join(log_lines) + "\n")

    # Dotenv
    (FIX / "sample.env").write_text("API_KEY=supersecretvalue123\nDB_URL=postgres://localhost/app\nEMPTY_VAR=\n")
    (FIX / "sample.env.example").write_text("API_KEY=\nDB_URL=\nEMPTY_VAR=\nMISSING_KEY=\n")

    # Archives
    pack_dir = FIX / "pack_src"
    pack_dir.mkdir()
    (pack_dir / "hello.txt").write_text("hello dakun archive\n" * 20)
    (pack_dir / "meta.json").write_text('{"ok":true}\n')
    with zipfile.ZipFile(FIX / "sample.zip", "w", zipfile.ZIP_DEFLATED) as zf:
        zf.write(pack_dir / "hello.txt", "hello.txt")
        zf.write(pack_dir / "meta.json", "meta.json")
    with tarfile.open(FIX / "sample.tar.gz", "w:gz") as tf:
        tf.add(pack_dir / "hello.txt", arcname="hello.txt")
    make_asar(FIX / "sample.asar")

    # Static web dir
    web_dir = FIX / "www"
    web_dir.mkdir()
    (web_dir / "index.html").write_text(
        '<!doctype html><html><head><title>Dakun Bench</title>'
        '<meta property="og:title" content="Dakun Bench">'
        '<script type="application/ld+json">{"@type":"SoftwareApplication","name":"dakun"}</script>'
        '</head><body><h1>Hello Dakun</h1><a href="/about">About</a><a href="https://example.com">Example</a></body></html>'
    )

    # Media fixture (tiny 0.5s 160x120 10fps mp4 for fast exhaustive 50x runs)
    subprocess.run(
        [binary, "media", "fixture", "video", "-o", str(FIX / "clip.mp4"), "--duration", "0.5", "--size", "160x120", "--fps", "10", "--minify"],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    subprocess.run(
        [binary, "media", "fixture", "audio", "-o", str(FIX / "tone.wav"), "--duration", "0.2", "--minify"],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass


def start_http_server(root: Path):
    handler = lambda *a, **kw: QuietHandler(*a, directory=str(root), **kw)
    httpd = socketserver.TCPServer(("127.0.0.1", 0), handler)
    port = httpd.server_address[1]
    t = threading.Thread(target=httpd.serve_forever, daemon=True)
    t.start()
    return httpd, port


def start_mock_cdp_server():
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 0))
    srv.listen(64)
    port = srv.getsockname()[1]
    stop = threading.Event()

    def handle(conn: socket.socket):
        try:
            conn.settimeout(2.0)
            req = b""
            while b"\r\n\r\n" not in req:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                req += chunk
            first = req.split(b"\r\n", 1)[0].decode("latin1")
            if "/json/list" in first:
                body = json.dumps([{
                    "id": "page-1",
                    "type": "page",
                    "title": "Dakun Mock CDP",
                    "webSocketDebuggerUrl": f"ws://127.0.0.1:{port}/devtools/page/1",
                }]).encode()
                resp = (
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    + f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode()
                    + body
                )
                conn.sendall(resp)
            elif "Upgrade: websocket" in req.decode("latin1"):
                ws_key = ""
                for line in req.decode("latin1").split("\r\n"):
                    if line.lower().startswith("sec-websocket-key:"):
                        ws_key = line.split(":", 1)[1].strip()
                accept = base64.b64encode(
                    hashlib.sha1((ws_key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
                ).decode()
                conn.sendall(
                    (
                        "HTTP/1.1 101 Switching Protocols\r\n"
                        "Upgrade: websocket\r\n"
                        "Connection: Upgrade\r\n"
                        f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                    ).encode()
                )
                # Read masked client frame
                hdr = conn.recv(2)
                if len(hdr) < 2:
                    return
                plen = hdr[1] & 0x7F
                if plen == 126:
                    plen = struct.unpack("!H", conn.recv(2))[0]
                elif plen == 127:
                    plen = struct.unpack("!Q", conn.recv(8))[0]
                _mask = conn.recv(4)
                _payload = conn.recv(plen)
                reply = json.dumps({"id": 1, "result": {"result": {"type": "number", "value": 2}}}).encode()
                frame = bytes([0x81, len(reply)]) + reply
                conn.sendall(frame)
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def loop():
        srv.settimeout(0.2)
        while not stop.is_set():
            try:
                c, _ = srv.accept()
                threading.Thread(target=handle, args=(c,), daemon=True).start()
            except socket.timeout:
                continue
            except OSError:
                break

    t = threading.Thread(target=loop, daemon=True)
    t.start()
    return srv, stop, port


def summarize(times_ms, failures):
    s = sorted(times_ms)
    n = len(s)
    mean = sum(s) / n
    var = sum((x - mean) ** 2 for x in s) / n
    def pct(p):
        idx = min(n - 1, round((p / 100.0) * (n - 1)))
        return s[idx]
    return {
        "runs": n,
        "failures": failures,
        "min_ms": round(s[0], 3),
        "p50_ms": round(pct(50), 3),
        "p95_ms": round(pct(95), 3),
        "max_ms": round(s[-1], 3),
        "mean_ms": round(mean, 3),
        "stddev_ms": round(math.sqrt(var), 3),
    }


def bench_cmd(argv, runs=RUNS, warmup=WARMUP, expect_ok=True):
    for _ in range(warmup):
        subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    times = []
    failures = 0
    for _ in range(runs):
        t0 = time.perf_counter()
        p = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        dt = (time.perf_counter() - t0) * 1000.0
        times.append(dt)
        if expect_ok and p.returncode != 0:
            failures += 1
    return summarize(times, failures)


def bench_serve(binary, web_dir, runs=RUNS, warmup=WARMUP):
    argv = [binary, "net", "serve", str(web_dir), "--port", "0"]
    def one():
        t0 = time.perf_counter()
        p = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        line = p.stdout.readline()
        dt = (time.perf_counter() - t0) * 1000.0
        p.terminate()
        try:
            p.wait(timeout=1)
        except Exception:
            p.kill()
        return dt, (b'"ready":true' in line)

    for _ in range(warmup):
        one()
    times = []
    failures = 0
    for _ in range(runs):
        dt, ok = one()
        times.append(dt)
        if not ok:
            failures += 1
    return summarize(times, failures)


def bench_sys_kill(binary, runs=RUNS, warmup=WARMUP):
    def one():
        if IS_WIN:
            victim = subprocess.Popen(
                [sys.executable, "-c", "import time; time.sleep(30)"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        else:
            victim = subprocess.Popen(["/bin/sleep", "30"])
        t0 = time.perf_counter()
        p = subprocess.run([binary, "sys", "kill", str(victim.pid), "--force", "--minify"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        dt = (time.perf_counter() - t0) * 1000.0
        try:
            victim.wait(timeout=2)
        except Exception:
            victim.kill()
        return dt, p.returncode == 0

    for _ in range(warmup):
        one()
    times = []
    failures = 0
    for _ in range(runs):
        dt, ok = one()
        times.append(dt)
        if not ok:
            failures += 1
    return summarize(times, failures)


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def bench_run_wait_then(binary, web_dir: Path, runs=RUNS, warmup=WARMUP):
    bin_abs = str(Path(binary).resolve())
    def one():
        port = pick_free_port()
        url = f"http://127.0.0.1:{port}/index.html"
        then_cmd = f'"{bin_abs}" net probe {url} --minify'
        argv = [
            binary, "run",
            "--wait", url,
            "--wait-timeout", "5",
            "--timeout", "5",
            "--then", then_cmd,
            "--minify",
            "--",
            bin_abs, "net", "serve", str(web_dir), "--port", str(port),
        ]
        t0 = time.perf_counter()
        p = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        dt = (time.perf_counter() - t0) * 1000.0
        ok = False
        if p.returncode == 0:
            try:
                data = json.loads(p.stdout.decode("utf-8", errors="replace"))
                ok = data.get("ok") is True and data.get("exit_code") == 0
            except Exception:
                ok = False
        return dt, ok

    for _ in range(warmup):
        one()
    times = []
    failures = 0
    for _ in range(runs):
        dt, ok = one()
        times.append(dt)
        if not ok:
            failures += 1
    return summarize(times, failures)


def bench_sys_kill_port(binary, runs=RUNS, warmup=WARMUP):
    listener_code = (
        "import socket, time; "
        "s = socket.socket(socket.AF_INET, socket.SOCK_STREAM); "
        "s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); "
        "s.bind(('127.0.0.1', 0)); "
        "s.listen(1); "
        "print(s.getsockname()[1], flush=True); "
        "time.sleep(30)"
    )
    def one():
        victim = subprocess.Popen(
            [sys.executable, "-c", listener_code],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        try:
            port_line = victim.stdout.readline().decode("ascii", errors="replace").strip()
            port = int(port_line)
        except Exception:
            victim.kill()
            victim.wait()
            return 0.0, False
        t0 = time.perf_counter()
        p = subprocess.run(
            [binary, "sys", "kill", f":{port}", "--force", "--minify"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        try:
            victim.wait(timeout=2)
            exited = True
        except Exception:
            victim.kill()
            victim.wait()
            exited = False
        ok = False
        if p.returncode == 0 and exited:
            try:
                data = json.loads(p.stdout.decode("utf-8", errors="replace"))
                ok = victim.pid in (data.get("killed_pids") or [])
            except Exception:
                ok = False
        return dt, ok

    for _ in range(warmup):
        one()
    times = []
    failures = 0
    for _ in range(runs):
        dt, ok = one()
        times.append(dt)
        if not ok:
            failures += 1
    return summarize(times, failures)


def bench_script_rm(binary, script_lang, script_body, runs=RUNS, warmup=WARMUP):
    save_argv = [binary, "script", "save", "bench_rm", "--lang", script_lang, "--body", script_body, "--force"]
    rm_argv = [binary, "script", "rm", "bench_rm", "--minify"]
    def one():
        subprocess.run(save_argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        t0 = time.perf_counter()
        p = subprocess.run(rm_argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        dt = (time.perf_counter() - t0) * 1000.0
        return dt, p.returncode == 0

    for _ in range(warmup):
        one()
    times = []
    failures = 0
    for _ in range(runs):
        dt, ok = one()
        times.append(dt)
        if not ok:
            failures += 1
    return summarize(times, failures)


def bench_live_screen_record(binary, out_dir: Path, runs=RUNS):
    rec_runs = max(1, min(runs, 3))
    rec_path = out_dir / "live_rec.mp4"
    times = []
    failures = 0
    for _ in range(rec_runs):
        if rec_path.exists():
            rec_path.unlink()
        t0 = time.perf_counter()
        p = subprocess.run(
            [binary, "screen", "record", "-o", str(rec_path), "--duration", "0.5", "--fps", "10", "--minify"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        times.append(dt)
        ok = False
        if p.returncode == 0 and rec_path.exists() and rec_path.stat().st_size > 0:
            probe = subprocess.run(
                [binary, "media", "probe", str(rec_path), "--minify"],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
            )
            if probe.returncode == 0:
                try:
                    info = json.loads(probe.stdout.decode("utf-8", errors="replace"))
                    vstreams = [s for s in info.get("streams", []) if s.get("type") == "video"]
                    ok = (
                        info.get("duration_sec", 0) > 0
                        and len(vstreams) >= 1
                        and vstreams[0].get("width", 0) > 0
                        and vstreams[0].get("height", 0) > 0
                    )
                except Exception:
                    ok = False
        if not ok:
            failures += 1
    return summarize(times, failures)


def main():
    setup_fixtures(BINARY)
    httpd, http_port = start_http_server(FIX / "www")
    cdp_srv, cdp_stop, cdp_port = start_mock_cdp_server()
    base_url = f"http://127.0.0.1:{http_port}/index.html"

    b = BINARY
    results = []

    def add(domain, cmd, label, argv, expect_ok=True, note=None):
        st = bench_cmd(argv, expect_ok=expect_ok)
        entry = {"domain": domain, "command": cmd, "label": label, **st}
        if note:
            entry["note"] = note
        results.append(entry)
        print(f"  [{domain:6s}] {cmd:18s} mean={st['mean_ms']:7.2f}ms  p50={st['p50_ms']:7.2f}ms  min={st['min_ms']:7.2f}ms  fail={st['failures']}", flush=True)

    # Top-level meta & power tools
    noop_cmd = [b, "--version"] if IS_WIN else ["/usr/bin/true"]
    add("meta", "--version", "dakun --version", [b, "--version"])
    add("meta", "--help", "dakun --help", [b, "--help"])
    add("meta", "list", "dakun list", [b, "list", "--minify"])
    add("top", "bench", "dakun bench", [b, "bench", "--runs", "1", "--warmup", "0", "--minify", "--", *noop_cmd])
    add("top", "run", "dakun run", [b, "run", "--timeout", "5", "--minify", "--", *noop_cmd])
    st_rwt = bench_run_wait_then(b, FIX / "www")
    results.append({"domain": "top", "command": "run --wait --then", "label": "dakun run --wait --then", **st_rwt})
    print(f"  [{'top':6s}] {'run --wait --then':18s} mean={st_rwt['mean_ms']:7.2f}ms  p50={st_rwt['p50_ms']:7.2f}ms  min={st_rwt['min_ms']:7.2f}ms  fail={st_rwt['failures']}", flush=True)
    add("top", "log", "dakun log", [b, "log", str(FIX / "app.log"), "--minify"])

    # img (8)
    add("img", "img info", "img info", [b, "img", "info", str(FIX / "a.png"), "--minify"])
    add("img", "img resize", "img resize", [b, "img", "resize", str(FIX / "a.png"), "-o", str(OUT / "resized.png"), "--max", "64", "--minify"])
    add("img", "img crop", "img crop", [b, "img", "crop", str(FIX / "a.png"), "-o", str(OUT / "cropped.png"), "--box", "10,10,64,64", "--minify"])
    add("img", "img diff", "img diff", [b, "img", "diff", str(FIX / "a.png"), str(FIX / "b.png"), "-o", str(OUT / "diff.png"), "--minify"])
    add("img", "img blank", "img blank", [b, "img", "blank", str(FIX / "blank.png"), "--minify"])
    add("img", "img grid", "img grid", [b, "img", "grid", str(FIX / "a.png"), str(FIX / "b.png"), "-o", str(OUT / "grid.png"), "--width", "64", "--minify"])
    add("img", "img annotate", "img annotate", [b, "img", "annotate", str(FIX / "a.png"), "-o", str(OUT / "ann.png"), "--box", "10,10,40,40:OK", "--point", "64,64", "--minify"])
    add("img", "img raster", "img raster", [b, "img", "raster", str(FIX / "icon.svg"), "-o", str(OUT / "icon.png"), "--size", "64", "--minify"])

    # media (7)
    add("media", "media probe", "media probe (mp4)", [b, "media", "probe", str(FIX / "clip.mp4"), "--minify"])
    add("media", "media probe (wav)", "media probe (wav)", [b, "media", "probe", str(FIX / "tone.wav"), "--minify"])
    add("media", "media frames", "media frames", [b, "media", "frames", str(FIX / "clip.mp4"), "--at", "0,0.2", "-o", str(OUT / "frames"), "--grid", str(OUT / "frames_grid.png"), "--width", "80", "--minify"])
    add("media", "media fixture", "media fixture", [b, "media", "fixture", "audio", "-o", str(OUT / "fix_audio.wav"), "--duration", "0.1", "--minify"])
    add("media", "media analyze", "media analyze", [b, "media", "analyze", str(FIX / "tone.wav"), "--minify"])
    add("media", "media trim", "media trim", [b, "media", "trim", str(FIX / "clip.mp4"), "-o", str(OUT / "trim.mp4"), "--start", "0", "--duration", "0.1", "--minify"])
    add("media", "media transcode", "media transcode", [b, "media", "transcode", str(FIX / "clip.mp4"), "-o", str(OUT / "trans.mp4"), "--width", "80", "--minify"])

    # screen (6)
    screen_focus_target = "Program Manager" if IS_WIN else ("System Events" if sys.platform == "darwin" else "xeyes")
    screen_move_target = "__dakun_nonexistent_app__"
    add("screen", "screen displays", "screen displays", [b, "screen", "displays", "--minify"])
    add("screen", "screen windows", "screen windows", [b, "screen", "windows", "--minify"])
    add("screen", "screen focus", "screen focus", [b, "screen", "focus", screen_focus_target, "--minify"])
    add("screen", "screen move (missing)", "screen move (missing)", [b, "screen", "move", screen_move_target, "--box", "0,0,100,100", "--minify"], expect_ok=False, note="error-path benchmark (nonexistent target)")
    add("screen", "screen capture", "screen capture", [b, "screen", "capture", "-o", str(OUT / "cap.png"), "--box", "0,0,64,64", "--minify"])
    add("screen", "screen record", "screen record (help)", [b, "screen", "record", "--help"], note="safe non-recording dispatch check")
    if INCLUDE_LIVE_SCREEN:
        st_rec = bench_live_screen_record(b, OUT)
        results.append({"domain": "screen", "command": "screen record (live)", "label": "screen record (live 0.5s + probe)", **st_rec})
        print(f"  [{'screen':6s}] {'screen record live':18s} mean={st_rec['mean_ms']:7.2f}ms  p50={st_rec['p50_ms']:7.2f}ms  min={st_rec['min_ms']:7.2f}ms  fail={st_rec['failures']}", flush=True)

    # data (6)
    add("data", "data json", "data json", [b, "data", "json", ".items | length", str(FIX / "a.json"), "--minify"])
    add("data", "data diff", "data diff", [b, "data", "diff", str(FIX / "a.json"), str(FIX / "b.json"), "--minify"])
    add("data", "data convert", "data convert", [b, "data", "convert", str(FIX / "sample.yaml"), "--to", "json", "--minify"])
    add("data", "data sqlite", "data sqlite", [b, "data", "sqlite", str(FIX / "sample.db"), "SELECT * FROM tools;", "--minify"])
    add("data", "data utf8", "data utf8", [b, "data", "utf8", str(FIX / "dirty.txt"), "-o", str(OUT / "clean.txt"), "--fix", "--minify"])
    add("data", "data calc", "data calc", [b, "data", "calc", "(1024 * 768) / 1000 + sqrt(144)", "--minify"])

    # sys (8)
    add("sys", "sys ports", "sys ports", [b, "sys", "ports", "--minify"])
    add("sys", "sys free-port", "sys free-port", [b, "sys", "free-port", "--minify"])
    add("sys", "sys ps", "sys ps", [b, "sys", "ps", "--limit", "20", "--minify"])
    st_kill = bench_sys_kill(b)
    results.append({"domain": "sys", "command": "sys kill", "label": "sys kill (pid)", **st_kill})
    print(f"  [{'sys':6s}] {'sys kill':18s} mean={st_kill['mean_ms']:7.2f}ms  p50={st_kill['p50_ms']:7.2f}ms  min={st_kill['min_ms']:7.2f}ms  fail={st_kill['failures']}", flush=True)
    st_kill_port = bench_sys_kill_port(b)
    results.append({"domain": "sys", "command": "sys kill :port", "label": "sys kill (:port)", **st_kill_port})
    print(f"  [{'sys':6s}] {'sys kill :port':18s} mean={st_kill_port['mean_ms']:7.2f}ms  p50={st_kill_port['p50_ms']:7.2f}ms  min={st_kill_port['min_ms']:7.2f}ms  fail={st_kill_port['failures']}", flush=True)
    add("sys", "sys du", "sys du", [b, "sys", "du", str(FIX), "--minify"])
    add("sys", "sys info", "sys info", [b, "sys", "info", "--minify"])
    if IS_WIN:
        settings_args = [r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "ProductName"]
    elif sys.platform == "darwin":
        settings_args = ["NSGlobalDomain", "AppleLanguages"]
    else:
        settings_args = ["org.gnome.desktop.a11y", "always-show-universal-access-status"]
    add("sys", "sys settings", "sys settings", [b, "sys", "settings", *settings_args, "--minify"])
    add("sys", "sys doctor", "sys doctor", [b, "sys", "doctor", "--minify"])

    # net (6)
    add("net", "net fetch", "net fetch", [b, "net", "fetch", base_url, "--json", "--minify"])
    add("net", "net probe", "net probe", [b, "net", "probe", base_url, "--minify"])
    add("net", "net extract", "net extract", [b, "net", "extract", base_url, "--minify"])
    st_serve = bench_serve(b, FIX / "www")
    results.append({"domain": "net", "command": "net serve", "label": "net serve (to ready)", **st_serve})
    print(f"  [{'net':6s}] {'net serve':18s} mean={st_serve['mean_ms']:7.2f}ms  p50={st_serve['p50_ms']:7.2f}ms  min={st_serve['min_ms']:7.2f}ms  fail={st_serve['failures']}", flush=True)
    add("net", "net wait", "net wait", [b, "net", "wait", f"127.0.0.1:{http_port}", "--timeout", "5", "--minify"])
    add("net", "net cdp", "net cdp eval", [b, "net", "cdp", "eval", "1+1", "--port", str(cdp_port), "--minify"])

    # bin (7)
    add("bin", "bin list", "bin list", [b, "bin", "list", str(FIX / "sample.zip"), "--minify"])
    add("bin", "bin unpack", "bin unpack", [b, "bin", "unpack", str(FIX / "sample.zip"), "-o", str(OUT / "unzipped"), "--minify"])
    add("bin", "bin pack", "bin pack", [b, "bin", "pack", str(FIX / "pack_src"), "-o", str(OUT / "packed.zip"), "--minify"])
    add("bin", "bin info", "bin info", [b, "bin", "info", b, "--minify"])
    add("bin", "bin strings", "bin strings", [b, "bin", "strings", str(FIX / "sample.asar"), "--min", "5", "--limit", "50", "--json", "--minify"])
    add("bin", "bin hash", "bin hash", [b, "bin", "hash", str(FIX / "a.png"), "--minify"])
    sign_target = r"C:\Windows\System32\notepad.exe" if IS_WIN else "/bin/ls"
    add("bin", "bin sign", "bin sign", [b, "bin", "sign", sign_target, "--minify"])

    # script (5)
    os.environ["DAKUN_SCRIPTS_DIR"] = str(SCRATCH / "bench_scripts")
    script_lang, script_body = ("cmd", '@echo {"ok":true}') if IS_WIN else ("sh", 'echo \'{"ok":true}\'')
    subprocess.run([b, "script", "save", "bench", "--lang", script_lang, "--body", script_body, "--force"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    add("script", "script save", "script save", [b, "script", "save", "bench_save", "--lang", script_lang, "--body", script_body, "--force", "--minify"])
    add("script", "script list", "script list", [b, "script", "list", "--minify"])
    add("script", "script show", "script show", [b, "script", "show", "bench", "--minify"])
    add("script", "script run", "script run", [b, "script", "run", "bench", "--minify"])
    st_rm = bench_script_rm(b, script_lang, script_body)
    results.append({"domain": "script", "command": "script rm", "label": "script rm", **st_rm})
    print(f"  [{'script':6s}] {'script rm':18s} mean={st_rm['mean_ms']:7.2f}ms  p50={st_rm['p50_ms']:7.2f}ms  min={st_rm['min_ms']:7.2f}ms  fail={st_rm['failures']}", flush=True)

    # env (6)
    add("env", "env list", "env list", [b, "env", "list", "--minify"])
    add("env", "env which", "env which", [b, "env", "which", "git", "--minify"])
    add("env", "env ensure", "env ensure", [b, "env", "ensure", "git", "--minify"])
    add("env", "env dotenv", "env dotenv", [b, "env", "dotenv", str(FIX / "sample.env"), "--example", str(FIX / "sample.env.example"), "--minify"])
    add("env", "env path", "env path", [b, "env", "path", "--json", "--minify"])
    add("env", "env doctor", "env doctor", [b, "env", "doctor", "--minify"])

    httpd.shutdown()
    cdp_stop.set()
    cdp_srv.close()

    binary_size = os.path.getsize(b)
    payload = {
        "binary": b,
        "size_bytes": binary_size,
        "runs_per_command": RUNS,
        "command_count": len(results),
        "results": results,
    }
    OUT_JSON.write_text(json.dumps(payload, indent=2))
    print(f"\nSaved {len(results)} command benchmarks ({RUNS} runs each) to {OUT_JSON} (binary={binary_size} bytes)")


if __name__ == "__main__":
    main()
