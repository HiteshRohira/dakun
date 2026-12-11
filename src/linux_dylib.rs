//! Lazy dynamic library loader for Linux (zero link-time TLS/zlib/codec dependencies).
//! Links only libc/libm at process start; libz, libssl/libcurl, and libwebp are loaded
//! on demand via dlopen only by commands that need them.

#![cfg(target_os = "linux")]

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::{Duration, Instant};

const RTLD_LAZY: c_int = 0x1;
const POLLIN: i16 = 0x001;
const POLLOUT: i16 = 0x004;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub struct Lib(*mut c_void);
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

impl Lib {
    pub fn open_any(names: &[&str]) -> Result<Self, String> {
        for &name in names {
            if let Ok(cpath) = CString::new(name) {
                let h = unsafe { dlopen(cpath.as_ptr(), RTLD_LAZY) };
                if !h.is_null() {
                    return Ok(Self(h));
                }
            }
        }
        Err(format!("failed to dlopen {}", names.join(" or ")))
    }

    pub(crate) fn sym_raw(&self, name: &[u8]) -> Result<*mut c_void, String> {
        let p = unsafe { dlsym(self.0, name.as_ptr() as *const c_char) };
        if p.is_null() {
            let s = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
            return Err(format!("missing symbol {s}"));
        }
        Ok(p)
    }

    pub(crate) fn load_syms<const N: usize>(&self, names: &[&[u8]; N]) -> Result<[*mut c_void; N], String> {
        let mut out = [std::ptr::null_mut(); N];
        for i in 0..N {
            out[i] = self.sym_raw(names[i])?;
        }
        Ok(out)
    }
}

#[inline(always)]
pub(crate) unsafe fn fn_cast<T>(p: *mut c_void) -> T {
    unsafe { std::mem::transmute_copy(&p) }
}

// --- Lazy libz.so.1 (replaces miniz_oxide / flate2 on Linux) ---

#[repr(C)]
struct ZStream {
    next_in: *const u8,
    avail_in: u32,
    total_in: usize,
    next_out: *mut u8,
    avail_out: u32,
    total_out: usize,
    msg: *const c_char,
    state: *mut c_void,
    zalloc: *const c_void,
    zfree: *const c_void,
    opaque: *mut c_void,
    data_type: c_int,
    adler: usize,
    reserved: usize,
}

struct ZlibFns {
    inflate_init2: unsafe extern "C" fn(*mut ZStream, c_int, *const c_char, c_int) -> c_int,
    inflate: unsafe extern "C" fn(*mut ZStream, c_int) -> c_int,
    inflate_end: unsafe extern "C" fn(*mut ZStream) -> c_int,
    deflate_init2: unsafe extern "C" fn(*mut ZStream, c_int, c_int, c_int, c_int, c_int, *const c_char, c_int) -> c_int,
    deflate: unsafe extern "C" fn(*mut ZStream, c_int) -> c_int,
    deflate_end: unsafe extern "C" fn(*mut ZStream) -> c_int,
}

static ZLIB: AtomicPtr<ZlibFns> = AtomicPtr::new(std::ptr::null_mut());

fn zlib() -> Result<&'static ZlibFns, String> {
    let p = ZLIB.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = Lib::open_any(&["libz.so.1", "libz.so"]).map_err(|_| {
        "libz.so.1 not found; install zlib (e.g. zlib1g or zlib) to handle PNG, ZIP and gzip".to_string()
    })?;
    let s = lib.load_syms(&[
        b"inflateInit2_\0",
        b"inflate\0",
        b"inflateEnd\0",
        b"deflateInit2_\0",
        b"deflate\0",
        b"deflateEnd\0",
    ])?;
    let fns = Box::into_raw(Box::new(unsafe {
        ZlibFns {
            inflate_init2: fn_cast(s[0]),
            inflate: fn_cast(s[1]),
            inflate_end: fn_cast(s[2]),
            deflate_init2: fn_cast(s[3]),
            deflate: fn_cast(s[4]),
            deflate_end: fn_cast(s[5]),
        }
    }));
    ZLIB.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

const Z_OK: c_int = 0;
const Z_STREAM_END: c_int = 1;
const Z_NO_FLUSH: c_int = 0;
const Z_FINISH: c_int = 4;
const Z_DEFLATED: c_int = 8;
const Z_DEFAULT_STRATEGY: c_int = 0;
const ZLIB_VER: *const c_char = b"1.2.12\0".as_ptr() as *const c_char;

fn zero_zstream() -> ZStream {
    ZStream {
        next_in: std::ptr::null(),
        avail_in: 0,
        total_in: 0,
        next_out: std::ptr::null_mut(),
        avail_out: 0,
        total_out: 0,
        msg: std::ptr::null(),
        state: std::ptr::null_mut(),
        zalloc: std::ptr::null(),
        zfree: std::ptr::null(),
        opaque: std::ptr::null_mut(),
        data_type: 0,
        adler: 0,
        reserved: 0,
    }
}

pub use crate::vp8l::MAX_IMAGE_BYTES;

