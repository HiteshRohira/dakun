//! High-impact agent execution tools:
//! - `dakun bench`: Built-in command benchmarker (warmup + N runs -> min/p50/p95/p99/mean/stddev)
//! - `dakun run`: Managed start-wait-test-teardown runner with hard timeout & port cleanup
//! - `dakun log`: Smart log error/panic extractor & deduplicator with line numbers and counts

use crate::cli::{Args, print_json, read_input_string};
use crate::json::Value;
use crate::net;
use crate::sys;
#[cfg(not(any(unix, target_os = "windows")))]
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// --- 1. dakun bench ---

pub fn cmd_bench(raw: &[String]) -> Result<(), String> {
    if raw.is_empty() || matches!(raw[0].as_str(), "help" | "--help" | "-h") {
        crate::cli::write_stdout_line(
            "dakun bench [--runs 5] [--warmup 1] [--minify] -- <command...>
  Benchmark any command natively and return min/p50/p95/p99/mean/stddev ms as JSON",
        );
        return Ok(());
    }

    let (opt_slice, cmd_slice) = split_command_args(raw);
    let args = Args::parse(opt_slice);
    if cmd_slice.is_empty() {
        return Err("missing command to benchmark (e.g. dakun bench --runs 5 -- echo hi)".to_string());
    }

    let runs = args.opt_usize("runs", 5)?.max(1);
    let warmup = args.opt_usize("warmup", 1)?;

    for _ in 0..warmup {
        let _ = run_one_cmd(cmd_slice);
    }

    let mut times_ms = Vec::with_capacity(runs);
    let mut failures = 0u64;
    let mut last_code = 0i32;

    for _ in 0..runs {
        let t0 = Instant::now();
        let code = run_one_cmd(cmd_slice)?;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        times_ms.push(ms);
        last_code = code;
        if code != 0 {
            failures += 1;
        }
    }

    crate::cli::sort_by(&mut times_ms, |a, b| a.total_cmp(b));
    let n = times_ms.len() as f64;
    let mean = times_ms.iter().sum::<f64>() / n;
    let var = times_ms.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n;
    let pct = |p: f64| -> f64 {
        let idx = ((p / 100.0) * (times_ms.len().saturating_sub(1)) as f64).round() as usize;
        times_ms[idx.min(times_ms.len() - 1)]
    };
    let r2 = |v: f64| (v * 100.0).round() / 100.0;

    print_json(
        &Value::obj(vec![
            ("command", Value::str_val(cmd_slice.join(" "))),
            ("runs", Value::uint(runs as u64)),
            ("warmup", Value::uint(warmup as u64)),
            ("failures", Value::uint(failures)),
            ("last_exit_code", Value::int(last_code as i64)),
            ("min_ms", Value::num(r2(times_ms[0]))),
            ("p50_ms", Value::num(r2(pct(50.0)))),
            ("p95_ms", Value::num(r2(pct(95.0)))),
            ("p99_ms", Value::num(r2(pct(99.0)))),
            ("max_ms", Value::num(r2(*times_ms.last().unwrap()))),
            ("mean_ms", Value::num(r2(mean))),
            ("stddev_ms", Value::num(r2(var.sqrt()))),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn split_command_args(raw: &[String]) -> (&[String], &[String]) {
    if let Some(pos) = raw.iter().position(|a| a == "--") {
        return (&raw[..pos], &raw[pos + 1..]);
    }
    // Otherwise split at first positional that is not a flag or flag value
    let mut i = 0;
    while i < raw.len() {
        let a = raw[i].as_str();
        if a.starts_with("--") {
            if a.contains('=') || matches!(a, "--minify" | "--pretty" | "--json" | "--quiet") {
                i += 1;
            } else {
                i += 2;
            }
        } else if a.starts_with('-') && a.len() == 2 {
            i += 2;
        } else {
            return (&raw[..i], &raw[i..]);
        }
    }
    (raw, &[])
}

fn run_one_cmd(cmd_slice: &[String]) -> Result<i32, String> {
    #[cfg(unix)]
    {
        let child = if cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
            crate::cli::UnixChild::spawn("/bin/sh", &["-c", &cmd_slice[0]], false)?
        } else {
            let refs: Vec<&str> = cmd_slice[1..].iter().map(|s| s.as_str()).collect();
            crate::cli::UnixChild::spawn(&cmd_slice[0], &refs, false)?
        };
        Ok(child.wait())
    }
    #[cfg(target_os = "windows")]
    {
        let mut child = if cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
            crate::winapi::WinChild::spawn_shell(&cmd_slice[0], false)?
        } else {
            let refs: Vec<&str> = cmd_slice[1..].iter().map(|s| s.as_str()).collect();
            crate::winapi::WinChild::spawn(&cmd_slice[0], &refs, false)?
        };
        Ok(child.wait())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let status = if cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
            spawn_shell(&cmd_slice[0])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
        } else {
            Command::new(&cmd_slice[0])
                .args(&cmd_slice[1..])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
        }
        .map_err(|e| format!("failed running '{}': {e}", cmd_slice[0]))?;
        Ok(status.code().unwrap_or(-1))
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
fn spawn_shell(cmdline: &str) -> Command {
    let mut c = Command::new("cmd.exe");
    c.args(["/C", cmdline]);
    c
}

// --- 2. dakun run (managed server + readiness wait + test + guaranteed teardown & hard timeout) ---

pub fn cmd_run(raw: &[String]) -> Result<(), String> {
    if raw.is_empty() || matches!(raw[0].as_str(), "help" | "--help" | "-h") {
        crate::cli::write_stdout_line(
            "dakun run [options] -- <command...>
  Run a command with a hard timeout OR manage a server lifecycle cleanly:
  --timeout <sec>       Hard timeout in seconds (default 60); kills process on expiry
  --kill-port <port>    Kill any stale listener on this port before starting
  --wait <url|port>     Start <command> in background, wait until URL/port is ready
  --wait-timeout <sec>  Max seconds to wait for readiness (default 30)
  --then <shell_cmd>    Command to execute once --wait target is ready (tears down server after)",
        );
        return Ok(());
    }

    let (opt_slice, cmd_slice) = split_command_args(raw);
    let args = Args::parse(opt_slice);
    if cmd_slice.is_empty() {
        return Err("missing command after --".to_string());
    }

    let timeout_sec = args.opt_u32("timeout", 60)? as u64;
    let wait_timeout_sec = args.opt_u32("wait-timeout", 30)? as u64;

    if let Some(kp) = args.opt("kill-port") {
        let port: u16 = kp
            .trim_start_matches(':')
            .parse()
            .map_err(|_| format!("invalid --kill-port '{kp}'"))?;
        let _ = sys::kill_by_port(port, true);
    }

    let t0 = Instant::now();

    // Mode A: Managed background server + readiness poll + --then test command + teardown
    if let Some(wait_target) = args.opt("wait") {
        #[cfg(unix)]
        let _sig_guard = SignalGuard::install();
        let mut server = start_child(cmd_slice, true, None, true)?;
        #[cfg(unix)]
        let srv_pid = server.pid as u32;
        #[cfg(target_os = "windows")]
        let srv_pid = server.pid;
        #[cfg(not(any(unix, target_os = "windows")))]
        let srv_pid = server.id();
        let ready_res = wait_until_ready_or_exit(wait_target, wait_timeout_sec, &mut server);
        if let Err(e) = ready_res {
            kill_child(&mut server);
            return Err(e);
        }
        let ready_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;

        let then_result = if let Some(then_cmd) = args.opt("then") {
            #[cfg(unix)]
            let child = crate::cli::UnixChild::spawn_pgrp("/bin/sh", &["-c", then_cmd], true)?;
            #[cfg(target_os = "windows")]
            let child = crate::winapi::WinChild::spawn_shell(then_cmd, true)?;
            #[cfg(not(any(unix, target_os = "windows")))]
            let child = {
                let mut tc = spawn_shell(then_cmd);
                tc.stdout(Stdio::piped()).stderr(Stdio::piped());
                tc.spawn().map_err(|e| format!("failed spawning --then: {e}"))?
            };
            #[cfg(unix)]
            let (code, timed_out, stdout, stderr) =
                wait_with_timeout_unix(child, timeout_sec, Some(&mut server))?;
            #[cfg(not(unix))]
            let (code, timed_out, stdout, stderr) = wait_with_timeout(child, timeout_sec)?;
            Some((code, timed_out, stdout, stderr))
        } else {
            None
        };

        // Guaranteed server teardown
        kill_child(&mut server);

        if let Some((code, timed_out, stdout, stderr)) = then_result {
            let failed = timed_out || code != 0;
            let mut pairs = vec![
                ("ok", Value::Bool(!failed)),
                ("server_pid", Value::uint(srv_pid as u64)),
                ("ready_ms", Value::num(ready_ms)),
                ("exit_code", Value::int(code as i64)),
                ("timed_out", Value::Bool(timed_out)),
                ("total_ms", Value::num((t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0)),
                ("stdout", Value::String(trim_output(&stdout, 6000))),
                ("stderr", Value::String(trim_output(&stderr, 4000))),
            ];
            if failed {
                pairs.push(("error", Value::String(run_err_msg("--then command", timed_out, timeout_sec, code))));
            }
            print_json(&Value::obj(pairs), !args.has("minify"));
            if failed {
                return Err(crate::cli::REPORTED);
            }
        } else {
            print_json(
                &Value::obj(vec![
                    ("ok", Value::Bool(true)),
                    ("ready", Value::Bool(true)),
                    ("target", Value::str_val(wait_target)),
                    ("ready_ms", Value::num(ready_ms)),
                    ("server_torn_down", Value::Bool(true)),
                ]),
                !args.has("minify"),
            );
        }
        return Ok(());
    }

    // Mode B: Simple command with guaranteed hard timeout
    let outcome = run_with_timeout(cmd_slice, timeout_sec, None, &[], true)?;
    print_run_outcome(None, &outcome, timeout_sec, None, !args.has("minify"))
}

pub struct RunOutcome {
    pub exit_code: i32,
    pub timed_out: bool,
    pub elapsed_ms: f64,
    pub stdout: String,
    pub stderr: String,
}

#[inline(never)]
fn run_err_msg(prefix: &str, timed_out: bool, timeout_sec: u64, code: i32) -> String {
    let mut s = String::from(prefix);
    if timed_out {
        s.push_str(" timed out after ");
        s.push_str(&timeout_sec.to_string());
        s.push('s');
    } else {
        s.push_str(" exited with code ");
        s.push_str(&code.to_string());
    }
    s
}

#[inline(never)]
pub fn print_run_outcome(
    script_name: Option<&str>,
    outcome: &RunOutcome,
    timeout_sec: u64,
    result: Option<Value>,
    pretty: bool,
) -> Result<(), String> {
    let failed = outcome.timed_out || outcome.exit_code != 0;
    let mut pairs = Vec::with_capacity(9);
    pairs.push(("ok", Value::Bool(!failed)));
    if let Some(name) = script_name {
        pairs.push(("script", Value::str_val(name)));
    }
    pairs.push(("exit_code", Value::int(outcome.exit_code as i64)));
    pairs.push(("timed_out", Value::Bool(outcome.timed_out)));
    pairs.push(("elapsed_ms", Value::num(outcome.elapsed_ms)));
    pairs.push(("stdout", Value::String(trim_output(&outcome.stdout, 6000))));
    pairs.push(("stderr", Value::String(trim_output(&outcome.stderr, 4000))));
    if let Some(res) = result {
        pairs.push(("result", res));
    }
    if failed {
        let mut who = String::new();
        if let Some(n) = script_name {
            who.push_str("script '");
            who.push_str(n);
            who.push('\'');
        } else {
            who.push_str("command");
        }
        pairs.push((
            "error",
            Value::String(run_err_msg(&who, outcome.timed_out, timeout_sec, outcome.exit_code)),
        ));
    }
    print_json(&Value::obj(pairs), pretty);
    if failed { Err(crate::cli::REPORTED) } else { Ok(()) }
}

/// Shared execution helper for `dakun run` and `dakun script run`.
/// Spawns via `start_child`, enforces hard timeout with process-tree teardown, and captures stdio.
#[inline(never)]
pub fn run_with_timeout(
    cmd_slice: &[String],
    timeout_sec: u64,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    allow_shell: bool,
) -> Result<RunOutcome, String> {
    #[cfg(unix)]
    let _sig_guard = SignalGuard::install();
    #[cfg(unix)]
    let orig_cwd = if let Some(dir) = cwd {
        let prev = std::env::current_dir().ok();
        std::env::set_current_dir(dir).map_err(|_| "cannot set cwd".to_string())?;
        prev
    } else {
        None
    };
    #[cfg(not(unix))]
    if let Some(dir) = cwd {
        if !std::path::Path::new(dir).is_dir() {
            return Err("cannot set cwd".to_string());
        }
    }

    let mut prev_env: Vec<(&str, Option<String>)> = Vec::with_capacity(extra_env.len());
    for (k, v) in extra_env {
        prev_env.push((k.as_str(), crate::cli::env_var(k)));
        set_env_var(k, Some(v));
    }

    let t0 = Instant::now();
    let child_res = start_child(cmd_slice, false, cwd, allow_shell);

    #[cfg(unix)]
    if let Some(prev) = orig_cwd {
        let _ = std::env::set_current_dir(&prev);
    }
    while let Some((k, prev)) = prev_env.pop() {
        set_env_var(k, prev.as_deref());
    }

    let child = child_res?;
    #[cfg(unix)]
    let (exit_code, timed_out, stdout, stderr) = wait_with_timeout_unix(child, timeout_sec, None)?;
    #[cfg(not(unix))]
    let (exit_code, timed_out, stdout, stderr) = wait_with_timeout(child, timeout_sec)?;
    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
    Ok(RunOutcome {
        exit_code,
        timed_out,
        elapsed_ms,
        stdout,
        stderr,
    })
}

fn set_env_var(k: &str, v: Option<&str>) {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn setenv(name: *const std::ffi::c_char, val: *const std::ffi::c_char, overwrite: i32) -> i32;
            fn unsetenv(name: *const std::ffi::c_char) -> i32;
        }
        if let Ok(ck) = std::ffi::CString::new(k) {
            match v {
                Some(val) => {
                    if let Ok(cv) = std::ffi::CString::new(val) {
                        unsafe { setenv(ck.as_ptr(), cv.as_ptr(), 1) };
                    }
                }
                None => {
                    unsafe { unsetenv(ck.as_ptr()) };
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    crate::winapi::set_env_var(k, v);
    #[cfg(not(any(unix, target_os = "windows")))]
    unsafe {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }
}

#[cfg(unix)]
fn start_child(
    cmd_slice: &[String],
    silence_stdio: bool,
    _cwd: Option<&str>,
    allow_shell: bool,
) -> Result<crate::cli::UnixChild, String> {
    if allow_shell && cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
        crate::cli::UnixChild::spawn_pgrp("/bin/sh", &["-c", &cmd_slice[0]], !silence_stdio)
    } else {
        let refs: Vec<&str> = cmd_slice[1..].iter().map(|s| s.as_str()).collect();
        crate::cli::UnixChild::spawn_pgrp(&cmd_slice[0], &refs, !silence_stdio)
    }
}

#[cfg(target_os = "windows")]
fn start_child(
    cmd_slice: &[String],
    silence_stdio: bool,
    cwd: Option<&str>,
    allow_shell: bool,
) -> Result<crate::winapi::WinChild, String> {
    if allow_shell && cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
        crate::winapi::WinChild::spawn_shell_in_dir(&cmd_slice[0], !silence_stdio, cwd)
    } else {
        let refs: Vec<&str> = cmd_slice[1..].iter().map(|s| s.as_str()).collect();
        crate::winapi::WinChild::spawn_in_dir(&cmd_slice[0], &refs, !silence_stdio, cwd)
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
fn start_child(
    cmd_slice: &[String],
    silence_stdio: bool,
    cwd: Option<&str>,
    allow_shell: bool,
) -> Result<Child, String> {
    let mut cmd = if allow_shell && cmd_slice.len() == 1 && cmd_slice[0].contains(' ') {
        spawn_shell(&cmd_slice[0])
    } else {
        let mut c = Command::new(&cmd_slice[0]);
        c.args(&cmd_slice[1..]);
        c
    };
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if silence_stdio {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    } else {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    cmd.spawn()
        .map_err(|e| format!("failed spawning '{}': {e}", cmd_slice[0]))
}

#[cfg(unix)]
static CAUGHT_SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn record_signal(sig: i32) {
    CAUGHT_SIGNAL.store(sig, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
struct SignalGuard {
    prev: [(i32, usize); 3],
}

#[cfg(unix)]
impl SignalGuard {
    fn install() -> Self {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        CAUGHT_SIGNAL.store(0, std::sync::atomic::Ordering::SeqCst);
        let h = record_signal as *const () as usize;
        let mut prev = [(1, 0), (2, 0), (15, 0)]; // SIGHUP, SIGINT, SIGTERM
        for slot in &mut prev {
            slot.1 = unsafe { signal(slot.0, h) };
        }
        Self { prev }
    }
}

#[cfg(unix)]
impl Drop for SignalGuard {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        for &(sig, old) in &self.prev {
            if old != usize::MAX {
                unsafe { signal(sig, old) };
            }
        }
    }
}

#[cfg(unix)]
fn caught_signal() -> i32 {
    CAUGHT_SIGNAL.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(unix)]
fn wait_until_ready_or_exit(target: &str, timeout_sec: u64, server: &mut crate::cli::UnixChild) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut sleep_ms = 20u64;
    loop {
        let sig = caught_signal();
        if sig != 0 {
            terminate_on_signal(sig, server, None);
        }
        if let Some(code) = server.try_wait() {
            return Err(format!(
                "server exited prematurely (code {code}) before '{target}' became ready"
            ));
        }
        if net::probe_ready_once(target) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out after {timeout_sec}s waiting for '{target}'"));
        }
        crate::cli::sleep_ms(sleep_ms);
        sleep_ms = (sleep_ms * 2).min(150);
    }
}

#[cfg(target_os = "windows")]
fn wait_until_ready_or_exit(target: &str, timeout_sec: u64, server: &mut crate::winapi::WinChild) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut sleep_ms = 20u64;
    loop {
        if let Some(code) = server.try_wait() {
            return Err(format!(
                "server exited prematurely (code {code}) before '{target}' became ready"
            ));
        }
        if net::probe_ready_once(target) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out after {timeout_sec}s waiting for '{target}'"));
        }
        crate::cli::sleep_ms(sleep_ms);
        sleep_ms = (sleep_ms * 2).min(150);
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
fn wait_until_ready_or_exit(target: &str, timeout_sec: u64, server: &mut Child) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut sleep_ms = 20u64;
    loop {
        if let Ok(Some(status)) = server.try_wait() {
            return Err(format!(
                "server exited prematurely (code {}) before '{target}' became ready",
                status.code().unwrap_or(-1)
            ));
        }
        if net::probe_ready_once(target) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out after {timeout_sec}s waiting for '{target}'"));
        }
        crate::cli::sleep_ms(sleep_ms);
        sleep_ms = (sleep_ms * 2).min(150);
    }
}

#[cfg(unix)]
fn wait_with_timeout_unix(
    mut child: crate::cli::UnixChild,
    timeout_sec: u64,
    extra_server: Option<&mut crate::cli::UnixChild>,
) -> Result<(i32, bool, String, String), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut out_bytes = Vec::new();
    let mut err_bytes = Vec::new();

    loop {
        let sig = caught_signal();
        if sig != 0 {
            terminate_on_signal(sig, &mut child, extra_server);
        }
        if child.stdout_fd >= 0 || child.stderr_fd >= 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            let wait_ms = rem.as_millis().min(20) as i32;
            crate::cli::unix_drain_pipes(&mut child.stdout_fd, &mut child.stderr_fd, wait_ms, &mut out_bytes, &mut err_bytes);
        }
        let sig = caught_signal();
        if sig != 0 {
            terminate_on_signal(sig, &mut child, extra_server);
        }

        if let Some(code) = child.try_wait() {
            while child.stdout_fd >= 0 || child.stderr_fd >= 0 {
                crate::cli::unix_drain_pipes(&mut child.stdout_fd, &mut child.stderr_fd, 0, &mut out_bytes, &mut err_bytes);
                if child.stdout_fd >= 0 || child.stderr_fd >= 0 {
                    child.close_pipes();
                }
            }
            return Ok((
                code,
                false,
                String::from_utf8_lossy(&out_bytes).into_owned(),
                String::from_utf8_lossy(&err_bytes).into_owned(),
            ));
        }
        if Instant::now() >= deadline {
            kill_child(&mut child);
            return Ok((
                -1,
                true,
                String::from_utf8_lossy(&out_bytes).into_owned(),
                String::from_utf8_lossy(&err_bytes).into_owned(),
            ));
        }
        if child.stdout_fd < 0 && child.stderr_fd < 0 {
            crate::cli::sleep_ms(1);
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn clamp_timeout_ms(timeout_sec: u64) -> u32 {
    // WaitForSingleObject treats u32::MAX (0xFFFF_FFFF) as INFINITE; clamp to u32::MAX - 1.
    (timeout_sec.max(1).saturating_mul(1000)).min((u32::MAX - 1) as u64) as u32
}

#[cfg(target_os = "windows")]
fn wait_with_timeout(child: crate::winapi::WinChild, timeout_sec: u64) -> Result<(i32, bool, String, String), String> {
    let ms = clamp_timeout_ms(timeout_sec);
    let (code, timed_out, out_bytes, err_bytes) = child.capture_output(Some(ms));
    Ok((
        code,
        timed_out,
        String::from_utf8_lossy(&out_bytes).into_owned(),
        String::from_utf8_lossy(&err_bytes).into_owned(),
    ))
}

#[cfg(not(any(unix, target_os = "windows")))]
fn wait_with_timeout(mut child: Child, timeout_sec: u64) -> Result<(i32, bool, String, String), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.max(1));
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut p) = out_pipe {
            let _ = std::io::Read::read_to_string(p, &mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut p) = err_pipe {
            let _ = std::io::Read::read_to_string(p, &mut buf);
        }
        buf
    });

    let mut timed_out = false;
    let mut poll_ms = 1u64;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_child(&mut child);
                    break -1;
                }
                crate::cli::sleep_ms(poll_ms);
                poll_ms = (poll_ms * 2).min(20);
            }
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok((code, timed_out, stdout, stderr))
}

