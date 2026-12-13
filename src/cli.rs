//! Minimal zero-dependency CLI argument parser and direct-I/O output helpers.

use crate::json::Value;
#[cfg(not(any(unix, windows)))]
use std::io::{self, Read};

#[derive(Debug, Clone)]
pub struct Args {
    pub positionals: Vec<String>,
    pub flags: Vec<(String, String)>,
    pub bools: Vec<String>,
    pub literal_start: usize,
}

impl Args {
    pub fn parse(raw: &[String]) -> Self {
        let mut positionals = Vec::new();
        let mut flags: Vec<(String, String)> = Vec::new();
        let mut bools = Vec::new();
        let mut i = 0;
        let mut literal = false;
        let mut literal_start = usize::MAX;

        while i < raw.len() {
            let arg = &raw[i];
            if literal {
                positionals.push(arg.clone());
                i += 1;
                continue;
            }
            if arg == "--" {
                literal = true;
                literal_start = positionals.len();
                i += 1;
                continue;
            }
            if let Some(rest) = arg.strip_prefix("--") {
                if let Some((k, v)) = rest.split_once('=') {
                    flags.push((k.to_string(), v.to_string()));
                } else if i + 1 < raw.len() && !raw[i + 1].starts_with("--") && !is_bool_flag(rest)
                {
                    flags.push((rest.to_string(), raw[i + 1].clone()));
                    i += 1;
                } else {
                    bools.push(rest.to_string());
                }
            } else if arg.starts_with('-') && arg.len() == 2 && arg != "-" {
                let ch = &arg[1..];
                let key = short_to_long(ch);
                if i + 1 < raw.len() && !raw[i + 1].starts_with('-') && !is_bool_flag(key) {
                    flags.push((key.to_string(), raw[i + 1].clone()));
                    i += 1;
                } else {
                    bools.push(key.to_string());
                }
            } else {
                positionals.push(arg.clone());
            }
            i += 1;
        }

        if bools.iter().any(|b| b == "pretty") {
            PRETTY_FORCED.store(true, Ordering::Relaxed);
        }
        if literal_start == usize::MAX {
            literal_start = positionals.len();
        }
        Self {
            positionals,
            flags,
            bools,
            literal_start,
        }
    }

    #[inline(never)]
    pub fn pos(&self, idx: usize) -> Option<&str> {
        self.positionals.get(idx).map(|s| s.as_str())
    }

    #[inline(never)]
    pub fn req_pos(&self, idx: usize, name: &str) -> Result<&str, String> {
        self.pos(idx)
            .ok_or_else(|| format!("missing required argument <{name}>"))
    }

    #[inline(never)]
    pub fn opt(&self, key: &str) -> Option<&str> {
        self.flags
            .iter()
            .rfind(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[inline(never)]
    pub fn req_opt(&self, key: &str, placeholder: &str) -> Result<&str, String> {
        self.opt(key)
            .ok_or_else(|| format!("missing --{key} <{placeholder}>"))
    }

    #[inline(never)]
    pub fn opt_usize(&self, key: &str, default: usize) -> Result<usize, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<usize>()
                .map_err(|_| format!("invalid integer for --{key}: {v}")),
            None => Ok(default),
        }
    }

    #[inline(never)]
    pub fn opt_u32(&self, key: &str, default: u32) -> Result<u32, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<u32>()
                .map_err(|_| format!("invalid integer for --{key}: {v}")),
            None => Ok(default),
        }
    }

    #[inline(never)]
    pub fn opt_f64(&self, key: &str, default: f64) -> Result<f64, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<f64>()
                .map_err(|_| format!("invalid number for --{key}: {v}")),
            None => Ok(default),
        }
    }

    #[inline(never)]
    pub fn has(&self, key: &str) -> bool {
        self.bools.iter().any(|b| b == key) || self.flags.iter().any(|(k, _)| k == key)
    }

    #[inline(never)]
    pub fn emit_json(&self, val: &Value) {
        print_json(val, !self.has("minify"));
    }

    #[inline(never)]
    pub fn emit_obj(&self, pairs: Vec<(&str, Value)>) {
        let val = Value::obj(pairs);
        print_json(&val, !self.has("minify"));
    }
}

