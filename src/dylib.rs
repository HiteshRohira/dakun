//! Lazy dynamic library loader for macOS (zero LC_LOAD_DYLIB framework startup tax!).
//! Only /usr/lib/libSystem.B.dylib is linked at process start; zlib, libcurl, CoreFoundation,
//! CoreGraphics, and ImageIO are loaded on demand via dlopen only by commands that need them.

#![cfg(target_os = "macos")]

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

const RTLD_LAZY: c_int = 0x1;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub struct Lib(*mut c_void);
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

impl Lib {
    #[inline(never)]
    pub fn open(path: &str) -> Result<Self, String> {
        let cpath = CString::new(path).map_err(|_| "invalid dylib path".to_string())?;
        let h = unsafe { dlopen(cpath.as_ptr(), RTLD_LAZY) };
        if h.is_null() {
            let mut msg = String::from("failed to dlopen ");
            msg.push_str(path);
            Err(msg)
        } else {
            Ok(Self(h))
        }
    }

    /// Resolve NUL-separated symbol names in `packed` into `out` (every resolved pointer is non-null).
    #[inline(never)]
    pub fn load_packed(&self, packed: &[u8], out: &mut [*mut c_void]) -> Result<(), String> {
        let mut idx = 0;
        let mut start = 0;
        while idx < out.len() && start < packed.len() {
            let p = unsafe { dlsym(self.0, packed.as_ptr().add(start) as *const c_char) };
            if p.is_null() {
                return Err("missing dylib symbol".to_string());
            }
            out[idx] = p;
            idx += 1;
            while start < packed.len() && packed[start] != 0 {
                start += 1;
            }
            start += 1;
        }
        if idx != out.len() {
            return Err("symbol table mismatch".to_string());
        }
        Ok(())
    }
}

/// Lazily load and cache a `#[repr(C)]` table of function/data pointers from a single dylib.
#[inline(never)]
pub fn load_cached_table(
    slot: &AtomicPtr<c_void>,
    paths: &[&str],
    packed_syms: &[u8],
    count: usize,
) -> Result<*const c_void, String> {
    let p = slot.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(p);
    }
    let mut lib_res = Err(String::new());
    for &path in paths {
        lib_res = Lib::open(path);
        if lib_res.is_ok() {
            break;
        }
    }
    let lib = lib_res?;
    let mut table = vec![std::ptr::null_mut::<c_void>(); count].into_boxed_slice();
    lib.load_packed(packed_syms, &mut table)?;
    let raw = Box::into_raw(table) as *mut c_void;
    match slot.compare_exchange(std::ptr::null_mut(), raw, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Ok(raw),
        Err(existing) => {
            let _ = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(raw as *mut *mut c_void, count)) };
            Ok(existing)
        }
    }
}

/// Shared lazy CoreFoundation API + helpers (used by ImageIO, CoreGraphics, Accessibility, and Security).
#[repr(C)]
pub struct CfFns {
    pub data_create: unsafe extern "C" fn(*const c_void, *const u8, isize) -> *const c_void,
    pub data_create_mutable: unsafe extern "C" fn(*const c_void, isize) -> *mut c_void,
    pub data_get_length: unsafe extern "C" fn(*const c_void) -> isize,
    pub data_get_byte_ptr: unsafe extern "C" fn(*const c_void) -> *const u8,
    pub str_create: unsafe extern "C" fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void,
    pub str_get_cstr: unsafe extern "C" fn(*const c_void, *mut u8, isize, u32) -> u8,
    pub dict_get: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
    pub array_count: unsafe extern "C" fn(*const c_void) -> isize,
    pub array_at: unsafe extern "C" fn(*const c_void, isize) -> *const c_void,
    pub num_get_val: unsafe extern "C" fn(*const c_void, isize, *mut c_void) -> u8,
    pub url_from_fs: unsafe extern "C" fn(*const c_void, *const u8, isize, u8) -> *const c_void,
    pub release: unsafe extern "C" fn(*const c_void),
    pub bool_true_ptr: *const *const c_void,
}

const _: () = assert!(std::mem::size_of::<CfFns>() == 13 * std::mem::size_of::<*mut c_void>());

static CF_API: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn cf() -> Result<&'static CfFns, String> {
    let p = load_cached_table(
        &CF_API,
        &["/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation"],
        b"CFDataCreate\0CFDataCreateMutable\0CFDataGetLength\0CFDataGetBytePtr\0\
CFStringCreateWithBytes\0CFStringGetCString\0CFDictionaryGetValue\0\
CFArrayGetCount\0CFArrayGetValueAtIndex\0CFNumberGetValue\0\
CFURLCreateFromFileSystemRepresentation\0CFRelease\0kCFBooleanTrue\0",
        13,
    )?;
    Ok(unsafe { &*(p as *const CfFns) })
}