/// Decompress raw deflate (`window_bits = -15`), zlib (`15`), or gzip (`31`), capped at `max_bytes`.
pub fn zlib_inflate_capped(input: &[u8], window_bits: c_int, max_bytes: usize) -> Result<Vec<u8>, String> {
    let z = zlib()?;
    let mut strm = zero_zstream();
    let rc = unsafe { (z.inflate_init2)(&mut strm, window_bits, ZLIB_VER, std::mem::size_of::<ZStream>() as c_int) };
    if rc != Z_OK {
        return Err(format!("zlib inflateInit2 failed: {rc}"));
    }
    let mut out = Vec::with_capacity((input.len().saturating_mul(3)).clamp(256, max_bytes.min(1024 * 1024)));
    let mut chunk = [0u8; 16384];
    strm.next_in = input.as_ptr();
    strm.avail_in = input.len().min(u32::MAX as usize) as u32;
    let mut consumed = strm.avail_in as usize;

    loop {
        strm.next_out = chunk.as_mut_ptr();
        strm.avail_out = chunk.len() as u32;
        let ret = unsafe { (z.inflate)(&mut strm, Z_NO_FLUSH) };
        let produced = chunk.len() - strm.avail_out as usize;
        if produced > 0 {
            if out.len().saturating_add(produced) > max_bytes {
                unsafe { (z.inflate_end)(&mut strm) };
                return Err(format!("decompressed data exceeds {} MiB limit", max_bytes / (1024 * 1024)));
            }
            out.extend_from_slice(&chunk[..produced]);
        }
        if ret == Z_STREAM_END {
            unsafe { (z.inflate_end)(&mut strm) };
            return Ok(out);
        }
        if ret != Z_OK {
            unsafe { (z.inflate_end)(&mut strm) };
            return Err(format!("zlib inflate error: {ret}"));
        }
        if strm.avail_in == 0 && consumed < input.len() {
            let rem = &input[consumed..];
            let step = rem.len().min(u32::MAX as usize);
            strm.next_in = rem.as_ptr();
            strm.avail_in = step as u32;
            consumed += step;
        } else if produced == 0 && strm.avail_in == 0 {
            // All input consumed but zlib never reported Z_STREAM_END: the stream is truncated.
            unsafe { (z.inflate_end)(&mut strm) };
            return Err("truncated deflate stream".to_string());
        }
    }
}

/// Decompress raw deflate (`window_bits = -15`), zlib (`15`), or gzip (`31`) with no output cap.
/// Used for archives (zip/gzip entries can legitimately exceed the image decompression-bomb limit);
/// image decoders call `zlib_inflate_capped` with `MAX_IMAGE_BYTES` instead.
pub fn zlib_inflate(input: &[u8], window_bits: c_int) -> Result<Vec<u8>, String> {
    zlib_inflate_capped(input, window_bits, usize::MAX)
}

/// Compress into raw deflate (`window_bits = -15`) or zlib (`15`).
pub fn zlib_deflate(input: &[u8], level: c_int, window_bits: c_int) -> Result<Vec<u8>, String> {
    let z = zlib()?;
    let mut strm = zero_zstream();
    let rc = unsafe {
        (z.deflate_init2)(
            &mut strm,
            level,
            Z_DEFLATED,
            window_bits,
            8,
            Z_DEFAULT_STRATEGY,
            ZLIB_VER,
            std::mem::size_of::<ZStream>() as c_int,
        )
    };
    if rc != Z_OK {
        return Err(format!("zlib deflateInit2 failed: {rc}"));
    }
    let mut out = Vec::with_capacity((input.len() / 2).max(128));
    let mut chunk = [0u8; 16384];
    strm.next_in = input.as_ptr();
    strm.avail_in = input.len().min(u32::MAX as usize) as u32;
    let mut consumed = strm.avail_in as usize;

    loop {
        let flush = if consumed >= input.len() { Z_FINISH } else { Z_NO_FLUSH };
        strm.next_out = chunk.as_mut_ptr();
        strm.avail_out = chunk.len() as u32;
        let ret = unsafe { (z.deflate)(&mut strm, flush) };
        let produced = chunk.len() - strm.avail_out as usize;
        if produced > 0 {
            out.extend_from_slice(&chunk[..produced]);
        }
        if ret == Z_STREAM_END {
            unsafe { (z.deflate_end)(&mut strm) };
            return Ok(out);
        }
        if ret != Z_OK {
            unsafe { (z.deflate_end)(&mut strm) };
            return Err(format!("zlib deflate error: {ret}"));
        }
        if strm.avail_in == 0 && consumed < input.len() {
            let rem = &input[consumed..];
            let step = rem.len().min(u32::MAX as usize);
            strm.next_in = rem.as_ptr();
            strm.avail_in = step as u32;
            consumed += step;
        }
    }
}

// --- Lazy libssl (OpenSSL 3 / 4 / 1.1) for HTTPS over std::net::TcpStream ---

