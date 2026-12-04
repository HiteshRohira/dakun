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
    pub fn open(path: &str) -> Result<Self, String> {
        let cpath = CString::new(path).map_err(|_| "invalid dylib path".to_string())?;
        let h = unsafe { dlopen(cpath.as_ptr(), RTLD_LAZY) };
        if h.is_null() {
            Err(format!("failed to dlopen {path}"))
        } else {
            Ok(Self(h))
        }
    }

    pub unsafe fn sym<T>(&self, name: &[u8]) -> Result<T, String> {
        let p = unsafe { dlsym(self.0, name.as_ptr() as *const c_char) };
        if p.is_null() {
            let s = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
            return Err(format!("missing symbol {s}"));
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }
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
    let lib = Lib::open("/usr/lib/libz.1.dylib")?;
    let fns = Box::into_raw(Box::new(unsafe {
        ZlibFns {
            inflate_init2: lib.sym(b"inflateInit2_\0")?,
            inflate: lib.sym(b"inflate\0")?,
            inflate_end: lib.sym(b"inflateEnd\0")?,
            deflate_init2: lib.sym(b"deflateInit2_\0")?,
            deflate: lib.sym(b"deflate\0")?,
            deflate_end: lib.sym(b"deflateEnd\0")?,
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

fn curl() -> Result<&'static CurlFns, String> {
    let p = CURL.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = Lib::open("/usr/lib/libcurl.4.dylib")?;
    let fns = Box::into_raw(Box::new(unsafe {
        CurlFns {
            easy_init: lib.sym(b"curl_easy_init\0")?,
            easy_cleanup: lib.sym(b"curl_easy_cleanup\0")?,
            easy_perform: lib.sym(b"curl_easy_perform\0")?,
            easy_setopt: lib.sym(b"curl_easy_setopt\0")?,
            easy_getinfo: lib.sym(b"curl_easy_getinfo\0")?,
            slist_append: lib.sym(b"curl_slist_append\0")?,
            slist_free_all: lib.sym(b"curl_slist_free_all\0")?,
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

struct ImageIoFns {
    cf_data_create: unsafe extern "C" fn(*const c_void, *const u8, isize) -> *const c_void,
    cf_data_create_mutable: unsafe extern "C" fn(*const c_void, isize) -> *mut c_void,
    cf_data_get_length: unsafe extern "C" fn(*const c_void) -> isize,
    cf_data_get_byte_ptr: unsafe extern "C" fn(*const c_void) -> *const u8,
    cf_string_create: unsafe extern "C" fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void,
    cf_release: unsafe extern "C" fn(*const c_void),

    cg_color_space_rgb: unsafe extern "C" fn() -> *const c_void,
    cg_color_space_release: unsafe extern "C" fn(*const c_void),
    cg_image_get_width: unsafe extern "C" fn(*const c_void) -> usize,
    cg_image_get_height: unsafe extern "C" fn(*const c_void) -> usize,
    cg_image_release: unsafe extern "C" fn(*const c_void),
    cg_bitmap_ctx_create: unsafe extern "C" fn(*mut u8, usize, usize, usize, usize, *const c_void, u32) -> *const c_void,
    cg_bitmap_ctx_create_image: unsafe extern "C" fn(*const c_void) -> *const c_void,
    cg_ctx_draw_image: unsafe extern "C" fn(*const c_void, CGRect, *const c_void),
    cg_ctx_release: unsafe extern "C" fn(*const c_void),

    iio_src_create: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
    iio_src_create_image: unsafe extern "C" fn(*const c_void, usize, *const c_void) -> *const c_void,
    iio_dest_create: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *const c_void) -> *const c_void,
    iio_dest_add: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void),
    iio_dest_finalize: unsafe extern "C" fn(*const c_void) -> u8,
}

static IIO: AtomicPtr<ImageIoFns> = AtomicPtr::new(std::ptr::null_mut());

fn iio() -> Result<&'static ImageIoFns, String> {
    let p = IIO.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let cf = Lib::open("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")?;
    let cg = Lib::open("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")?;
    let io = Lib::open("/System/Library/Frameworks/ImageIO.framework/ImageIO")?;
    let fns = Box::into_raw(Box::new(unsafe {
        ImageIoFns {
            cf_data_create: cf.sym(b"CFDataCreate\0")?,
            cf_data_create_mutable: cf.sym(b"CFDataCreateMutable\0")?,
            cf_data_get_length: cf.sym(b"CFDataGetLength\0")?,
            cf_data_get_byte_ptr: cf.sym(b"CFDataGetBytePtr\0")?,
            cf_string_create: cf.sym(b"CFStringCreateWithBytes\0")?,
            cf_release: cf.sym(b"CFRelease\0")?,

            cg_color_space_rgb: cg.sym(b"CGColorSpaceCreateDeviceRGB\0")?,
            cg_color_space_release: cg.sym(b"CGColorSpaceRelease\0")?,
            cg_image_get_width: cg.sym(b"CGImageGetWidth\0")?,
            cg_image_get_height: cg.sym(b"CGImageGetHeight\0")?,
            cg_image_release: cg.sym(b"CGImageRelease\0")?,
            cg_bitmap_ctx_create: cg.sym(b"CGBitmapContextCreate\0")?,
            cg_bitmap_ctx_create_image: cg.sym(b"CGBitmapContextCreateImage\0")?,
            cg_ctx_draw_image: cg.sym(b"CGContextDrawImage\0")?,
            cg_ctx_release: cg.sym(b"CGContextRelease\0")?,

            iio_src_create: io.sym(b"CGImageSourceCreateWithData\0")?,
            iio_src_create_image: io.sym(b"CGImageSourceCreateImageAtIndex\0")?,
            iio_dest_create: io.sym(b"CGImageDestinationCreateWithData\0")?,
            iio_dest_add: io.sym(b"CGImageDestinationAddImage\0")?,
            iio_dest_finalize: io.sym(b"CGImageDestinationFinalize\0")?,
        }
    }));
    IIO.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

/// Decode any image format supported by Apple ImageIO (JPEG, WebP, PNG, GIF, BMP, ICO, TIFF, HEIC) into straight RGBA8.
pub fn imageio_decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let f = iio()?;
    unsafe {
        let cf_data = (f.cf_data_create)(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        if cf_data.is_null() {
            return Err("CFDataCreate failed".to_string());
        }
        let src = (f.iio_src_create)(cf_data, std::ptr::null());
        (f.cf_release)(cf_data);
        if src.is_null() {
            return Err("CGImageSourceCreateWithData failed".to_string());
        }
        let cg_img = (f.iio_src_create_image)(src, 0, std::ptr::null());
        (f.cf_release)(src);
        if cg_img.is_null() {
            return Err("unsupported or corrupt image data".to_string());
        }
        let w = (f.cg_image_get_width)(cg_img);
        let h = (f.cg_image_get_height)(cg_img);
        if w == 0 || h == 0 {
            (f.cg_image_release)(cg_img);
            return Err("empty image".to_string());
        }
        let mut rgba = vec![0u8; w * h * 4];
        let cs = (f.cg_color_space_rgb)();
        // kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (4 << 12 = 0x4000)
        let ctx = (f.cg_bitmap_ctx_create)(rgba.as_mut_ptr(), w, h, 8, w * 4, cs, 1 | 0x4000);
        (f.cg_color_space_release)(cs);
        if ctx.is_null() {
            (f.cg_image_release)(cg_img);
            return Err("CGBitmapContextCreate failed".to_string());
        }
        (f.cg_ctx_draw_image)(ctx, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, cg_img);
        (f.cg_ctx_release)(ctx);
        (f.cg_image_release)(cg_img);

        // Un-premultiply alpha for pixels where 0 < a < 255
        for px in rgba.chunks_exact_mut(4) {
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
    let f = iio()?;
    let mut premul = rgba.to_vec();
    if opaque {
        for px in premul.chunks_exact_mut(4) {
            px[3] = 255;
        }
    } else {
        for px in premul.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a < 255 {
                px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
            }
        }
    }

    unsafe {
        let cs = (f.cg_color_space_rgb)();
        let bitmap_info = if opaque { 5 | 0x4000 } else { 1 | 0x4000 }; // kCGImageAlphaNoneSkipLast (5) vs PremultipliedLast (1)
        let ctx = (f.cg_bitmap_ctx_create)(premul.as_mut_ptr(), w as usize, h as usize, 8, w as usize * 4, cs, bitmap_info);
        (f.cg_color_space_release)(cs);
        if ctx.is_null() {
            return Err("CGBitmapContextCreate failed".to_string());
        }
        let cg_img = (f.cg_bitmap_ctx_create_image)(ctx);
        (f.cg_ctx_release)(ctx);
        if cg_img.is_null() {
            return Err("CGBitmapContextCreateImage failed".to_string());
        }
        let out_data = (f.cf_data_create_mutable)(std::ptr::null(), 0);
        let cf_uti = (f.cf_string_create)(std::ptr::null(), uti.as_ptr(), uti.len() as isize, 0x0800_0100, 0);
        let dest = (f.iio_dest_create)(out_data, cf_uti, 1, std::ptr::null());
        (f.cf_release)(cf_uti);
        if dest.is_null() {
            (f.cf_release)(out_data);
            (f.cg_image_release)(cg_img);
            return Err(format!("CGImageDestinationCreateWithData failed for {uti}"));
        }
        (f.iio_dest_add)(dest, cg_img, std::ptr::null());
        let ok = (f.iio_dest_finalize)(dest);
        (f.cf_release)(dest);
        (f.cg_image_release)(cg_img);
        if ok == 0 {
            (f.cf_release)(out_data);
            return Err(format!("CGImageDestinationFinalize failed for {uti}"));
        }
        let len = (f.cf_data_get_length)(out_data) as usize;
        let ptr = (f.cf_data_get_byte_ptr)(out_data);
        let res = if len > 0 && !ptr.is_null() {
            std::slice::from_raw_parts(ptr, len).to_vec()
        } else {
            Vec::new()
        };
        (f.cf_release)(out_data);
        Ok(res)
    }
}