const K_CF_UTF8: u32 = 0x0800_0100;
const K_CF_NUM_SINT64: isize = 4;
const K_CF_NUM_FLOAT64: isize = 6;

impl CfFns {
    #[inline(never)]
    pub fn cf_str(&self, s: &str) -> *const c_void {
        unsafe { (self.str_create)(std::ptr::null(), s.as_ptr(), s.len() as isize, K_CF_UTF8, 0) }
    }

    #[inline(never)]
    pub fn read_str(&self, ptr: *const c_void) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut buf = [0u8; 512];
        if unsafe { (self.str_get_cstr)(ptr, buf.as_mut_ptr(), buf.len() as isize, K_CF_UTF8) } == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }

    #[inline(never)]
    pub fn read_i64(&self, ptr: *const c_void) -> Option<i64> {
        if ptr.is_null() {
            return None;
        }
        let mut out = 0i64;
        let ok = unsafe { (self.num_get_val)(ptr, K_CF_NUM_SINT64, (&mut out as *mut i64).cast()) };
        (ok != 0).then_some(out)
    }

    #[inline(never)]
    pub fn read_f64(&self, ptr: *const c_void) -> Option<f64> {
        if ptr.is_null() {
            return None;
        }
        let mut out = 0.0f64;
        let ok = unsafe { (self.num_get_val)(ptr, K_CF_NUM_FLOAT64, (&mut out as *mut f64).cast()) };
        (ok != 0).then_some(out)
    }

    #[inline(never)]
    pub fn release_all(&self, ptrs: &[*const c_void]) {
        for &p in ptrs {
            if !p.is_null() {
                unsafe { (self.release)(p) };
            }
        }
    }
}

/// Extract a UTF-8 string up to the first NUL byte in `buf`.
pub fn cstr_from_buf(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// Extract a lossy UTF-8 `String` up to the first NUL byte in `buf`.
pub fn cstr_lossy(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Shared `libproc::proc_listallpids` wrapper (used by `screen` and `sys`).
#[inline(never)]
pub fn list_all_pids() -> Vec<i32> {
    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
    }
    let est = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if est <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; (est as usize) + 128];
    let count = unsafe {
        proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<i32>()) as c_int,
        )
    };
    if count <= 0 {
        return Vec::new();
    }
    pids.truncate((count as usize).min(pids.len()));
    pids
}

// --- Lazy /usr/lib/libz.1.dylib (replaces miniz_oxide / flate2 / zlib-rs on macOS) ---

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

#[repr(C)]
struct ZlibFns {
    inflate_init2: unsafe extern "C" fn(*mut ZStream, c_int, *const c_char, c_int) -> c_int,
    inflate: unsafe extern "C" fn(*mut ZStream, c_int) -> c_int,
    inflate_end: unsafe extern "C" fn(*mut ZStream) -> c_int,
    deflate_init2: unsafe extern "C" fn(*mut ZStream, c_int, c_int, c_int, c_int, c_int, *const c_char, c_int) -> c_int,
    deflate: unsafe extern "C" fn(*mut ZStream, c_int) -> c_int,
    deflate_end: unsafe extern "C" fn(*mut ZStream) -> c_int,
}

const _: () = assert!(std::mem::size_of::<ZlibFns>() == 6 * std::mem::size_of::<*mut c_void>());

static ZLIB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn zlib() -> Result<&'static ZlibFns, String> {
    let p = load_cached_table(
        &ZLIB,
        &["/usr/lib/libz.1.dylib"],
        b"inflateInit2_\0inflate\0inflateEnd\0deflateInit2_\0deflate\0deflateEnd\0",
        6,
    )?;
    Ok(unsafe { &*(p as *const ZlibFns) })
}

const Z_OK: c_int = 0;
const Z_STREAM_END: c_int = 1;
const Z_NO_FLUSH: c_int = 0;
const Z_FINISH: c_int = 4;
const Z_DEFLATED: c_int = 8;
const Z_DEFAULT_STRATEGY: c_int = 0;
const ZLIB_VER: *const c_char = c"1.2.12".as_ptr();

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