struct SslFns {
    init_ssl: unsafe extern "C" fn(u64, *const c_void) -> c_int,
    tls_client_method: unsafe extern "C" fn() -> *const c_void,
    ctx_new: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    ctx_free: unsafe extern "C" fn(*mut c_void),
    ctx_set_default_verify_paths: unsafe extern "C" fn(*mut c_void) -> c_int,
    ctx_load_verify_locations: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    ctx_set_verify: unsafe extern "C" fn(*mut c_void, c_int, *const c_void),
    ctx_ctrl: unsafe extern "C" fn(*mut c_void, c_int, c_long, *mut c_void) -> c_long,
    ssl_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ssl_free: unsafe extern "C" fn(*mut c_void),
    ssl_set_fd: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    ssl_ctrl: unsafe extern "C" fn(*mut c_void, c_int, c_long, *mut c_void) -> c_long,
    ssl_set1_host: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    ssl_get0_param: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    x509_vparam_set1_ip_asc: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    ssl_connect: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_write: unsafe extern "C" fn(*mut c_void, *const u8, c_int) -> c_int,
    ssl_read: unsafe extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int,
    ssl_shutdown: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_get_error: unsafe extern "C" fn(*const c_void, c_int) -> c_int,
    ssl_get_verify_result: unsafe extern "C" fn(*const c_void) -> c_long,
}

static SSL_FNS: AtomicPtr<SslFns> = AtomicPtr::new(std::ptr::null_mut());

fn load_openssl() -> Result<&'static SslFns, String> {
    let p = SSL_FNS.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = Lib::open_any(&["libssl.so.3", "libssl.so.4", "libssl.so.1.1", "libssl.so"])?;
    let s = lib.load_syms(&[
        b"OPENSSL_init_ssl\0",
        b"TLS_client_method\0",
        b"SSL_CTX_new\0",
        b"SSL_CTX_free\0",
        b"SSL_CTX_set_default_verify_paths\0",
        b"SSL_CTX_load_verify_locations\0",
        b"SSL_CTX_set_verify\0",
        b"SSL_CTX_ctrl\0",
        b"SSL_new\0",
        b"SSL_free\0",
        b"SSL_set_fd\0",
        b"SSL_ctrl\0",
        b"SSL_set1_host\0",
        b"SSL_get0_param\0",
        b"SSL_connect\0",
        b"SSL_write\0",
        b"SSL_read\0",
        b"SSL_shutdown\0",
        b"SSL_get_error\0",
        b"SSL_get_verify_result\0",
    ])?;
    let set1_ip_sym = lib
        .sym_raw(b"X509_VERIFY_PARAM_set1_ip_asc\0")
        .or_else(|_| {
            let crypto = Lib::open_any(&["libcrypto.so.3", "libcrypto.so.4", "libcrypto.so.1.1", "libcrypto.so"])?;
            crypto.sym_raw(b"X509_VERIFY_PARAM_set1_ip_asc\0")
        })?;
    let fns = unsafe {
        SslFns {
            init_ssl: fn_cast(s[0]),
            tls_client_method: fn_cast(s[1]),
            ctx_new: fn_cast(s[2]),
            ctx_free: fn_cast(s[3]),
            ctx_set_default_verify_paths: fn_cast(s[4]),
            ctx_load_verify_locations: fn_cast(s[5]),
            ctx_set_verify: fn_cast(s[6]),
            ctx_ctrl: fn_cast(s[7]),
            ssl_new: fn_cast(s[8]),
            ssl_free: fn_cast(s[9]),
            ssl_set_fd: fn_cast(s[10]),
            ssl_ctrl: fn_cast(s[11]),
            ssl_set1_host: fn_cast(s[12]),
            ssl_get0_param: fn_cast(s[13]),
            x509_vparam_set1_ip_asc: fn_cast(set1_ip_sym),
            ssl_connect: fn_cast(s[14]),
            ssl_write: fn_cast(s[15]),
            ssl_read: fn_cast(s[16]),
            ssl_shutdown: fn_cast(s[17]),
            ssl_get_error: fn_cast(s[18]),
            ssl_get_verify_result: fn_cast(s[19]),
        }
    };
    unsafe { (fns.init_ssl)(0, std::ptr::null()) };
    let boxed = Box::into_raw(Box::new(fns));
    SSL_FNS.store(boxed, Ordering::Release);
    Ok(unsafe { &*boxed })
}

pub fn has_openssl() -> bool {
    load_openssl().is_ok()
}

struct SslGuard<'a> {
    s: &'a SslFns,
    ctx: *mut c_void,
    ssl: *mut c_void,
}

impl<'a> Drop for SslGuard<'a> {
    fn drop(&mut self) {
        unsafe {
            if !self.ssl.is_null() {
                (self.s.ssl_free)(self.ssl);
            }
            if !self.ctx.is_null() {
                (self.s.ctx_free)(self.ctx);
            }
        }
    }
}

fn clamp_socket_timeouts(
    stream: &TcpStream,
    deadline: Instant,
    timeout_sec: u64,
    host: &str,
) -> Result<(), String> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(format!("HTTPS request timed out after {timeout_sec}s with {host}"));
    }
    let _ = stream.set_read_timeout(Some(rem));
    let _ = stream.set_write_timeout(Some(rem));
    Ok(())
}