#[inline(never)]
pub fn unknown_sub(domain: &str, other: &str) -> String {
    format!("unknown {domain} subcommand '{other}' (try 'dakun {domain} help')")
}

fn short_to_long(ch: &str) -> &str {
    const MAP: &str = "o=out;f=force;p=pretty;q=quiet;h=help;v=verbose;w=width;H=header;\
X=method;d=data;t=timeout;n=limit;m=match;r=raw;i=in-place;c=cols";
    for pair in MAP.split(';') {
        if let Some((s, l)) = pair.split_once('=')
            && s == ch
        {
            return l;
        }
    }
    ch
}

fn is_bool_flag(k: &str) -> bool {
    const FLAGS: &str = "json|pretty|minify|raw|quiet|force|help|verbose|sort-keys|jsonl|in-place|\
fix|verify|utf16|no-bom|crlf|lf|loudness|silence|black|all|version|headers-only|no-follow|no-fail|\
args|full|local|global|ensure";
    FLAGS.split('|').any(|f| f == k)
}

pub fn sleep_ms(ms: u64) {
    #[cfg(unix)]
    {
        #[repr(C)]
        struct Timespec {
            tv_sec: i64,
            tv_nsec: i64,
        }
        unsafe extern "C" {
            fn nanosleep(req: *const Timespec, rem: *mut Timespec) -> i32;
        }
        let ts = Timespec {
            tv_sec: (ms / 1000) as i64,
            tv_nsec: ((ms % 1000) * 1_000_000) as i64,
        };
        unsafe { nanosleep(&ts, std::ptr::null_mut()) };
    }
    #[cfg(target_os = "windows")]
    crate::winapi::sleep_ms(ms);
    #[cfg(not(any(unix, target_os = "windows")))]
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[cfg(unix)]
pub fn write_fd(fd: i32, mut bytes: &[u8]) {
    unsafe extern "C" {
        #[link_name = "write"]
        fn posix_write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    }
    while !bytes.is_empty() {
        let n = unsafe { posix_write(fd, bytes.as_ptr() as *const std::ffi::c_void, bytes.len()) };
        if n <= 0 {
            break;
        }
        bytes = &bytes[n as usize..];
    }
}

pub fn write_stdout_bytes(bytes: &[u8]) {
    #[cfg(unix)]
    write_fd(1, bytes);
    #[cfg(target_os = "windows")]
    crate::winapi::write_stdout(bytes);
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        use std::io::Write;
        let _ = io::stdout().write_all(bytes);
    }
}

pub fn write_stdout_line(s: &str) {
    let mut buf = String::with_capacity(s.len() + 1);
    buf.push_str(s);
    buf.push('\n');
    write_stdout_bytes(buf.as_bytes());
}

pub fn write_stderr_line(s: &str) {
    let mut buf = String::with_capacity(s.len() + 1);
    buf.push_str(s);
    buf.push('\n');
    #[cfg(unix)]
    write_fd(2, buf.as_bytes());
    #[cfg(target_os = "windows")]
    crate::winapi::write_stderr(buf.as_bytes());
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        use std::io::Write;
        let _ = io::stderr().write_all(buf.as_bytes());
    }
}

pub fn read_input_bytes(path: Option<&str>) -> Result<Vec<u8>, String> {
    match path {
        None | Some("-") => {
            #[cfg(unix)]
            {
                unsafe extern "C" {
                    #[link_name = "read"]
                    fn posix_read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
                }
                let mut out = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let n = unsafe { posix_read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
                    if n < 0 {
                        return Err("failed reading stdin".to_string());
                    }
                    if n == 0 {
                        break;
                    }
                    out.extend_from_slice(&chunk[..n as usize]);
                }
                Ok(out)
            }
            #[cfg(target_os = "windows")]
            {
                crate::winapi::read_stdin()
            }
            #[cfg(not(any(unix, target_os = "windows")))]
            {
                let mut buf = Vec::new();
                io::stdin()
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("failed reading stdin: {e}"))?;
                Ok(buf)
            }
        }
        Some(p) => std::fs::read(p).map_err(|e| format!("failed reading '{p}': {e}")),
    }
}