/// Decompress raw deflate (`window_bits = -15`), zlib (`15`), or gzip (`31`).
pub fn zlib_inflate(input: &[u8], window_bits: c_int) -> Result<Vec<u8>, String> {
    let z = zlib()?;
    let mut strm = zero_zstream();
    let rc = unsafe { (z.inflate_init2)(&mut strm, window_bits, ZLIB_VER, std::mem::size_of::<ZStream>() as c_int) };
    if rc != Z_OK {
        return Err(format!("zlib inflateInit2 failed: {rc}"));
    }
    let mut out = Vec::with_capacity((input.len() * 3).max(256));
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
            unsafe { (z.inflate_end)(&mut strm) };
            return Ok(out);
        }
    }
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

// --- Lazy /usr/lib/libcurl.4.dylib for HTTPS (eliminates Security.framework + native-tls) ---

#[repr(C)]
struct CurlFns {
    easy_init: unsafe extern "C" fn() -> *mut c_void,
    easy_cleanup: unsafe extern "C" fn(*mut c_void),
    easy_perform: unsafe extern "C" fn(*mut c_void) -> c_int,
    easy_setopt: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
    easy_getinfo: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
    slist_append: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    slist_free_all: unsafe extern "C" fn(*mut c_void),
}

const _: () = assert!(std::mem::size_of::<CurlFns>() == 7 * std::mem::size_of::<*mut c_void>());

static CURL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn curl() -> Result<&'static CurlFns, String> {
    let p = load_cached_table(
        &CURL,
        &["/usr/lib/libcurl.4.dylib"],
        b"curl_easy_init\0curl_easy_cleanup\0curl_easy_perform\0curl_easy_setopt\0\
curl_easy_getinfo\0curl_slist_append\0curl_slist_free_all\0",
        7,
    )?;
    Ok(unsafe { &*(p as *const CurlFns) })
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
            // New response after redirect: reset headers to final response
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
    let c = curl()?;
    let h = unsafe { (c.easy_init)() };
    if h.is_null() {
        return Err("curl_easy_init failed".to_string());
    }

    let c_url = CString::new(url).map_err(|_| "invalid URL".to_string())?;
    let c_method = CString::new(method).map_err(|_| "invalid method".to_string())?;
    let c_ua = CString::new("dakun/0.1").unwrap();

    let mut resp_body: Vec<u8> = Vec::new();
    let mut resp_headers: Vec<(String, String)> = Vec::new();
    let mut slist: *mut c_void = std::ptr::null_mut();

    unsafe {
        (c.easy_setopt)(h, 10002, c_url.as_ptr()); // CURLOPT_URL
        (c.easy_setopt)(h, 10018, c_ua.as_ptr()); // CURLOPT_USERAGENT
        (c.easy_setopt)(h, 13, timeout_sec.max(1) as c_long); // CURLOPT_TIMEOUT
        (c.easy_setopt)(h, 99, 1 as c_long); // CURLOPT_NOSIGNAL
        (c.easy_setopt)(h, 52, if follow_redirects { 1 as c_long } else { 0 as c_long }); // CURLOPT_FOLLOWLOCATION
        (c.easy_setopt)(h, 68, 10 as c_long); // CURLOPT_MAXREDIRS

        if method.eq_ignore_ascii_case("HEAD") {
            (c.easy_setopt)(h, 44, 1 as c_long); // CURLOPT_NOBODY
        } else if !method.eq_ignore_ascii_case("GET") {
            (c.easy_setopt)(h, 10036, c_method.as_ptr()); // CURLOPT_CUSTOMREQUEST
        }

        if let Some(b) = body {
            (c.easy_setopt)(h, 10015, b.as_ptr()); // CURLOPT_POSTFIELDS
            (c.easy_setopt)(h, 60, b.len() as c_long); // CURLOPT_POSTFIELDSIZE
        }

        for (k, v) in extra_headers {
            if let Ok(ch) = CString::new(format!("{k}: {v}")) {
                slist = (c.slist_append)(slist, ch.as_ptr());
            }
        }
        if !slist.is_null() {
            (c.easy_setopt)(h, 10023, slist); // CURLOPT_HTTPHEADER
        }

        (c.easy_setopt)(h, 20011, curl_write_cb as *const c_void); // CURLOPT_WRITEFUNCTION
        (c.easy_setopt)(h, 10001, &mut resp_body as *mut Vec<u8> as *mut c_void); // CURLOPT_WRITEDATA
        (c.easy_setopt)(h, 20079, curl_header_cb as *const c_void); // CURLOPT_HEADERFUNCTION
        (c.easy_setopt)(h, 10029, &mut resp_headers as *mut Vec<(String, String)> as *mut c_void); // CURLOPT_HEADERDATA
    }

    let rc = unsafe { (c.easy_perform)(h) };
    if !slist.is_null() {
        unsafe { (c.slist_free_all)(slist) };
    }
    if rc != 0 {
        unsafe { (c.easy_cleanup)(h) };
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
        (c.easy_getinfo)(h, 2097154, &mut status as *mut c_long); // CURLINFO_RESPONSE_CODE
        (c.easy_getinfo)(h, 1048577, &mut eff_url_ptr as *mut *const c_char); // CURLINFO_EFFECTIVE_URL
        (c.easy_getinfo)(h, 3145732, &mut t_dns as *mut f64); // NAMELOOKUP_TIME
        (c.easy_getinfo)(h, 3145733, &mut t_conn as *mut f64); // CONNECT_TIME
        (c.easy_getinfo)(h, 3145761, &mut t_app as *mut f64); // APPCONNECT_TIME
        (c.easy_getinfo)(h, 3145745, &mut t_start as *mut f64); // STARTTRANSFER_TIME
        (c.easy_getinfo)(h, 3145731, &mut t_total as *mut f64); // TOTAL_TIME
    }

    let final_url = if !eff_url_ptr.is_null() {
        unsafe { CStr::from_ptr(eff_url_ptr) }.to_string_lossy().into_owned()
    } else {
        url.to_string()
    };

    unsafe { (c.easy_cleanup)(h) };

    let dns_ms = t_dns * 1000.0;
    let connect_ms = (t_conn - t_dns).max(0.0) * 1000.0;
    let tls_ms = (t_app - t_conn).max(0.0) * 1000.0;
    let ttfb_ms = (t_start - t_app.max(t_conn)).max(0.0) * 1000.0;
    let total_ms = t_total * 1000.0;

    Ok(crate::net::HttpResponse {
        status: status as u16,
        headers: resp_headers,
        body: resp_body,
        final_url,
        dns_ms,
        connect_ms,
        tls_ms,
        ttfb_ms,
        total_ms,
    })
}