fn wait_ssl_io(
    fd: c_int,
    err: c_int,
    deadline: Instant,
    timeout_sec: u64,
    host: &str,
) -> Result<(), String> {
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(format!("HTTPS request timed out after {timeout_sec}s with {host}"));
        }
        let ms = rem.as_millis().min(i32::MAX as u128).max(1) as c_int;
        let events = if err == 3 { POLLOUT } else { POLLIN };
        let rc = crate::cli::unix_poll_fd(fd, events, ms);
        if rc > 0 {
            return Ok(());
        }
        if rc == 0 {
            return Err(format!("HTTPS request timed out after {timeout_sec}s with {host}"));
        }
        let io_err = std::io::Error::last_os_error();
        if io_err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("TLS poll error with {host}: {io_err}"));
    }
}

fn is_io_timeout(deadline: Instant) -> bool {
    if Instant::now() >= deadline {
        return true;
    }
    let kind = std::io::Error::last_os_error().kind();
    matches!(kind, std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
}

fn ssl_write_all(
    s: &SslFns,
    ssl: *mut c_void,
    stream: &TcpStream,
    mut data: &[u8],
    deadline: Instant,
    timeout_sec: u64,
    host: &str,
) -> Result<(), String> {
    let fd = stream.as_raw_fd();
    while !data.is_empty() {
        clamp_socket_timeouts(stream, deadline, timeout_sec, host)?;
        let chunk = data.len().min(i32::MAX as usize) as c_int;
        let n = unsafe { (s.ssl_write)(ssl, data.as_ptr(), chunk) };
        if n > 0 {
            data = &data[n as usize..];
        } else {
            let err = unsafe { (s.ssl_get_error)(ssl, n) };
            if err == 2 || err == 3 {
                wait_ssl_io(fd, err, deadline, timeout_sec, host)?;
                continue;
            }
            if err == 5 && is_io_timeout(deadline) {
                return Err(format!("HTTPS request timed out after {timeout_sec}s with {host}"));
            }
            return Err(format!("TLS write error (ssl error {err})"));
        }
    }
    Ok(())
}

/// Perform TLS handshake + HTTP/1.1 exchange over an already-connected TcpStream.
/// Returns `(raw_response_bytes, tls_ms, ttfb_ms)`.
pub fn openssl_https_exchange(
    stream: TcpStream,
    host: &str,
    req_hdrs: &[u8],
    body: Option<&[u8]>,
    timeout_sec: u64,
) -> Result<(Vec<u8>, f64, f64), String> {
    let s = load_openssl().map_err(|_| {
        "HTTPS requires libssl (libssl.so.3/4/1.1) or libcurl.so.4; install openssl or libcurl".to_string()
    })?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let c_host = CString::new(bare_host).map_err(|_| "invalid hostname".to_string())?;
    let timeout_s = timeout_sec.max(1);
    let deadline = Instant::now() + Duration::from_secs(timeout_s);
    let fd = stream.as_raw_fd();

    let t_tls = Instant::now();
    let method = unsafe { (s.tls_client_method)() };
    if method.is_null() {
        return Err("TLS_client_method failed".to_string());
    }
    let ctx = unsafe { (s.ctx_new)(method) };
    if ctx.is_null() {
        return Err("SSL_CTX_new failed".to_string());
    }
    let mut guard = SslGuard { s, ctx, ssl: std::ptr::null_mut() };

    unsafe {
        // SSL_CTRL_MODE (33), SSL_MODE_AUTO_RETRY (4)
        (s.ctx_ctrl)(ctx, 33, 4, std::ptr::null_mut());
        (s.ctx_set_default_verify_paths)(ctx);
        // Also probe common CA bundle paths if default verify paths had no certs
        for path in [
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
            "/etc/ssl/cert.pem",
        ] {
            if std::path::Path::new(path).exists() {
                if let Ok(cp) = CString::new(path) {
                    (s.ctx_load_verify_locations)(ctx, cp.as_ptr(), std::ptr::null());
                    break;
                }
            }
        }
        (s.ctx_set_verify)(ctx, 1, std::ptr::null()); // SSL_VERIFY_PEER
    }

    let ssl = unsafe { (s.ssl_new)(ctx) };
    if ssl.is_null() {
        return Err("SSL_new failed".to_string());
    }
    guard.ssl = ssl;

    let is_ip = bare_host.parse::<std::net::IpAddr>().is_ok();
    let setup_ok = unsafe {
        let id_ok = if is_ip {
            let param = (s.ssl_get0_param)(ssl);
            !param.is_null() && (s.x509_vparam_set1_ip_asc)(param, c_host.as_ptr()) == 1
        } else {
            // SSL_CTRL_SET_TLSEXT_HOSTNAME = 55, TLSEXT_NAMETYPE_host_name = 0
            (s.ssl_ctrl)(ssl, 55, 0, c_host.as_ptr() as *mut c_void);
            (s.ssl_set1_host)(ssl, c_host.as_ptr()) == 1
        };
        id_ok && (s.ssl_set_fd)(ssl, fd) == 1
    };
    if !setup_ok {
        return Err("TLS identity/fd setup failed".to_string());
    }

    loop {
        clamp_socket_timeouts(&stream, deadline, timeout_s, host)?;
        let conn_rc = unsafe { (s.ssl_connect)(ssl) };
        if conn_rc == 1 {
            break;
        }
        let err = unsafe { (s.ssl_get_error)(ssl, conn_rc) };
        if err == 2 || err == 3 {
            wait_ssl_io(fd, err, deadline, timeout_s, host)?;
            continue;
        }
        if err == 5 && is_io_timeout(deadline) {
            return Err(format!("HTTPS request timed out after {timeout_s}s with {host}"));
        }
        let vr = unsafe { (s.ssl_get_verify_result)(ssl) };
        if vr != 0 {
            return Err(format!(
                "TLS certificate verification failed for {host} (verify_result={vr}; ensure ca-certificates is installed)"
            ));
        }
        return Err(format!("TLS handshake failed with {host} (ssl error {err})"));
    }
    let tls_ms = t_tls.elapsed().as_secs_f64() * 1000.0;

    let t_req = Instant::now();
    ssl_write_all(s, ssl, &stream, req_hdrs, deadline, timeout_s, host)?;
    if let Some(b) = body {
        ssl_write_all(s, ssl, &stream, b, deadline, timeout_s, host)?;
    }

    let mut raw_resp = Vec::new();
    let mut first = [0u8; 1];
    let first_n = loop {
        clamp_socket_timeouts(&stream, deadline, timeout_s, host)?;
        let n = unsafe { (s.ssl_read)(ssl, first.as_mut_ptr(), 1) };
        if n > 0 {
            break n;
        }
        let err = unsafe { (s.ssl_get_error)(ssl, n) };
        if err == 2 || err == 3 {
            wait_ssl_io(fd, err, deadline, timeout_s, host)?;
            continue;
        }
        if err == 6 {
            break 0; // SSL_ERROR_ZERO_RETURN (clean EOF)
        }
        if err == 5 && is_io_timeout(deadline) {
            return Err(format!("HTTPS request timed out after {timeout_s}s with {host}"));
        }
        break n;
    };
    let ttfb_ms = t_req.elapsed().as_secs_f64() * 1000.0;

    if first_n > 0 {
        raw_resp.push(first[0]);
        let mut buf = [0u8; 16384];
        loop {
            clamp_socket_timeouts(&stream, deadline, timeout_s, host)?;
            let n = unsafe { (s.ssl_read)(ssl, buf.as_mut_ptr(), buf.len() as c_int) };
            if n > 0 {
                raw_resp.extend_from_slice(&buf[..n as usize]);
            } else {
                let err = unsafe { (s.ssl_get_error)(ssl, n) };
                if err == 2 || err == 3 {
                    wait_ssl_io(fd, err, deadline, timeout_s, host)?;
                    continue;
                }
                if err == 5 && is_io_timeout(deadline) {
                    return Err(format!("HTTPS request timed out after {timeout_s}s with {host}"));
                }
                break;
            }
        }
    }

    unsafe { (s.ssl_shutdown)(ssl) };
    drop(guard);
    drop(stream);

    if raw_resp.is_empty() {
        return Err(format!("TLS read error from {host}: empty response"));
    }
    // Servers often close without close_notify, so a read error alone does not mean truncation.
    // Judge completeness from HTTP framing instead: Content-Length or the chunked terminator.
    if !http_response_complete(&raw_resp, req_hdrs.starts_with(b"HEAD ")) {
        return Err(format!("connection to {host} closed before the full response arrived"));
    }
    Ok((raw_resp, tls_ms, ttfb_ms))
}

/// True when `raw` holds a complete HTTP/1.x response per its framing headers.
/// Close-delimited bodies (no Content-Length, not chunked) are complete by definition.
fn http_response_complete(raw: &[u8], is_head: bool) -> bool {
    let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..hdr_end]).to_ascii_lowercase();
    let body = &raw[hdr_end + 4..];
    let status: u32 = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if is_head || status == 204 || status == 304 || (100..200).contains(&status) {
        return true;
    }
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == name).then(|| v.trim().to_string())
        })
    };
    if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        // Last chunk is `0\r\n` (optionally followed by trailers), then the final blank line.
        return body.ends_with(b"\r\n\r\n")
            && (body.starts_with(b"0\r\n") || body.windows(5).any(|w| w == b"\r\n0\r\n"));
    }
    match header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(len) => body.len() >= len,
        None => true,
    }
}