#[cfg(unix)]
fn collect_descendants(root_pid: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut queue = vec![root_pid];
    let mut idx = 0;

    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn proc_listchildpids(ppid: i32, buffer: *mut std::ffi::c_void, buffersize: i32) -> i32;
        }
        let mut buf = vec![0i32; 4096];
        while idx < queue.len() {
            let p = queue[idx];
            idx += 1;
            let n = unsafe { proc_listchildpids(p, buf.as_mut_ptr().cast(), (buf.len() * 4) as i32) };
            for &c in &buf[..(n.max(0) as usize).min(buf.len())] {
                if c > 0 && c != root_pid && !out.contains(&c) {
                    out.push(c);
                    queue.push(c);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let mut pairs: Vec<(i32, i32)> = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/proc") {
            for ent in rd.flatten() {
                let Ok(pid) = ent.file_name().to_string_lossy().parse::<i32>() else {
                    continue;
                };
                let Ok(stat) = std::fs::read_to_string(ent.path().join("stat")) else {
                    continue;
                };
                let Some(rp) = stat.rfind(')') else {
                    continue;
                };
                let mut it = stat[rp + 1..].split_ascii_whitespace();
                let _state = it.next();
                if let Some(Ok(ppid)) = it.next().map(|s| s.parse::<i32>()) {
                    pairs.push((pid, ppid));
                }
            }
        }
        while idx < queue.len() {
            let p = queue[idx];
            idx += 1;
            for &(pid, ppid) in &pairs {
                if ppid == p && pid != root_pid && !out.contains(&pid) {
                    out.push(pid);
                    queue.push(pid);
                }
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        if let Ok((_, stdout, _)) = crate::cli::run_cmd_capture("ps", &["-axo", "pid=,ppid="]) {
            let pairs: Vec<(i32, i32)> = stdout
                .lines()
                .filter_map(|l| {
                    let mut it = l.split_ascii_whitespace();
                    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
                })
                .collect();
            while idx < queue.len() {
                let p = queue[idx];
                idx += 1;
                for &(pid, ppid) in &pairs {
                    if ppid == p && pid != root_pid && !out.contains(&pid) {
                        out.push(pid);
                        queue.push(pid);
                    }
                }
            }
        }
    }

    out
}

#[cfg(unix)]
fn signal_tree(child: &crate::cli::UnixChild, descendants: &[i32], sig: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
        fn getpgid(pid: i32) -> i32;
    }
    if child.in_pgrp {
        unsafe { kill(-child.pid, sig) };
    }
    unsafe { kill(child.pid, sig) };
    for &dpid in descendants.iter().rev() {
        if unsafe { getpgid(dpid) } == dpid {
            unsafe { kill(-dpid, sig) };
        }
        unsafe { kill(dpid, sig) };
    }
}

#[cfg(unix)]
fn terminate_on_signal(
    sig: i32,
    child: &mut crate::cli::UnixChild,
    extra_server: Option<&mut crate::cli::UnixChild>,
) -> ! {
    unsafe extern "C" {
        fn _exit(code: i32) -> !;
    }
    let desc = collect_descendants(child.pid);
    signal_tree(child, &desc, sig);
    let mut reaped = false;
    for _ in 0..20 {
        if child.try_wait().is_some() {
            reaped = true;
            break;
        }
        crate::cli::sleep_ms(5);
    }
    let more = if reaped { Vec::new() } else { collect_descendants(child.pid) };
    signal_tree(child, &desc, 9);
    if !more.is_empty() {
        signal_tree(child, &more, 9);
    }
    child.close_pipes();
    if !reaped {
        let _ = child.wait();
    }
    if let Some(srv) = extra_server {
        kill_child(srv);
    }
    unsafe { _exit(128 + sig) }
}

#[cfg(unix)]
fn kill_child(child: &mut crate::cli::UnixChild) {
    // Snapshot descendants BEFORE killing child.pid so detached children (setsid/setpgid)
    // are captured before they are reparented to PID 1.
    let desc = collect_descendants(child.pid);
    signal_tree(child, &desc, 9);
    child.close_pipes();
    let _ = child.wait();
}

#[cfg(target_os = "windows")]
fn kill_child(child: &mut crate::winapi::WinChild) {
    crate::winapi::kill_process_tree(child.pid);
    child.terminate();
    child.close_pipes();
    let _ = child.wait();
}

#[cfg(not(any(unix, target_os = "windows")))]
fn kill_child(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

pub fn trim_output(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        s.to_string()
    } else {
        let mut start = s.len().saturating_sub(max_chars);
        while start < s.len() && !s.is_char_boundary(start) {
            start += 1;
        }
        format!("...[truncated]...\n{}", &s[start..])
    }
}

// --- 3. dakun log (Smart Error / Panic Extractor & Deduplicator) ---

pub fn cmd_log(args: &Args) -> Result<(), String> {
    if args.has("help") || args.pos(0) == Some("help") {
        crate::cli::write_stdout_line(
            "dakun log [file] [--match text] [--context 2] [--limit 30]
  Extract and deduplicate errors, panics, failures, and warnings from noisy logs into compact JSON",
        );
        return Ok(());
    }

    let file = args.pos(0);
    let context = args.opt_usize("context", 1)?;
    let limit = args.opt_usize("limit", 30)?;
    let custom_match = args.opt("match").map(|s| s.to_ascii_lowercase());
    let include_warnings = args.has("all");

    let text = read_input_string(file)?;
    let lines: Vec<&str> = text.lines().collect();

    // List of (normalized signature, count, first_line, last_line, sample_block)
    let mut groups: Vec<(String, u64, usize, usize, Vec<String>)> = Vec::new();
    let mut total_matches = 0u64;

    for (idx, &line) in lines.iter().enumerate() {
        let lc = line.to_ascii_lowercase();
        let matched = if let Some(ref m) = custom_match {
            lc.contains(m)
        } else {
            is_error_line(&lc, include_warnings)
        };
        if !matched {
            continue;
        }
        total_matches += 1;
        let sig = normalize_log_signature(line);
        if let Some(entry) = groups.iter_mut().find(|g| g.0 == sig) {
            entry.1 += 1;
            entry.3 = idx + 1;
        } else {
            let start = idx.saturating_sub(context);
            let end = (idx + context + 1).min(lines.len());
            let snippet: Vec<String> = lines[start..end].iter().map(|s| s.to_string()).collect();
            groups.push((sig, 1, idx + 1, idx + 1, snippet));
        }
    }

    let mut ranked = groups;
    crate::cli::sort_by(&mut ranked, |a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    ranked.truncate(limit);

    let items: Vec<Value> = ranked
        .into_iter()
        .map(|(sig, cnt, first, last, snip)| {
            Value::obj(vec![
                ("count", Value::uint(cnt)),
                ("first_line", Value::uint(first as u64)),
                ("last_line", Value::uint(last as u64)),
                ("signature", Value::str_val(sig)),
                ("sample", Value::Array(snip.into_iter().map(Value::String).collect())),
            ])
        })
        .collect();

    print_json(
        &Value::obj(vec![
            ("source", Value::str_val(file.unwrap_or("stdin"))),
            ("total_lines", Value::uint(lines.len() as u64)),
            ("matched_lines", Value::uint(total_matches)),
            ("unique_errors", Value::uint(items.len() as u64)),
            ("errors", Value::Array(items)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn is_error_line(lc: &str, include_warnings: bool) -> bool {
    let err = lc.contains("error")
        || lc.contains("panic")
        || lc.contains("exception")
        || lc.contains("traceback")
        || lc.contains("fatal:")
        || lc.contains("failed")
        || lc.contains("segfault")
        || lc.contains("eaddrinuse")
        || lc.contains("enoent")
        || lc.contains("assertion");
    if err {
        return true;
    }
    include_warnings && (lc.contains("warn") || lc.contains("deprecated"))
}

/// Strip timestamps, hex pointers, and variable numbers so duplicate log errors collapse cleanly.
fn normalize_log_signature(line: &str) -> String {
    let trimmed = line.trim();
    let mut out = String::with_capacity(trimmed.len().min(140));
    let mut in_num = false;
    for ch in trimmed.chars() {
        if out.len() >= 140 {
            break;
        }
        if ch.is_ascii_digit() {
            if !in_num {
                out.push('#');
                in_num = true;
            }
        } else {
            in_num = false;
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_clamp_never_returns_infinite() {
        assert_eq!(clamp_timeout_ms(0), 1000);
        assert_eq!(clamp_timeout_ms(5), 5000);
        assert_eq!(clamp_timeout_ms(u32::MAX as u64), u32::MAX - 1);
        assert_eq!(clamp_timeout_ms(u64::MAX), u32::MAX - 1);
        assert_ne!(clamp_timeout_ms(u64::MAX), 0xFFFF_FFFF);
    }
}