// --- Lazy ImageIO + CoreGraphics + CoreFoundation for JPEG/WebP/GIF/BMP/TIFF/HEIC ---

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[repr(C)]
struct CgImgFns {
    color_space_rgb: unsafe extern "C" fn() -> *const c_void,
    color_space_release: unsafe extern "C" fn(*const c_void),
    image_get_width: unsafe extern "C" fn(*const c_void) -> usize,
    image_get_height: unsafe extern "C" fn(*const c_void) -> usize,
    image_release: unsafe extern "C" fn(*const c_void),
    bitmap_ctx_create: unsafe extern "C" fn(*mut u8, usize, usize, usize, usize, *const c_void, u32) -> *const c_void,
    bitmap_ctx_create_image: unsafe extern "C" fn(*const c_void) -> *const c_void,
    ctx_draw_image: unsafe extern "C" fn(*const c_void, CGRect, *const c_void),
    ctx_release: unsafe extern "C" fn(*const c_void),
}

const _: () = assert!(std::mem::size_of::<CgImgFns>() == 9 * std::mem::size_of::<*mut c_void>());

#[repr(C)]
struct IoFns {
    src_create: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
    src_create_image: unsafe extern "C" fn(*const c_void, usize, *const c_void) -> *const c_void,
    dest_create: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *const c_void) -> *const c_void,
    dest_add: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void),
    dest_finalize: unsafe extern "C" fn(*const c_void) -> u8,
}

const _: () = assert!(std::mem::size_of::<IoFns>() == 5 * std::mem::size_of::<*mut c_void>());

static CG_IMG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static IO_API: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn iio() -> Result<(&'static CfFns, &'static CgImgFns, &'static IoFns), String> {
    let c = cf()?;
    let g = load_cached_table(
        &CG_IMG,
        &["/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics"],
        b"CGColorSpaceCreateDeviceRGB\0CGColorSpaceRelease\0CGImageGetWidth\0CGImageGetHeight\0\
CGImageRelease\0CGBitmapContextCreate\0CGBitmapContextCreateImage\0CGContextDrawImage\0CGContextRelease\0",
        9,
    )?;
    let o = load_cached_table(
        &IO_API,
        &["/System/Library/Frameworks/ImageIO.framework/ImageIO"],
        b"CGImageSourceCreateWithData\0CGImageSourceCreateImageAtIndex\0\
CGImageDestinationCreateWithData\0CGImageDestinationAddImage\0CGImageDestinationFinalize\0",
        5,
    )?;
    Ok((c, unsafe { &*(g as *const CgImgFns) }, unsafe { &*(o as *const IoFns) }))
}