pub fn read_input_string(path: Option<&str>) -> Result<String, String> {
    let bytes = read_input_bytes(path)?;
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    String::from_utf8(slice.to_vec()).map_err(|e| format!("input is not valid UTF-8: {e}"))
}

/// Tiny O(n log^2 n) shell sort that avoids 25KB+ of Rust stdlib driftsort monomorphizations.
pub fn sort_by<T, F>(slice: &mut [T], mut cmp: F)
where
    F: FnMut(&T, &T) -> std::cmp::Ordering,
{
    let n = slice.len();
    let mut gap = n / 2;
    while gap > 0 {
        for i in gap..n {
            let mut j = i;
            while j >= gap && cmp(&slice[j - gap], &slice[j]) == std::cmp::Ordering::Greater {
                slice.swap(j - gap, j);
                j -= gap;
            }
        }
        gap /= 2;
    }
}

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

static PRETTY_FORCED: AtomicBool = AtomicBool::new(false);
static HELP_FOR_PTR: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static HELP_FOR_LEN: AtomicUsize = AtomicUsize::new(0);

/// Narrow the next `print_help` call to one subcommand (`dakun net fetch --help`).
pub fn set_help_for(sub: &str) {
    let leaked: &'static mut str = Box::leak(sub.to_string().into_boxed_str());
    HELP_FOR_LEN.store(leaked.len(), Ordering::Relaxed);
    HELP_FOR_PTR.store(leaked.as_mut_ptr(), Ordering::Relaxed);
}

fn help_for() -> Option<&'static str> {
    let p = HELP_FOR_PTR.load(Ordering::Relaxed);
    if p.is_null() {
        return None;
    }
    let len = HELP_FOR_LEN.load(Ordering::Relaxed);
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(p, len) }).ok()
}