// --- Lazy libcurl.so.4 fallback for HTTPS when libssl is absent ---

struct CurlFns {
    easy_init: unsafe extern "C" fn() -> *mut c_void,
    easy_cleanup: unsafe extern "C" fn(*mut c_void),
    easy_perform: unsafe extern "C" fn(*mut c_void) -> c_int,
    easy_setopt: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
    easy_getinfo: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
    slist_append: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    slist_free_all: unsafe extern "C" fn(*mut c_void),
}

static CURL: AtomicPtr<CurlFns> = AtomicPtr::new(std::ptr::null_mut());

fn load_curl() -> Result<&'static CurlFns, String> {
    let p = CURL.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = Lib::open_any(&["libcurl.so.4", "libcurl-gnutls.so.4", "libcurl.so"]).map_err(|_| {
        "HTTPS requires libssl (libssl.so.3/4/1.1) or libcurl.so.4; install openssl or libcurl".to_string()
    })?;
    let s = lib.load_syms(&[
        b"curl_easy_init\0",
        b"curl_easy_cleanup\0",
        b"curl_easy_perform\0",
        b"curl_easy_setopt\0",
        b"curl_easy_getinfo\0",
        b"curl_slist_append\0",
        b"curl_slist_free_all\0",
    ])?;
    let fns = Box::into_raw(Box::new(unsafe {
        CurlFns {
            easy_init: fn_cast(s[0]),
            easy_cleanup: fn_cast(s[1]),
            easy_perform: fn_cast(s[2]),
            easy_setopt: fn_cast(s[3]),
            easy_getinfo: fn_cast(s[4]),
            slist_append: fn_cast(s[5]),
            slist_free_all: fn_cast(s[6]),
        }
    }));
    CURL.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