/// Decode any image format supported by Apple ImageIO (JPEG, WebP, PNG, GIF, BMP, ICO, TIFF, HEIC) into straight RGBA8.
pub fn imageio_decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let (c, g, o) = iio()?;
    unsafe {
        let cf_data = (c.data_create)(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        if cf_data.is_null() {
            return Err("CFDataCreate failed".to_string());
        }
        let src = (o.src_create)(cf_data, std::ptr::null());
        (c.release)(cf_data);
        if src.is_null() {
            return Err("CGImageSourceCreateWithData failed".to_string());
        }
        let cg_img = (o.src_create_image)(src, 0, std::ptr::null());
        (c.release)(src);
        if cg_img.is_null() {
            return Err("unsupported or corrupt image data".to_string());
        }
        let w = (g.image_get_width)(cg_img);
        let h = (g.image_get_height)(cg_img);
        if w == 0 || h == 0 {
            (g.image_release)(cg_img);
            return Err("empty image".to_string());
        }
        let mut rgba = vec![0u8; w * h * 4];
        let cs = (g.color_space_rgb)();
        // kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (4 << 12 = 0x4000)
        let ctx = (g.bitmap_ctx_create)(rgba.as_mut_ptr(), w, h, 8, w * 4, cs, 1 | 0x4000);
        (g.color_space_release)(cs);
        if ctx.is_null() {
            (g.image_release)(cg_img);
            return Err("CGBitmapContextCreate failed".to_string());
        }
        (g.ctx_draw_image)(ctx, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, cg_img);
        (g.ctx_release)(ctx);
        (g.image_release)(cg_img);

        // Un-premultiply alpha for pixels where 0 < a < 255
        for px in rgba.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
                px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
                px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
        Ok((w as u32, h as u32, rgba))
    }
}

/// Encode straight RGBA8 into a format supported by Apple ImageIO (e.g. "public.jpeg", "public.png", "com.compuserve.gif", "com.microsoft.bmp").
pub fn imageio_encode(w: u32, h: u32, rgba: &[u8], uti: &str, opaque: bool) -> Result<Vec<u8>, String> {
    let (c, g, o) = iio()?;
    let mut premul = rgba.to_vec();
    if opaque {
        for px in premul.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    } else {
        for px in premul.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            if a < 255 {
                px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
            }
        }
    }

    unsafe {
        let cs = (g.color_space_rgb)();
        let bitmap_info = if opaque { 5 | 0x4000 } else { 1 | 0x4000 }; // kCGImageAlphaNoneSkipLast (5) vs PremultipliedLast (1)
        let ctx = (g.bitmap_ctx_create)(premul.as_mut_ptr(), w as usize, h as usize, 8, w as usize * 4, cs, bitmap_info);
        (g.color_space_release)(cs);
        if ctx.is_null() {
            return Err("CGBitmapContextCreate failed".to_string());
        }
        let cg_img = (g.bitmap_ctx_create_image)(ctx);
        (g.ctx_release)(ctx);
        if cg_img.is_null() {
            return Err("CGBitmapContextCreateImage failed".to_string());
        }
        let out_data = (c.data_create_mutable)(std::ptr::null(), 0);
        let cf_uti = c.cf_str(uti);
        let dest = (o.dest_create)(out_data, cf_uti, 1, std::ptr::null());
        (c.release)(cf_uti);
        if dest.is_null() {
            (c.release)(out_data);
            (g.image_release)(cg_img);
            return Err(format!("CGImageDestinationCreateWithData failed for {uti}"));
        }
        (o.dest_add)(dest, cg_img, std::ptr::null());
        let ok = (o.dest_finalize)(dest);
        (c.release)(dest);
        (g.image_release)(cg_img);
        if ok == 0 {
            (c.release)(out_data);
            return Err(format!("CGImageDestinationFinalize failed for {uti}"));
        }
        let len = (c.data_get_length)(out_data) as usize;
        let ptr = (c.data_get_byte_ptr)(out_data);
        let res = if len > 0 && !ptr.is_null() {
            std::slice::from_raw_parts(ptr, len).to_vec()
        } else {
            Vec::new()
        };
        (c.release)(out_data);
        Ok(res)
    }
}