/// Print a domain help block, or only the lines for one subcommand when one was requested.
pub fn print_help(text: &str) {
    if let Some(sub) = help_for() {
        let mut lines = text.lines();
        let header = lines.next().unwrap_or("");
        let mut out = String::new();
        let mut taking = false;
        for line in lines {
            let indent = line.len() - line.trim_start().len();
            let t = line.trim_start();
            if indent <= 2 {
                taking = t == sub || t.starts_with(&format!("{sub} "));
            }
            if taking {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !out.is_empty() {
            let domain = header.split(" <").next().unwrap_or(header);
            write_stdout_line(&format!("{domain} {sub}\n{}", out.trim_end()));
            return;
        }
    }
    write_stdout_line(text);
}

#[cfg(unix)]
fn stdout_is_tty() -> bool {
    unsafe extern "C" {
        fn isatty(fd: i32) -> i32;
    }
    unsafe { isatty(1) == 1 }
}

#[cfg(target_os = "windows")]
fn stdout_is_tty() -> bool {
    crate::winapi::stdout_is_tty()
}

#[cfg(not(any(unix, target_os = "windows")))]
fn stdout_is_tty() -> bool {
    use std::io::IsTerminal;
    io::stdout().is_terminal()
}

/// Error value for a command that already printed its own JSON result (with `"ok": false`).
/// `main` exits 1 without printing a second error object.
pub const REPORTED: String = String::new();

#[inline(never)]
pub fn print_json(val: &Value, pretty: bool) {
    // Pretty JSON only for humans: piped/captured output stays compact unless --pretty.
    let pretty = pretty && (PRETTY_FORCED.load(Ordering::Relaxed) || stdout_is_tty());
    let mut out = if pretty {
        val.to_pretty_string()
    } else {
        val.to_compact_string()
    };
    out.push('\n');
    write_stdout_bytes(out.as_bytes());
}

#[cfg(unix)]
pub fn env_var(key: &str) -> Option<String> {
    unsafe extern "C" {
        fn getenv(name: *const std::ffi::c_char) -> *const std::ffi::c_char;
    }
    let ck = std::ffi::CString::new(key).ok()?;
    let p = unsafe { getenv(ck.as_ptr()) };
    if p.is_null() {
        None
    } else {
        Some(unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }
}

#[cfg(target_os = "windows")]
pub fn env_var(key: &str) -> Option<String> {
    crate::winapi::env_var(key)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn env_var(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

pub fn env_var_nonempty(key: &str) -> Option<String> {
    env_var(key).filter(|v| !v.is_empty())
}

#[allow(dead_code)]
pub fn temp_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    {
        std::path::PathBuf::from(env_var_nonempty("TMPDIR").unwrap_or_else(|| "/tmp".to_string()))
    }
    #[cfg(target_os = "windows")]
    {
        env_var_nonempty("TEMP")
            .or_else(|| env_var_nonempty("TMP"))
            .or_else(|| env_var_nonempty("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        std::env::temp_dir()
    }
}

pub fn get_pid() -> u32 {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn getpid() -> i32;
        }
        unsafe { getpid() as u32 }
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::get_pid()
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        std::process::id()
    }
}

#[cfg(unix)]
pub struct UnixChild {
    pub pid: i32,
    pub stdout_fd: i32,
    pub stderr_fd: i32,
    pub in_pgrp: bool,
}

#[cfg(unix)]
impl UnixChild {
    pub fn spawn(program: &str, args: &[&str], capture: bool) -> Result<Self, String> {
        Self::spawn_opts(program, args, capture, false)
    }

    pub fn spawn_pgrp(program: &str, args: &[&str], capture: bool) -> Result<Self, String> {
        Self::spawn_opts(program, args, capture, true)
    }

    fn spawn_opts(program: &str, args: &[&str], capture: bool, new_pgrp: bool) -> Result<Self, String> {
        use std::ffi::{CString, c_char, c_int, c_void};

        unsafe extern "C" {
            #[cfg(target_os = "macos")]
            fn _NSGetEnviron() -> *mut *mut *mut c_char;
            #[cfg(not(target_os = "macos"))]
            static environ: *const *const c_char;
            fn pipe(fds: *mut c_int) -> c_int;
            fn close(fd: c_int) -> c_int;
            fn isatty(fd: c_int) -> c_int;
            fn posix_spawn_file_actions_init(actions: *mut c_void) -> c_int;
            fn posix_spawn_file_actions_destroy(actions: *mut c_void) -> c_int;
            fn posix_spawn_file_actions_adddup2(actions: *mut c_void, fd: c_int, newfd: c_int) -> c_int;
            fn posix_spawn_file_actions_addclose(actions: *mut c_void, fd: c_int) -> c_int;
            fn posix_spawn_file_actions_addopen(
                actions: *mut c_void,
                fd: c_int,
                path: *const c_char,
                oflag: c_int,
                mode: u32,
            ) -> c_int;
            fn posix_spawnattr_init(attr: *mut c_void) -> c_int;
            fn posix_spawnattr_destroy(attr: *mut c_void) -> c_int;
            fn posix_spawnattr_setflags(attr: *mut c_void, flags: i16) -> c_int;
            fn posix_spawnattr_setpgroup(attr: *mut c_void, pgroup: c_int) -> c_int;
            fn posix_spawnp(
                pid: *mut c_int,
                file: *const c_char,
                actions: *const c_void,
                attrp: *const c_void,
                argv: *const *const c_char,
                envp: *const *const c_char,
            ) -> c_int;
        }

        let c_prog = CString::new(program).map_err(|_| format!("invalid program '{program}'"))?;
        let mut c_args: Vec<CString> = Vec::with_capacity(args.len() + 1);
        c_args.push(c_prog.clone());
        for a in args {
            c_args.push(CString::new(*a).map_err(|_| "invalid arg".to_string())?);
        }
        let mut argv_ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        // posix_spawn_file_actions_t is a pointer on macOS but an ~80-byte struct on glibc/musl;
        // 128 aligned bytes covers both.
        let mut actions_buf = [0u64; 16];
        let actions = actions_buf.as_mut_ptr() as *mut c_void;
        unsafe { posix_spawn_file_actions_init(actions) };

        // posix_spawnattr_t is 8B on macOS, ~144B on musl, 336B on glibc; 384B covers all.
        let mut attr_buf = [0u64; 48];
        let attr_ptr = if new_pgrp {
            let ap = attr_buf.as_mut_ptr() as *mut c_void;
            unsafe {
                posix_spawnattr_init(ap);
                posix_spawnattr_setflags(ap, 2); // POSIX_SPAWN_SETPGROUP = 0x02
                posix_spawnattr_setpgroup(ap, 0);
            }
            ap as *const c_void
        } else {
            std::ptr::null()
        };

        let mut out_fds = [-1i32; 2];
        let mut err_fds = [-1i32; 2];
        let devnull = c"/dev/null".as_ptr();
        if new_pgrp && unsafe { isatty(0) != 0 } {
            // Child runs in a background process group; detach tty stdin to avoid SIGTTIN hangs.
            unsafe { posix_spawn_file_actions_addopen(actions, 0, devnull, 0, 0) };
        }

        if capture {
            if unsafe { pipe(out_fds.as_mut_ptr()) } != 0 || unsafe { pipe(err_fds.as_mut_ptr()) } != 0 {
                unsafe {
                    if out_fds[0] >= 0 { close(out_fds[0]); close(out_fds[1]); }
                    if err_fds[0] >= 0 { close(err_fds[0]); close(err_fds[1]); }
                    posix_spawn_file_actions_destroy(actions);
                    if new_pgrp { posix_spawnattr_destroy(attr_buf.as_mut_ptr() as *mut c_void); }
                }
                return Err(format!("pipe failed for '{program}'"));
            }
            unsafe {
                posix_spawn_file_actions_adddup2(actions, out_fds[1], 1);
                posix_spawn_file_actions_adddup2(actions, err_fds[1], 2);
                posix_spawn_file_actions_addclose(actions, out_fds[0]);
                posix_spawn_file_actions_addclose(actions, out_fds[1]);
                posix_spawn_file_actions_addclose(actions, err_fds[0]);
                posix_spawn_file_actions_addclose(actions, err_fds[1]);
            }
        } else {
            unsafe {
                posix_spawn_file_actions_addopen(actions, 1, devnull, 1, 0);
                posix_spawn_file_actions_addopen(actions, 2, devnull, 1, 0);
            }
        }

        let mut pid: c_int = 0;
        let rc = unsafe {
            #[cfg(target_os = "macos")]
            let envp = *_NSGetEnviron() as *const *const c_char;
            #[cfg(not(target_os = "macos"))]
            let envp = environ;
            posix_spawnp(
                &mut pid,
                c_prog.as_ptr(),
                actions,
                attr_ptr,
                argv_ptrs.as_ptr(),
                envp,
            )
        };
        unsafe {
            posix_spawn_file_actions_destroy(actions);
            if new_pgrp { posix_spawnattr_destroy(attr_buf.as_mut_ptr() as *mut c_void); }
            if out_fds[1] >= 0 { close(out_fds[1]); }
            if err_fds[1] >= 0 { close(err_fds[1]); }
        }
        if rc != 0 {
            unsafe {
                if out_fds[0] >= 0 { close(out_fds[0]); }
                if err_fds[0] >= 0 { close(err_fds[0]); }
            }
            return Err(format!("failed to run '{program}': errno {rc}"));
        }
        Ok(UnixChild {
            pid,
            stdout_fd: out_fds[0],
            stderr_fd: err_fds[0],
            in_pgrp: new_pgrp,
        })
    }

    pub fn try_wait(&self) -> Option<i32> {
        unsafe extern "C" {
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        let mut status = 0i32;
        let r = unsafe { waitpid(self.pid, &mut status, 1) }; // WNOHANG = 1
        if r > 0 {
            Some(decode_wait_status(status))
        } else {
            None
        }
    }

    pub fn wait(&self) -> i32 {
        unsafe extern "C" {
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        let mut status = 0i32;
        let r = unsafe { waitpid(self.pid, &mut status, 0) };
        if r > 0 { decode_wait_status(status) } else { -1 }
    }

    pub fn close_pipes(&mut self) {
        unsafe extern "C" {
            fn close(fd: i32) -> i32;
        }
        if self.stdout_fd >= 0 {
            unsafe { close(self.stdout_fd) };
            self.stdout_fd = -1;
        }
        if self.stderr_fd >= 0 {
            unsafe { close(self.stderr_fd) };
            self.stderr_fd = -1;
        }
    }
}

#[cfg(unix)]
fn decode_wait_status(status: i32) -> i32 {
    if (status & 0x7f) == 0 {
        (status >> 8) & 0xff
    } else {
        -1
    }
}

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(unix)]
#[cfg(target_os = "linux")]
type Nfds = std::ffi::c_ulong;
#[cfg(unix)]
#[cfg(not(target_os = "linux"))]
type Nfds = u32;

#[cfg(unix)]
unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: Nfds, timeout: i32) -> i32;
}

#[cfg(target_os = "linux")]
pub fn unix_poll_fd(fd: i32, events: i16, timeout_ms: i32) -> i32 {
    let mut pfd = PollFd { fd, events, revents: 0 };
    unsafe { poll(&mut pfd, 1, timeout_ms) }
}

#[cfg(unix)]
pub fn unix_drain_pipes(out_fd: &mut i32, err_fd: &mut i32, timeout_ms: i32, out: &mut Vec<u8>, err: &mut Vec<u8>) {
    unsafe extern "C" {
        #[link_name = "read"]
        fn posix_read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
    }
    let mut fds = [
        PollFd { fd: *out_fd, events: 1, revents: 0 },
        PollFd { fd: *err_fd, events: 1, revents: 0 },
    ];
    let rc = unsafe { poll(fds.as_mut_ptr(), 2, timeout_ms) };
    if rc <= 0 {
        return;
    }
    let mut buf = [0u8; 4096];
    if *out_fd >= 0 && fds[0].revents != 0 {
        let n = unsafe { posix_read(*out_fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            out.extend_from_slice(&buf[..n as usize]);
        } else {
            unsafe { close(*out_fd) };
            *out_fd = -1;
        }
    }
    if *err_fd >= 0 && fds[1].revents != 0 {
        let n = unsafe { posix_read(*err_fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            err.extend_from_slice(&buf[..n as usize]);
        } else {
            unsafe { close(*err_fd) };
            *err_fd = -1;
        }
    }
}

#[inline(never)]
pub fn run_cmd_capture(program: &str, args: &[&str]) -> Result<(i32, String, String), String> {
    #[cfg(unix)]
    {
        let mut child = UnixChild::spawn(program, args, true)?;
        let mut out_bytes = Vec::new();
        let mut err_bytes = Vec::new();
        while child.stdout_fd >= 0 || child.stderr_fd >= 0 {
            unix_drain_pipes(&mut child.stdout_fd, &mut child.stderr_fd, -1, &mut out_bytes, &mut err_bytes);
        }
        let code = child.wait();
        Ok((
            code,
            String::from_utf8_lossy(&out_bytes).into_owned(),
            String::from_utf8_lossy(&err_bytes).into_owned(),
        ))
    }
    #[cfg(target_os = "windows")]
    {
        let child = crate::winapi::WinChild::spawn(program, args, true)?;
        let (code, _, out_bytes, err_bytes) = child.capture_output(None);
        Ok((
            code,
            String::from_utf8_lossy(&out_bytes).into_owned(),
            String::from_utf8_lossy(&err_bytes).into_owned(),
        ))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("failed to run '{program}': {e}"))?;
        let code = out.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        Ok((code, stdout, stderr))
    }
}