unsafe extern "C" fn curl_write_cb(ptr: *const u8, size: usize, nmemb: usize, userdata: *mut c_void) -> usize {
    let total = size.saturating_mul(nmemb);
    if !ptr.is_null() && !userdata.is_null() && total > 0 {
        let buf = unsafe { &mut *(userdata as *mut Vec<u8>) };
        let slice = unsafe { std::slice::from_raw_parts(ptr, total) };
        buf.extend_from_slice(slice);
    }
    total
}

unsafe extern "C" fn curl_header_cb(ptr: *const u8, size: usize, nmemb: usize, userdata: *mut c_void) -> usize {
    let total = size.saturating_mul(nmemb);
    if !ptr.is_null() && !userdata.is_null() && total > 0 {
        let hdrs = unsafe { &mut *(userdata as *mut Vec<(String, String)>) };
        let line = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(ptr, total) });
        let trimmed = line.trim();
        if trimmed.starts_with("HTTP/") {
            hdrs.clear();
        } else if let Some((k, v)) = trimmed.split_once(':') {
            hdrs.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    total
}

pub fn curl_https_request(
    method: &str,
    url: &str,
    extra_headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_sec: u64,
    follow_redirects: bool,
) -> Result<crate::net::HttpResponse, String> {
    let c = load_curl()?;
    // Validate inputs before creating the easy handle so early returns cannot leak it.
    let c_url = CString::new(url).map_err(|_| "invalid URL".to_string())?;
    let c_method = CString::new(method).map_err(|_| "invalid method".to_string())?;
    let h = unsafe { (c.easy_init)() };
    if h.is_null() {
        return Err("curl_easy_init failed".to_string());
    }

    let c_ua = CString::new("dakun/0.2").unwrap();

    let mut resp_body: Vec<u8> = Vec::new();
    let mut resp_headers: Vec<(String, String)> = Vec::new();
    let mut slist: *mut c_void = std::ptr::null_mut();

    let c_cainfo = crate::cli::env_var("SSL_CERT_FILE")
        .and_then(|p| CString::new(p).ok());

    unsafe {
        (c.easy_setopt)(h, 10002, c_url.as_ptr());
        (c.easy_setopt)(h, 10018, c_ua.as_ptr());
        (c.easy_setopt)(h, 13, timeout_sec.max(1) as c_long);
        (c.easy_setopt)(h, 99, 1 as c_long); // CURLOPT_NOSIGNAL
        (c.easy_setopt)(h, 64, 1 as c_long); // CURLOPT_SSL_VERIFYPEER
        (c.easy_setopt)(h, 81, 2 as c_long); // CURLOPT_SSL_VERIFYHOST (strict hostname + IP SAN)
        if let Some(ref ca) = c_cainfo {
            (c.easy_setopt)(h, 10065, ca.as_ptr()); // CURLOPT_CAINFO
        }
        (c.easy_setopt)(h, 52, if follow_redirects { 1 as c_long } else { 0 as c_long });
        (c.easy_setopt)(h, 68, 10 as c_long);

        if method.eq_ignore_ascii_case("HEAD") {
            (c.easy_setopt)(h, 44, 1 as c_long);
        } else if !method.eq_ignore_ascii_case("GET") {
            (c.easy_setopt)(h, 10036, c_method.as_ptr());
        }

        if let Some(b) = body {
            (c.easy_setopt)(h, 10015, b.as_ptr());
            (c.easy_setopt)(h, 60, b.len() as c_long);
        }

        for (k, v) in extra_headers {
            if let Ok(ch) = CString::new(format!("{k}: {v}")) {
                slist = (c.slist_append)(slist, ch.as_ptr());
            }
        }
        if !slist.is_null() {
            (c.easy_setopt)(h, 10023, slist);
        }

        (c.easy_setopt)(h, 20011, curl_write_cb as *const c_void);
        (c.easy_setopt)(h, 10001, &mut resp_body as *mut Vec<u8> as *mut c_void);
        (c.easy_setopt)(h, 20079, curl_header_cb as *const c_void);
        (c.easy_setopt)(h, 10029, &mut resp_headers as *mut Vec<(String, String)> as *mut c_void);
    }

    let rc = unsafe { (c.easy_perform)(h) };
    if !slist.is_null() {
        unsafe { (c.slist_free_all)(slist) };
    }
    if rc != 0 {
        unsafe { (c.easy_cleanup)(h) };
        if rc == 28 {
            return Err(format!("HTTPS request timed out after {}s for {url}", timeout_sec.max(1)));
        }
        return Err(format!("HTTPS request failed (curl code {rc}) for {url}"));
    }

    let mut status: c_long = 0;
    let mut eff_url_ptr: *const c_char = std::ptr::null();
    let mut t_dns: f64 = 0.0;
    let mut t_conn: f64 = 0.0;
    let mut t_app: f64 = 0.0;
    let mut t_start: f64 = 0.0;
    let mut t_total: f64 = 0.0;

    unsafe {
        (c.easy_getinfo)(h, 2097154, &mut status as *mut c_long);
        (c.easy_getinfo)(h, 1048577, &mut eff_url_ptr as *mut *const c_char);
        (c.easy_getinfo)(h, 3145732, &mut t_dns as *mut f64);
        (c.easy_getinfo)(h, 3145733, &mut t_conn as *mut f64);
        (c.easy_getinfo)(h, 3145761, &mut t_app as *mut f64);
        (c.easy_getinfo)(h, 3145745, &mut t_start as *mut f64);
        (c.easy_getinfo)(h, 3145731, &mut t_total as *mut f64);
    }

    let final_url = if !eff_url_ptr.is_null() {
        unsafe { CStr::from_ptr(eff_url_ptr) }.to_string_lossy().into_owned()
    } else {
        url.to_string()
    };

    unsafe { (c.easy_cleanup)(h) };

    Ok(crate::net::HttpResponse {
        status: status as u16,
        headers: resp_headers,
        body: resp_body,
        final_url,
        dns_ms: t_dns * 1000.0,
        connect_ms: (t_conn - t_dns).max(0.0) * 1000.0,
        tls_ms: (t_app - t_conn).max(0.0) * 1000.0,
        ttfb_ms: (t_start - t_app.max(t_conn)).max(0.0) * 1000.0,
        total_ms: t_total * 1000.0,
    })
}

// --- Optional lazy libwebp (libwebp.so.7 / libwebp.so.6) for lossy/extended WebP decoding ---

struct WebpFns {
    decode_rgba: unsafe extern "C" fn(*const u8, usize, *mut c_int, *mut c_int) -> *mut u8,
    free: unsafe extern "C" fn(*mut c_void),
}

static WEBP: AtomicPtr<WebpFns> = AtomicPtr::new(std::ptr::null_mut());

fn load_webp() -> Result<&'static WebpFns, String> {
    let p = WEBP.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = Lib::open_any(&["libwebp.so.7", "libwebp.so.6", "libwebp.so"])?;
    let s = lib.load_syms(&[b"WebPDecodeRGBA\0", b"WebPFree\0"])?;
    let fns = Box::into_raw(Box::new(unsafe {
        WebpFns {
            decode_rgba: fn_cast(s[0]),
            free: fn_cast(s[1]),
        }
    }));
    WEBP.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

pub fn libwebp_decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let f = load_webp().map_err(|_| {
        "decoding lossy/extended WebP requires libwebp (libwebp.so.7); install libwebp".to_string()
    })?;
    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let ptr = unsafe { (f.decode_rgba)(bytes.as_ptr(), bytes.len(), &mut w, &mut h) };
    if ptr.is_null() || w <= 0 || h <= 0 {
        return Err("libwebp failed to decode image".to_string());
    }
    let len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4));
    let Some(len) = len.filter(|&n| n <= MAX_IMAGE_BYTES) else {
        unsafe { (f.free)(ptr as *mut c_void) };
        return Err(format!("WebP image {w}x{h} exceeds 512 MiB allocation limit"));
    };
    let out = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    unsafe { (f.free)(ptr as *mut c_void) };
    Ok((w as u32, h as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn http_framing_detects_truncated_bodies() {
        assert!(http_response_complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", false));
        assert!(!http_response_complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel", false));
        assert!(http_response_complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", true));
        assert!(http_response_complete(b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\n", false));
        assert!(http_response_complete(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n", false));
        assert!(!http_response_complete(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n", false));
        assert!(http_response_complete(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\npartial-or-not", false));
        assert!(!http_response_complete(b"HTTP/1.1 200 OK\r\nContent-Le", false));
    }

    #[test]
    fn inflate_rejects_truncated_streams() {
        let data: Vec<u8> = (0..20000u32).map(|i| (i * 7 % 251) as u8).collect();
        let z = zlib_deflate(&data, 6, 15).unwrap();
        assert_eq!(zlib_inflate(&z, 15).unwrap(), data);
        for cut in [2usize, 10, z.len() / 2, z.len() - 5] {
            assert!(zlib_inflate(&z[..cut], 15).is_err(), "cut at {cut}/{} must fail", z.len());
        }
    }

    fn gen_self_signed(dir: &std::path::Path, cn: &str, san: &str, name: &str) -> (String, String) {
        let key = dir.join(format!("{name}.key")).to_string_lossy().into_owned();
        let crt = dir.join(format!("{name}.crt")).to_string_lossy().into_owned();
        let st = Command::new("openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                "-keyout", &key, "-out", &crt, "-days", "1",
                "-subj", &format!("/CN={cn}"),
                "-addext", &format!("subjectAltName={san}"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("openssl required for TLS unit test");
        assert!(st.success(), "openssl cert gen failed");
        (key, crt)
    }

    fn spawn_py_tls_server(key: &str, crt: &str, mode: &str) -> (std::process::Child, u16) {
        let script = r#"
import socket, ssl, sys, time
key, crt, mode = sys.argv[1], sys.argv[2], sys.argv[3]
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(crt, key)
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", 0))
srv.listen(4)
print(srv.getsockname()[1], flush=True)
srv.settimeout(10.0)
for _ in range(2):
    try:
        c, _ = srv.accept()
    except Exception:
        break
    try:
        tls = ctx.wrap_socket(c, server_side=True)
        tls.settimeout(5.0)
        _ = tls.recv(4096)
        if mode == "stall":
            time.sleep(6)
        elif mode == "stall_body":
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npart")
            time.sleep(6)
        else:
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        tls.close()
    except Exception:
        try: c.close()
        except Exception: pass
"#;
        let mut child = Command::new("python3")
            .args(["-c", script, key, crt, mode])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("python3 required for TLS unit test");
        let stdout = child.stdout.take().unwrap();
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
        let port: u16 = line.trim().parse().expect("server port");
        (child, port)
    }

    #[test]
    fn tls_timeout_and_ip_san_checks() {
        let tmp = std::env::temp_dir().join(format!("dakun_tls_ut_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let (ip_key, ip_crt) = gen_self_signed(&tmp, "127.0.0.1", "IP:127.0.0.1", "ip");
        let (dns_key, dns_crt) = gen_self_signed(&tmp, "localhost", "DNS:localhost", "dns");

        // 1. Stalled server after TLS handshake must time out cleanly.
        unsafe { std::env::set_var("SSL_CERT_FILE", &ip_crt) };
        let (mut srv, port) = spawn_py_tls_server(&ip_key, &ip_crt, "stall");
        let t0 = Instant::now();
        let res = crate::net::http_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 1, false);
        let dt = t0.elapsed();
        let _ = srv.kill();
        let _ = srv.wait();
        let err = res.err().expect("stalled TLS server must time out");
        assert!(err.to_lowercase().contains("timed out"), "unexpected error: {err}");
        assert!(dt < Duration::from_secs(4), "timeout took too long: {dt:?}");

        // 2. Stalled server mid-body must time out cleanly.
        let (mut srv, port) = spawn_py_tls_server(&ip_key, &ip_crt, "stall_body");
        let res = crate::net::http_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 1, false);
        let _ = srv.kill();
        let _ = srv.wait();
        let err = res.err().expect("mid-body stalled TLS server must time out");
        assert!(err.to_lowercase().contains("timed out"), "unexpected error: {err}");

        // 3. Matching IP SAN succeeds.
        let (mut srv, port) = spawn_py_tls_server(&ip_key, &ip_crt, "ok");
        let resp = crate::net::http_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 3, false)
            .expect("matching IP SAN should succeed");
        assert_eq!(resp.body, b"ok");
        if load_curl().is_ok() {
            let cresp = curl_https_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 3, false)
                .expect("libcurl matching IP SAN should succeed");
            assert_eq!(cresp.body, b"ok");
        }
        let _ = srv.kill();
        let _ = srv.wait();

        // 4. DNS-only cert served on IP literal MUST fail verification (OpenSSL and libcurl).
        unsafe { std::env::set_var("SSL_CERT_FILE", &dns_crt) };
        let (mut srv, port) = spawn_py_tls_server(&dns_key, &dns_crt, "ok");
        let err = crate::net::http_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 3, false)
            .err()
            .expect("IP-literal with DNS-only cert must fail");
        assert!(err.contains("verification failed"), "unexpected error: {err}");
        if load_curl().is_ok() {
            let cerr = curl_https_request("GET", &format!("https://127.0.0.1:{port}/"), &[], None, 3, false)
                .err()
                .expect("libcurl IP-literal with DNS-only cert must fail");
            assert!(cerr.contains("curl code"), "unexpected curl error: {cerr}");
        }
        let _ = srv.kill();
        let _ = srv.wait();

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
