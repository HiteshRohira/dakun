//! Lazy Windows OS API loaders (WinHTTP for HTTPS, WIC via COM for images).
//! Keeps startup fast and binary small by loading system DLLs only when needed.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Instant;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut u8;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
}

struct WinLib(*mut c_void);

impl WinLib {
    fn open(name: &[u8]) -> Result<Self, String> {
        let h = unsafe { LoadLibraryA(name.as_ptr()) };
        if h.is_null() {
            let s = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
            Err(format!("LoadLibraryA({s}) failed: error {}", unsafe { GetLastError() }))
        } else {
            Ok(Self(h))
        }
    }

    unsafe fn sym<T>(&self, name: &[u8]) -> Result<T, String> {
        let p = unsafe { GetProcAddress(self.0, name.as_ptr()) };
        if p.is_null() {
            let s = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
            return Err(format!("missing symbol {s}"));
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }
}

#[inline(never)]
fn win_err(ctx: &str) -> String {
    format!("{ctx} (error {})", unsafe { GetLastError() })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ============================================================================
// Lazy WinHTTP (winhttp.dll) for HTTPS — replaces native-tls + schannel
// ============================================================================

struct WinHttpFns {
    open: unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> *mut c_void,
    set_timeouts: unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32) -> i32,
    connect: unsafe extern "system" fn(*mut c_void, *const u16, u16, u32) -> *mut c_void,
    open_request: unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        *const *const u16,
        u32,
    ) -> *mut c_void,
    set_option: unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32,
    query_option: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *mut u32) -> i32,
    add_headers: unsafe extern "system" fn(*mut c_void, *const u16, u32, u32) -> i32,
    set_callback: unsafe extern "system" fn(*mut c_void, *const c_void, u32, usize) -> *const c_void,
    send_request: unsafe extern "system" fn(*mut c_void, *const u16, u32, *const c_void, u32, u32, usize) -> i32,
    receive_response: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    query_headers: unsafe extern "system" fn(*mut c_void, u32, *const u16, *mut c_void, *mut u32, *mut u32) -> i32,
    query_data_avail: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    read_data: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32,
    close_handle: unsafe extern "system" fn(*mut c_void) -> i32,
}

static WINHTTP: AtomicPtr<WinHttpFns> = AtomicPtr::new(std::ptr::null_mut());

fn winhttp() -> Result<&'static WinHttpFns, String> {
    let p = WINHTTP.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = WinLib::open(b"winhttp.dll\0")?;
    let fns = Box::into_raw(Box::new(unsafe {
        WinHttpFns {
            open: lib.sym(b"WinHttpOpen\0")?,
            set_timeouts: lib.sym(b"WinHttpSetTimeouts\0")?,
            connect: lib.sym(b"WinHttpConnect\0")?,
            open_request: lib.sym(b"WinHttpOpenRequest\0")?,
            set_option: lib.sym(b"WinHttpSetOption\0")?,
            query_option: lib.sym(b"WinHttpQueryOption\0")?,
            add_headers: lib.sym(b"WinHttpAddRequestHeaders\0")?,
            set_callback: lib.sym(b"WinHttpSetStatusCallback\0")?,
            send_request: lib.sym(b"WinHttpSendRequest\0")?,
            receive_response: lib.sym(b"WinHttpReceiveResponse\0")?,
            query_headers: lib.sym(b"WinHttpQueryHeaders\0")?,
            query_data_avail: lib.sym(b"WinHttpQueryDataAvailable\0")?,
            read_data: lib.sym(b"WinHttpReadData\0")?,
            close_handle: lib.sym(b"WinHttpCloseHandle\0")?,
        }
    }));
    WINHTTP.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

struct WinHttpTiming {
    dns_start: Option<Instant>,
    dns_end: Option<Instant>,
    conn_start: Option<Instant>,
    conn_end: Option<Instant>,
    sending_req: Option<Instant>,
    req_sent: Option<Instant>,
    resp_recv: Option<Instant>,
}

const WINHTTP_CALLBACK_STATUS_RESOLVING_NAME: u32 = 0x0000_0001;
const WINHTTP_CALLBACK_STATUS_NAME_RESOLVED: u32 = 0x0000_0002;
const WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER: u32 = 0x0000_0004;
const WINHTTP_CALLBACK_STATUS_CONNECTED_TO_SERVER: u32 = 0x0000_0008;
const WINHTTP_CALLBACK_STATUS_SENDING_REQUEST: u32 = 0x0000_0010;
const WINHTTP_CALLBACK_STATUS_REQUEST_SENT: u32 = 0x0000_0020;
const WINHTTP_CALLBACK_STATUS_RECEIVING_RESPONSE: u32 = 0x0000_0040;
const WINHTTP_CALLBACK_STATUS_RESPONSE_RECEIVED: u32 = 0x0000_0080;

unsafe extern "system" fn winhttp_status_cb(
    _h_internet: *mut c_void,
    dw_context: usize,
    dw_status: u32,
    _info: *mut c_void,
    _info_len: u32,
) {
    if dw_context == 0 {
        return;
    }
    let t = unsafe { &mut *(dw_context as *mut WinHttpTiming) };
    let now = Instant::now();
    match dw_status {
        WINHTTP_CALLBACK_STATUS_RESOLVING_NAME => {
            if t.dns_start.is_none() {
                t.dns_start = Some(now);
            }
        }
        WINHTTP_CALLBACK_STATUS_NAME_RESOLVED => {
            if t.dns_end.is_none() {
                t.dns_end = Some(now);
            }
        }
        WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER => {
            if t.conn_start.is_none() {
                t.conn_start = Some(now);
            }
        }
        WINHTTP_CALLBACK_STATUS_CONNECTED_TO_SERVER => {
            if t.conn_end.is_none() {
                t.conn_end = Some(now);
            }
        }
        WINHTTP_CALLBACK_STATUS_SENDING_REQUEST => {
            if t.sending_req.is_none() {
                t.sending_req = Some(now);
            }
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_SENT => {
            t.req_sent = Some(now);
        }
        WINHTTP_CALLBACK_STATUS_RECEIVING_RESPONSE | WINHTTP_CALLBACK_STATUS_RESPONSE_RECEIVED => {
            if t.resp_recv.is_none() {
                t.resp_recv = Some(now);
            }
        }
        _ => {}
    }
}

struct WinHttpHandle {
    f: &'static WinHttpFns,
    h: *mut c_void,
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe { (self.f.close_handle)(self.h) };
        }
    }
}

fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("URL must start with http:// or https://: '{url}'"));
    };
    let (host_port, path) = match rest.find(|c| c == '/' || c == '?') {
        Some(idx) => {
            let p = &rest[idx..];
            if p.starts_with('?') {
                (&rest[..idx], format!("/{p}"))
            } else {
                (&rest[..idx], p.to_string())
            }
        }
        None => (rest, "/".to_string()),
    };
    let (host, port) = if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(pn) = p.parse::<u16>() {
            (h.to_string(), pn)
        } else {
            (host_port.to_string(), if https { 443 } else { 80 })
        }
    } else {
        (host_port.to_string(), if https { 443 } else { 80 })
    };
    Ok((https, host, port, path))
}

pub fn winhttp_request(
    method: &str,
    url: &str,
    extra_headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_sec: u64,
    follow_redirects: bool,
) -> Result<crate::net::HttpResponse, String> {
    let f = winhttp()?;
    let total_start = Instant::now();
    let (https, host, port, path) = split_url(url)?;

    let agent_w = wide("dakun/0.2");
    // WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY = 4; fallback to DEFAULT_PROXY = 0
    let mut h_sess = unsafe { (f.open)(agent_w.as_ptr(), 4, std::ptr::null(), std::ptr::null(), 0) };
    if h_sess.is_null() {
        h_sess = unsafe { (f.open)(agent_w.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0) };
    }
    if h_sess.is_null() {
        return Err(win_err("WinHttpOpen failed"));
    }
    let _sess = WinHttpHandle { f, h: h_sess };

    let timeout_ms = (timeout_sec.max(1).min(3600) * 1000) as i32;
    unsafe { (f.set_timeouts)(h_sess, timeout_ms, timeout_ms, timeout_ms, timeout_ms) };

    let host_w = wide(&host);
    let h_conn = unsafe { (f.connect)(h_sess, host_w.as_ptr(), port, 0) };
    if h_conn.is_null() {
        return Err(win_err("WinHttpConnect failed"));
    }
    let _conn = WinHttpHandle { f, h: h_conn };

    let verb_w = wide(method);
    let path_w = wide(&path);
    let req_flags = if https { 0x0080_0000u32 } else { 0 }; // WINHTTP_FLAG_SECURE
    let h_req = unsafe {
        (f.open_request)(
            h_conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            req_flags,
        )
    };
    if h_req.is_null() {
        return Err(win_err("WinHttpOpenRequest failed"));
    }
    let _req = WinHttpHandle { f, h: h_req };

    unsafe {
        if !follow_redirects {
            // WINHTTP_OPTION_DISABLE_FEATURE (63) = WINHTTP_DISABLE_REDIRECTS (2)
            let disable: u32 = 2;
            if (f.set_option)(h_req, 63, &disable as *const u32 as *const c_void, 4) == 0 {
                return Err(win_err("WinHttpSetOption(DISABLE_REDIRECTS) failed"));
            }
        } else {
            // WINHTTP_OPTION_REDIRECT_POLICY (88) = ALWAYS (2)
            let policy: u32 = 2;
            if (f.set_option)(h_req, 88, &policy as *const u32 as *const c_void, 4) == 0 {
                return Err(win_err("WinHttpSetOption(REDIRECT_POLICY) failed"));
            }
            // WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS (89) = 10
            let max_redirs: u32 = 10;
            if (f.set_option)(h_req, 89, &max_redirs as *const u32 as *const c_void, 4) == 0 {
                return Err(win_err("WinHttpSetOption(MAX_HTTP_AUTOMATIC_REDIRECTS) failed"));
            }
        }
    }

    for (k, v) in extra_headers {
        let hdr_w = wide(&format!("{k}: {v}\r\n"));
        // WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE
        unsafe { (f.add_headers)(h_req, hdr_w.as_ptr(), u32::MAX, 0xA000_0000) };
    }

    let mut timing = WinHttpTiming {
        dns_start: None,
        dns_end: None,
        conn_start: None,
        conn_end: None,
        sending_req: None,
        req_sent: None,
        resp_recv: None,
    };
    let notify_mask = WINHTTP_CALLBACK_STATUS_RESOLVING_NAME
        | WINHTTP_CALLBACK_STATUS_NAME_RESOLVED
        | WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER
        | WINHTTP_CALLBACK_STATUS_CONNECTED_TO_SERVER
        | WINHTTP_CALLBACK_STATUS_SENDING_REQUEST
        | WINHTTP_CALLBACK_STATUS_REQUEST_SENT
        | WINHTTP_CALLBACK_STATUS_RECEIVING_RESPONSE
        | WINHTTP_CALLBACK_STATUS_RESPONSE_RECEIVED;

    unsafe {
        (f.set_callback)(h_req, winhttp_status_cb as *const c_void, notify_mask, 0);
    }

    let (body_ptr, body_len) = match body {
        Some(b) if !b.is_empty() => (b.as_ptr() as *const c_void, b.len() as u32),
        _ => (std::ptr::null(), 0u32),
    };
    let ctx = &mut timing as *mut WinHttpTiming as usize;
    let ok_send = unsafe { (f.send_request)(h_req, std::ptr::null(), 0, body_ptr, body_len, body_len, ctx) };
    if ok_send == 0 {
        let err = unsafe { GetLastError() };
        unsafe { (f.set_callback)(h_req, std::ptr::null(), 0, 0) };
        return Err(format!("HTTPS request failed (WinHTTP error {err}) for {url}"));
    }

    let ok_recv = unsafe { (f.receive_response)(h_req, std::ptr::null_mut()) };
    let after_recv = Instant::now();
    // Unregister callback before reading or closing handles
    unsafe { (f.set_callback)(h_req, std::ptr::null(), 0, 0) };
    if ok_recv == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("HTTPS response failed (WinHTTP error {err}) for {url}"));
    }

    // Status code: WINHTTP_QUERY_STATUS_CODE (19) | WINHTTP_QUERY_FLAG_NUMBER (0x2000_0000)
    let mut status: u32 = 0;
    let mut status_sz: u32 = 4;
    let mut hdr_idx: u32 = 0;
    unsafe {
        (f.query_headers)(
            h_req,
            19 | 0x2000_0000,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_sz,
            &mut hdr_idx,
        );
    }

    // Raw headers: WINHTTP_QUERY_RAW_HEADERS_CRLF (22)
    let mut headers = Vec::new();
    let mut raw_len: u32 = 0;
    hdr_idx = 0;
    unsafe {
        (f.query_headers)(h_req, 22, std::ptr::null(), std::ptr::null_mut(), &mut raw_len, &mut hdr_idx);
    }
    if raw_len > 0 {
        let mut buf = vec![0u16; (raw_len as usize).div_ceil(2)];
        let mut blen = (buf.len() * 2) as u32;
        hdr_idx = 0;
        let ok = unsafe {
            (f.query_headers)(h_req, 22, std::ptr::null(), buf.as_mut_ptr() as *mut c_void, &mut blen, &mut hdr_idx)
        };
        if ok != 0 {
            let n = (blen as usize / 2).min(buf.len());
            let hdr_text = String::from_utf16_lossy(&buf[..n]);
            for line in hdr_text.lines().skip(1) {
                let t = line.trim();
                if let Some((k, v)) = t.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
        }
    }

    // Final URL after redirects: WINHTTP_OPTION_URL (34)
    let mut final_url = url.to_string();
    let mut url_len: u32 = 0;
    unsafe { (f.query_option)(h_req, 34, std::ptr::null_mut(), &mut url_len) };
    if url_len > 0 {
        let mut ubuf = vec![0u16; (url_len as usize).div_ceil(2)];
        let mut ulen = (ubuf.len() * 2) as u32;
        if unsafe { (f.query_option)(h_req, 34, ubuf.as_mut_ptr() as *mut c_void, &mut ulen) } != 0 {
            let n = (ulen as usize / 2).min(ubuf.len());
            let s = String::from_utf16_lossy(&ubuf[..n]).trim_end_matches('\0').to_string();
            if !s.is_empty() {
                final_url = s;
            }
        }
    }

    // Read body (skip for HEAD)
    let mut resp_body = Vec::new();
    if !method.eq_ignore_ascii_case("HEAD") {
        let mut chunk = [0u8; 16384];
        loop {
            let mut avail: u32 = 0;
            if unsafe { (f.query_data_avail)(h_req, &mut avail) } == 0 {
                break;
            }
            if avail == 0 {
                break;
            }
            let mut rem = avail as usize;
            while rem > 0 {
                let want = rem.min(chunk.len()) as u32;
                let mut got: u32 = 0;
                if unsafe { (f.read_data)(h_req, chunk.as_mut_ptr() as *mut c_void, want, &mut got) } == 0 || got == 0 {
                    break;
                }
                resp_body.extend_from_slice(&chunk[..got as usize]);
                rem = rem.saturating_sub(got as usize);
            }
        }
    }

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    let ms_between = |a: Option<Instant>, b: Option<Instant>| -> f64 {
        match (a, b) {
            (Some(s), Some(e)) if e >= s => (e - s).as_secs_f64() * 1000.0,
            _ => 0.0,
        }
    };
    let dns_ms = ms_between(timing.dns_start, timing.dns_end);
    let connect_ms = ms_between(timing.conn_start, timing.conn_end);
    let tls_ms = if https {
        ms_between(timing.conn_end, timing.sending_req)
    } else {
        0.0
    };
    let ttfb_ms = ms_between(timing.req_sent, timing.resp_recv.or(Some(after_recv)));

    Ok(crate::net::HttpResponse {
        status: status as u16,
        headers,
        body: resp_body,
        final_url,
        dns_ms,
        connect_ms,
        tls_ms,
        ttfb_ms,
        total_ms,
    })
}

// ============================================================================
// Lazy Windows Imaging Component (WIC via COM) — replaces the `image` crate
// Supports PNG, JPEG, GIF, BMP, TIFF (plus WebP when OS codec is installed).
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const CLSID_WIC_IMAGING_FACTORY: Guid = Guid {
    d1: 0xcacaf262,
    d2: 0x9370,
    d3: 0x4615,
    d4: [0xa1, 0x3b, 0x9f, 0x55, 0x39, 0xda, 0x4c, 0x0a],
};
const IID_IWIC_IMAGING_FACTORY: Guid = Guid {
    d1: 0xec5ec8a9,
    d2: 0xc395,
    d3: 0x4314,
    d4: [0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70],
};

const GUID_CONTAINER_PNG: Guid = Guid {
    d1: 0x1b7cfaf4,
    d2: 0x713f,
    d3: 0x473c,
    d4: [0xbb, 0xcd, 0x61, 0x37, 0x42, 0x5f, 0xae, 0xaf],
};
const GUID_CONTAINER_JPEG: Guid = Guid {
    d1: 0x19e4a5aa,
    d2: 0x5662,
    d3: 0x4fc5,
    d4: [0xa0, 0xc0, 0x17, 0x58, 0x02, 0x8e, 0x10, 0x57],
};
const GUID_CONTAINER_GIF: Guid = Guid {
    d1: 0x1f8a5601,
    d2: 0x7d4d,
    d3: 0x4cbd,
    d4: [0x9c, 0x82, 0x1b, 0xc8, 0xd4, 0xee, 0xb9, 0xa5],
};
const GUID_CONTAINER_BMP: Guid = Guid {
    d1: 0x0af1d87e,
    d2: 0xfcfe,
    d3: 0x4188,
    d4: [0xbd, 0xeb, 0xa7, 0x90, 0x64, 0x71, 0xcb, 0xe3],
};
const GUID_CONTAINER_TIFF: Guid = Guid {
    d1: 0x163bcc30,
    d2: 0xe2e9,
    d3: 0x4f0b,
    d4: [0x96, 0x1d, 0xa3, 0xe9, 0xfd, 0xb7, 0x88, 0xa3],
};

const GUID_PF_32BPP_RGBA: Guid = Guid {
    d1: 0xf5c7ad2d,
    d2: 0x6a8d,
    d3: 0x43dd,
    d4: [0xa7, 0xa8, 0xa2, 0x99, 0x35, 0x26, 0x1a, 0xe9],
};
const GUID_PF_32BPP_BGRA: Guid = Guid {
    d1: 0x6fddc324,
    d2: 0x4e03,
    d3: 0x4bfe,
    d4: [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, 0x0f],
};
const GUID_PF_24BPP_BGR: Guid = Guid {
    d1: 0x6fddc324,
    d2: 0x4e03,
    d3: 0x4bfe,
    d4: [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, 0x0c],
};
const GUID_PF_8BPP_INDEXED: Guid = Guid {
    d1: 0x6fddc324,
    d2: 0x4e03,
    d3: 0x4bfe,
    d4: [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, 0x04],
};

struct OleFns {
    co_init_ex: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    co_create_instance: unsafe extern "system" fn(*const Guid, *mut c_void, u32, *const Guid, *mut *mut c_void) -> i32,
    create_stream_on_hglobal: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32,
    get_hglobal_from_stream: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

static OLE32: AtomicPtr<OleFns> = AtomicPtr::new(std::ptr::null_mut());

fn ole32() -> Result<&'static OleFns, String> {
    let p = OLE32.load(Ordering::Acquire);
    if !p.is_null() {
        return Ok(unsafe { &*p });
    }
    let lib = WinLib::open(b"ole32.dll\0")?;
    let fns = Box::into_raw(Box::new(unsafe {
        OleFns {
            co_init_ex: lib.sym(b"CoInitializeEx\0")?,
            co_create_instance: lib.sym(b"CoCreateInstance\0")?,
            create_stream_on_hglobal: lib.sym(b"CreateStreamOnHGlobal\0")?,
            get_hglobal_from_stream: lib.sym(b"GetHGlobalFromStream\0")?,
        }
    }));
    OLE32.store(fns, Ordering::Release);
    Ok(unsafe { &*fns })
}

struct ComPtr(*mut c_void);

impl ComPtr {
    #[inline]
    unsafe fn vtbl(&self, idx: usize) -> *const c_void {
        unsafe {
            let vt = *(self.0 as *const *const *const c_void);
            *vt.add(idx)
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(self.vtbl(2));
                release(self.0);
            }
        }
    }
}

fn check_hr(hr: i32, ctx: &str) -> Result<(), String> {
    if hr < 0 {
        Err(format!("{ctx} (HRESULT 0x{:08x})", hr as u32))
    } else {
        Ok(())
    }
}

fn wic_factory() -> Result<(&'static OleFns, ComPtr), String> {
    let ole = ole32()?;
    unsafe {
        // COINIT_MULTITHREADED = 0; ignore RPC_E_CHANGED_MODE (0x80010106)
        let hr = (ole.co_init_ex)(std::ptr::null_mut(), 0);
        if hr < 0 && hr != (0x8001_0106u32 as i32) {
            return Err(format!("CoInitializeEx failed (HRESULT 0x{:08x})", hr as u32));
        }
        let mut fac: *mut c_void = std::ptr::null_mut();
        check_hr(
            (ole.co_create_instance)(
                &CLSID_WIC_IMAGING_FACTORY,
                std::ptr::null_mut(),
                1, // CLSCTX_INPROC_SERVER
                &IID_IWIC_IMAGING_FACTORY,
                &mut fac,
            ),
            "WIC factory init failed",
        )?;
        Ok((ole, ComPtr(fac)))
    }
}

/// Decode any WIC-supported image (PNG, JPEG, GIF, BMP, TIFF, ICO, WebP if OS codec installed) into straight RGBA8.
pub fn wic_decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.is_empty() {
        return Err("empty image data".to_string());
    }
    let (ole, fac) = wic_factory()?;
    unsafe {
        let hmem = GlobalAlloc(0x0002, bytes.len()); // GMEM_MOVEABLE
        if hmem.is_null() {
            return Err("GlobalAlloc failed".to_string());
        }
        let dst = GlobalLock(hmem);
        if dst.is_null() {
            GlobalFree(hmem);
            return Err("GlobalLock failed".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        GlobalUnlock(hmem);

        let mut stm_raw: *mut c_void = std::ptr::null_mut();
        let hr = (ole.create_stream_on_hglobal)(hmem, 1, &mut stm_raw);
        if hr < 0 {
            GlobalFree(hmem);
            return Err(format!("CreateStreamOnHGlobal failed (0x{:08x})", hr as u32));
        }
        let stm = ComPtr(stm_raw);

        // IWICImagingFactory::CreateDecoderFromStream [4]
        let create_dec: unsafe extern "system" fn(*mut c_void, *mut c_void, *const Guid, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(fac.vtbl(4));
        let mut dec_raw: *mut c_void = std::ptr::null_mut();
        check_hr(create_dec(fac.0, stm.0, std::ptr::null(), 0, &mut dec_raw), "WIC decode failed")?;
        let dec = ComPtr(dec_raw);

        // IWICBitmapDecoder::GetFrame [13]
        let get_frame: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(dec.vtbl(13));
        let mut frame_raw: *mut c_void = std::ptr::null_mut();
        check_hr(get_frame(dec.0, 0, &mut frame_raw), "WIC GetFrame failed")?;
        let frame = ComPtr(frame_raw);

        // IWICBitmapSource::GetSize [3]
        let get_size: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32 =
            std::mem::transmute(frame.vtbl(3));
        let (mut w, mut h) = (0u32, 0u32);
        check_hr(get_size(frame.0, &mut w, &mut h), "WIC GetSize failed")?;
        if w == 0 || h == 0 {
            return Err("empty image".to_string());
        }

        // IWICImagingFactory::CreateFormatConverter [10]
        let create_conv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(fac.vtbl(10));
        let mut conv_raw: *mut c_void = std::ptr::null_mut();
        check_hr(create_conv(fac.0, &mut conv_raw), "WIC CreateFormatConverter failed")?;
        let conv = ComPtr(conv_raw);

        // IWICFormatConverter::Initialize [8] -> GUID_WICPixelFormat32bppRGBA
        let conv_init: unsafe extern "system" fn(*mut c_void, *mut c_void, *const Guid, u32, *mut c_void, f64, u32) -> i32 =
            std::mem::transmute(conv.vtbl(8));
        check_hr(
            conv_init(conv.0, frame.0, &GUID_PF_32BPP_RGBA, 0, std::ptr::null_mut(), 0.0, 0),
            "WIC FormatConverter Initialize failed",
        )?;

        let stride = w.checked_mul(4).ok_or_else(|| "image too wide".to_string())?;
        let buf_len = (stride as usize)
            .checked_mul(h as usize)
            .ok_or_else(|| "image too large".to_string())?;
        let mut rgba = vec![0u8; buf_len];

        // IWICBitmapSource::CopyPixels [7]
        let copy_pixels: unsafe extern "system" fn(*mut c_void, *const c_void, u32, u32, *mut u8) -> i32 =
            std::mem::transmute(conv.vtbl(7));
        check_hr(
            copy_pixels(conv.0, std::ptr::null(), stride, buf_len as u32, rgba.as_mut_ptr()),
            "WIC CopyPixels failed",
        )?;

        Ok((w, h, rgba))
    }
}

/// Encode straight RGBA8 via WIC into "png", "jpg", "gif", "bmp", or "tiff".
pub fn wic_encode(w: u32, h: u32, rgba: &[u8], fmt: &str) -> Result<Vec<u8>, String> {
    let (container, preferred_pf) = match fmt {
        "png" => (&GUID_CONTAINER_PNG, GUID_PF_32BPP_BGRA),
        "jpg" | "jpeg" => (&GUID_CONTAINER_JPEG, GUID_PF_24BPP_BGR),
        "gif" => (&GUID_CONTAINER_GIF, GUID_PF_8BPP_INDEXED),
        "bmp" => (&GUID_CONTAINER_BMP, GUID_PF_24BPP_BGR),
        "tif" | "tiff" => (&GUID_CONTAINER_TIFF, GUID_PF_32BPP_BGRA),
        other => return Err(format!("unsupported WIC encode format: {other}")),
    };

    let (ole, fac) = wic_factory()?;
    unsafe {
        let mut stm_raw: *mut c_void = std::ptr::null_mut();
        check_hr((ole.create_stream_on_hglobal)(std::ptr::null_mut(), 1, &mut stm_raw), "CreateStreamOnHGlobal failed")?;
        let stm = ComPtr(stm_raw);

        // Create source IWICBitmap from RGBA8 memory: CreateBitmapFromMemory [20]
        let create_bmp: unsafe extern "system" fn(*mut c_void, u32, u32, *const Guid, u32, u32, *const u8, *mut *mut c_void) -> i32 =
            std::mem::transmute(fac.vtbl(20));
        let stride = w.checked_mul(4).ok_or_else(|| "image too wide".to_string())?;
        let mut bmp_raw: *mut c_void = std::ptr::null_mut();
        check_hr(
            create_bmp(fac.0, w, h, &GUID_PF_32BPP_RGBA, stride, rgba.len() as u32, rgba.as_ptr(), &mut bmp_raw),
            "WIC CreateBitmapFromMemory failed",
        )?;
        let bmp = ComPtr(bmp_raw);

        // IWICImagingFactory::CreateEncoder [8]
        let create_enc: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid, *mut *mut c_void) -> i32 =
            std::mem::transmute(fac.vtbl(8));
        let mut enc_raw: *mut c_void = std::ptr::null_mut();
        check_hr(create_enc(fac.0, container, std::ptr::null(), &mut enc_raw), "WIC CreateEncoder failed")?;
        let enc = ComPtr(enc_raw);

        // IWICBitmapEncoder::Initialize [3] (WICBitmapEncoderNoCache = 2)
        let enc_init: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> i32 =
            std::mem::transmute(enc.vtbl(3));
        check_hr(enc_init(enc.0, stm.0, 2), "WIC Encoder Initialize failed")?;

        // IWICBitmapEncoder::CreateNewFrame [10]
        let new_frame: unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(enc.vtbl(10));
        let mut frame_raw: *mut c_void = std::ptr::null_mut();
        check_hr(new_frame(enc.0, &mut frame_raw, std::ptr::null_mut()), "WIC CreateNewFrame failed")?;
        let frame = ComPtr(frame_raw);

        // IWICBitmapFrameEncode::Initialize [3]
        let frame_init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            std::mem::transmute(frame.vtbl(3));
        check_hr(frame_init(frame.0, std::ptr::null_mut()), "WIC Frame Initialize failed")?;

        // IWICBitmapFrameEncode::SetSize [4]
        let set_size: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 =
            std::mem::transmute(frame.vtbl(4));
        check_hr(set_size(frame.0, w, h), "WIC SetSize failed")?;

        // IWICBitmapFrameEncode::SetPixelFormat [6]
        let set_pf: unsafe extern "system" fn(*mut c_void, *mut Guid) -> i32 =
            std::mem::transmute(frame.vtbl(6));
        let mut target_pf = preferred_pf;
        check_hr(set_pf(frame.0, &mut target_pf), "WIC SetPixelFormat failed")?;

        // Convert RGBA8 source bitmap to the negotiated encoder format
        let create_conv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(fac.vtbl(10));
        let mut conv_raw: *mut c_void = std::ptr::null_mut();
        check_hr(create_conv(fac.0, &mut conv_raw), "WIC CreateFormatConverter failed")?;
        let conv = ComPtr(conv_raw);

        let conv_init: unsafe extern "system" fn(*mut c_void, *mut c_void, *const Guid, u32, *mut c_void, f64, u32) -> i32 =
            std::mem::transmute(conv.vtbl(8));

        if target_pf == GUID_PF_8BPP_INDEXED {
            // GIF needs an indexed palette generated from the bitmap
            let create_pal: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(fac.vtbl(9));
            let mut pal_raw: *mut c_void = std::ptr::null_mut();
            check_hr(create_pal(fac.0, &mut pal_raw), "WIC CreatePalette failed")?;
            let pal = ComPtr(pal_raw);

            // IWICPalette::InitializeFromBitmap [5]
            let pal_init: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, i32) -> i32 =
                std::mem::transmute(pal.vtbl(5));
            check_hr(pal_init(pal.0, bmp.0, 256, 1), "WIC Palette InitializeFromBitmap failed")?;

            // IWICBitmapFrameEncode::SetPalette [8]
            let set_pal: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                std::mem::transmute(frame.vtbl(8));
            check_hr(set_pal(frame.0, pal.0), "WIC SetPalette failed")?;

            // WICBitmapDitherTypeErrorDiffusion = 8, WICBitmapPaletteTypeCustom = 0
            check_hr(
                conv_init(conv.0, bmp.0, &target_pf, 8, pal.0, 50.0, 0),
                "WIC GIF FormatConverter Initialize failed",
            )?;
        } else {
            check_hr(
                conv_init(conv.0, bmp.0, &target_pf, 0, std::ptr::null_mut(), 0.0, 0),
                "WIC FormatConverter Initialize failed",
            )?;
        }

        // IWICBitmapFrameEncode::WriteSource [11]
        let write_src: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void) -> i32 =
            std::mem::transmute(frame.vtbl(11));
        check_hr(write_src(frame.0, conv.0, std::ptr::null()), "WIC WriteSource failed")?;

        // IWICBitmapFrameEncode::Commit [12]
        let frame_commit: unsafe extern "system" fn(*mut c_void) -> i32 =
            std::mem::transmute(frame.vtbl(12));
        check_hr(frame_commit(frame.0), "WIC Frame Commit failed")?;

        // IWICBitmapEncoder::Commit [11]
        let enc_commit: unsafe extern "system" fn(*mut c_void) -> i32 =
            std::mem::transmute(enc.vtbl(11));
        check_hr(enc_commit(enc.0), "WIC Encoder Commit failed")?;

        // Exact written byte count via IStream::Seek(0, STREAM_SEEK_END=2) [5]
        let seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> i32 =
            std::mem::transmute(stm.vtbl(5));
        let mut end_pos: u64 = 0;
        check_hr(seek(stm.0, 0, 2, &mut end_pos), "IStream Seek failed")?;

        let mut hmem: *mut c_void = std::ptr::null_mut();
        check_hr((ole.get_hglobal_from_stream)(stm.0, &mut hmem), "GetHGlobalFromStream failed")?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            return Err("GlobalLock failed".to_string());
        }
        let out = std::slice::from_raw_parts(ptr, end_pos as usize).to_vec();
        GlobalUnlock(hmem);
        Ok(out)
    }
}

// ============================================================================
// Compact pure-Rust RFC 1951 raw deflate / inflate — replaces miniz_oxide
// ============================================================================

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, acc: 0, bits: 0 }
    }
    fn get(&mut self, n: u32) -> Result<u32, String> {
        while self.bits < n {
            if self.pos >= self.data.len() {
                return Err("unexpected EOF in deflate stream".to_string());
            }
            self.acc |= (self.data[self.pos] as u64) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        let v = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.bits -= n;
        Ok(v)
    }
    fn align_byte(&mut self) {
        let drop = self.bits & 7;
        self.acc >>= drop;
        self.bits -= drop;
    }
    fn read_u16_aligned(&mut self) -> Result<u16, String> {
        let lo = self.get(8)?;
        let hi = self.get(8)?;
        Ok((lo | (hi << 8)) as u16)
    }
}

struct Huff {
    counts: [u16; 16],
    syms: [u16; 320],
}

impl Huff {
    fn build(lens: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lens {
            if l > 15 {
                return Err("invalid Huffman code length".to_string());
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        let mut sum = 0u16;
        for len in 1..=15 {
            offs[len] = sum;
            sum = sum.saturating_add(counts[len]);
        }
        let mut syms = [0u16; 320];
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                let idx = offs[l as usize] as usize;
                if idx < syms.len() {
                    syms[idx] = sym as u16;
                }
                offs[l as usize] += 1;
            }
        }
        Ok(Self { counts, syms })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=15usize {
            code |= br.get(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.syms[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code".to_string())
    }
}

/// Decompress raw RFC 1951 deflate stream.
pub fn raw_inflate(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut br = BitReader::new(input);
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).max(256));

    loop {
        let bfinal = br.get(1)?;
        let btype = br.get(2)?;
        match btype {
            0 => {
                br.align_byte();
                let len = br.read_u16_aligned()? as usize;
                let nlen = br.read_u16_aligned()?;
                if (len as u16) != !nlen {
                    return Err("corrupt stored deflate block".to_string());
                }
                for _ in 0..len {
                    out.push(br.get(8)? as u8);
                }
            }
            1 | 2 => {
                let (lit_huff, dist_huff) = if btype == 1 {
                    let mut ll = [0u8; 288];
                    ll[..144].fill(8);
                    ll[144..256].fill(9);
                    ll[256..280].fill(7);
                    ll[280..288].fill(8);
                    let dl = [5u8; 32];
                    (Huff::build(&ll)?, Huff::build(&dl)?)
                } else {
                    let hlit = br.get(5)? as usize + 257;
                    let hdist = br.get(5)? as usize + 1;
                    let hclen = br.get(4)? as usize + 4;
                    if hlit > 286 || hdist > 30 {
                        return Err("invalid dynamic deflate header".to_string());
                    }
                    const CL_ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.get(3)? as u8;
                    }
                    let cl_huff = Huff::build(&cl_lens)?;
                    let total = hlit + hdist;
                    let mut lens = [0u8; 320];
                    let mut i = 0usize;
                    while i < total {
                        let sym = cl_huff.decode(&mut br)? as usize;
                        match sym {
                            0..=15 => {
                                lens[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                if i == 0 {
                                    return Err("invalid deflate repeat".to_string());
                                }
                                let rep = br.get(2)? as usize + 3;
                                let prev = lens[i - 1];
                                for _ in 0..rep {
                                    if i < total {
                                        lens[i] = prev;
                                        i += 1;
                                    }
                                }
                            }
                            17 => {
                                let rep = br.get(3)? as usize + 3;
                                i = (i + rep).min(total);
                            }
                            18 => {
                                let rep = br.get(7)? as usize + 11;
                                i = (i + rep).min(total);
                            }
                            _ => return Err("invalid deflate code length symbol".to_string()),
                        }
                    }
                    (Huff::build(&lens[..hlit])?, Huff::build(&lens[hlit..total])?)
                };

                loop {
                    let sym = lit_huff.decode(&mut br)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = (sym - 257) as usize;
                        if li >= LEN_BASE.len() {
                            return Err("invalid deflate length symbol".to_string());
                        }
                        let length = LEN_BASE[li] as usize + br.get(LEN_EXTRA[li] as u32)? as usize;
                        let di = dist_huff.decode(&mut br)? as usize;
                        if di >= DIST_BASE.len() {
                            return Err("invalid deflate distance symbol".to_string());
                        }
                        let dist = DIST_BASE[di] as usize + br.get(DIST_EXTRA[di] as u32)? as usize;
                        if dist == 0 || dist > out.len() {
                            return Err("deflate distance out of range".to_string());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err("invalid deflate block type".to_string()),
        }
        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

/// Compress into raw RFC 1951 deflate using LZ77 + fixed Huffman coding.
pub fn raw_deflate(input: &[u8]) -> Vec<u8> {
    struct BitWriter {
        buf: Vec<u8>,
        acc: u64,
        bits: u32,
    }
    impl BitWriter {
        fn put(&mut self, val: u32, n: u32) {
            self.acc |= (val as u64) << self.bits;
            self.bits += n;
            while self.bits >= 8 {
                self.buf.push((self.acc & 0xFF) as u8);
                self.acc >>= 8;
                self.bits -= 8;
            }
        }
        fn put_msb(&mut self, val: u32, n: u32) {
            let rev = val.reverse_bits() >> (32 - n);
            self.put(rev, n);
        }
        fn put_lit(&mut self, sym: u32) {
            if sym <= 143 {
                self.put_msb(0x30 + sym, 8);
            } else if sym <= 255 {
                self.put_msb(0x190 + (sym - 144), 9);
            } else if sym <= 279 {
                self.put_msb(sym - 256, 7);
            } else {
                self.put_msb(0xC0 + (sym - 280), 8);
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.bits > 0 {
                self.buf.push((self.acc & 0xFF) as u8);
            }
            self.buf
        }
    }

    let mut bw = BitWriter {
        buf: Vec::with_capacity((input.len() / 2).max(64)),
        acc: 0,
        bits: 0,
    };
    bw.put(1, 1); // BFINAL = 1
    bw.put(1, 2); // BTYPE = 01 (fixed Huffman)

    let mut head = vec![u32::MAX; 4096];
    let mut i = 0usize;
    let n = input.len();
    while i < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 3 <= n {
            let h = (((input[i] as usize) << 8) ^ ((input[i + 1] as usize) << 4) ^ (input[i + 2] as usize)) & 4095;
            let prev = head[h];
            head[h] = i as u32;
            if prev != u32::MAX {
                let p = prev as usize;
                let dist = i - p;
                if dist <= 32768 {
                    let max_l = (n - i).min(258);
                    let mut l = 0;
                    while l < max_l && input[p + l] == input[i + l] {
                        l += 1;
                    }
                    if l >= 3 {
                        best_len = l;
                        best_dist = dist;
                    }
                }
            }
        }

        if best_len >= 3 {
            let mut li = 28usize;
            for k in 0..28 {
                if (best_len as u16) < LEN_BASE[k + 1] {
                    li = k;
                    break;
                }
            }
            bw.put_lit(257 + li as u32);
            if LEN_EXTRA[li] > 0 {
                bw.put(best_len as u32 - LEN_BASE[li] as u32, LEN_EXTRA[li] as u32);
            }
            let mut di = 29usize;
            for k in 0..29 {
                if (best_dist as u16) < DIST_BASE[k + 1] {
                    di = k;
                    break;
                }
            }
            bw.put_msb(di as u32, 5);
            if DIST_EXTRA[di] > 0 {
                bw.put(best_dist as u32 - DIST_BASE[di] as u32, DIST_EXTRA[di] as u32);
            }
            i += best_len;
        } else {
            bw.put_lit(input[i] as u32);
            i += 1;
        }
    }
    bw.put_lit(256); // end of block
    bw.finish()
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a += byte as u32;
        if a >= MOD {
            a -= MOD;
        }
        b += a;
        if b >= MOD {
            b -= MOD;
        }
    }
    (b << 16) | a
}

/// Decompress a zlib-wrapped RFC 1950 stream (used for fast PNG decoding without COM/WIC).
pub fn zlib_inflate(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() < 6 {
        return Err("truncated zlib stream".to_string());
    }
    let cmf = input[0];
    let flg = input[1];
    if (cmf & 0x0F) != 8 || (((cmf as u16) << 8) | flg as u16) % 31 != 0 {
        return Err("invalid zlib header".to_string());
    }
    let start = if (flg & 0x20) != 0 { 6 } else { 2 };
    if start + 4 > input.len() {
        return Err("truncated zlib payload".to_string());
    }
    raw_inflate(&input[start..input.len() - 4])
}

/// Compress into a zlib-wrapped RFC 1950 stream (used for fast PNG encoding without COM/WIC).
pub fn zlib_deflate(input: &[u8]) -> Vec<u8> {
    let body = raw_deflate(input);
    let mut out = Vec::with_capacity(body.len() + 6);
    out.push(0x78);
    out.push(0x01);
    out.extend_from_slice(&body);
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

// ============================================================================
// Direct Win32 Process, Thread, Stdio, Env & Cmdline helpers (replaces fat std wrappers)
// ============================================================================

const INVALID_HANDLE_VALUE: isize = -1;
const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
const STD_ERROR_HANDLE: u32 = (-12i32) as u32;

#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: i32,
}

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: isize,
    h_std_output: isize,
    h_std_error: isize,
}

#[repr(C)]
struct ProcessInformation {
    h_process: isize,
    h_thread: isize,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[repr(C)]
struct SystemInfo {
    oem_id: u32,
    page_size: u32,
    min_app_addr: *mut c_void,
    max_app_addr: *mut c_void,
    active_proc_mask: usize,
    number_of_processors: u32,
    processor_type: u32,
    alloc_granularity: u32,
    processor_level: u16,
    processor_revision: u16,
}

#[repr(C)]
struct ByHandleFileInfo {
    dw_file_attributes: u32,
    ft_creation_time: [u32; 2],
    ft_last_access_time: [u32; 2],
    ft_last_write_time: [u32; 2],
    dw_volume_serial_number: u32,
    n_file_size_high: u32,
    n_file_size_low: u32,
    n_number_of_links: u32,
    n_file_index_high: u32,
    n_file_index_low: u32,
}

#[repr(C)]
struct Win32FindDataW {
    dw_file_attributes: u32,
    ft_creation_time: [u32; 2],
    ft_last_access_time: [u32; 2],
    ft_last_write_time: [u32; 2],
    n_file_size_high: u32,
    n_file_size_low: u32,
    dw_reserved0: u32,
    dw_reserved1: u32,
    c_file_name: [u16; 260],
    c_alternate_file_name: [u16; 14],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn Sleep(ms: u32);
    fn SetLastError(code: u32);
    fn GetStdHandle(n_std_handle: u32) -> isize;
    fn WriteFile(h: isize, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ReadFile(h: isize, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteConsoleW(h: isize, buf: *const u16, len: u32, written: *mut u32, reserved: *mut c_void) -> i32;
    fn ReadConsoleW(h: isize, buf: *mut u16, len: u32, read: *mut u32, input_control: *mut c_void) -> i32;
    fn GetConsoleMode(h: isize, mode: *mut u32) -> i32;
    fn GetFileType(h: isize) -> u32;
    fn GetFileInformationByHandleEx(h: isize, class: u32, info: *mut c_void, size: u32) -> i32;
    fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, size: u32) -> u32;
    fn SetEnvironmentVariableW(name: *const u16, val: *const u16) -> i32;
    fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32;
    fn GetWindowsDirectoryW(buf: *mut u16, size: u32) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn SetFileAttributesW(name: *const u16, attrs: u32) -> i32;
    fn GetFileInformationByHandle(h: isize, info: *mut ByHandleFileInfo) -> i32;
    fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    fn CreateDirectoryW(path: *const u16, sa: *const c_void) -> i32;
    fn RemoveDirectoryW(path: *const u16) -> i32;
    fn DeleteFileW(path: *const u16) -> i32;
    fn FindFirstFileW(pattern: *const u16, data: *mut Win32FindDataW) -> isize;
    fn FindNextFileW(h: isize, data: *mut Win32FindDataW) -> i32;
    fn FindClose(h: isize) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCommandLineW() -> *const u16;
    fn GetSystemInfo(info: *mut SystemInfo);
    fn CreatePipe(read: *mut isize, write: *mut isize, sa: *const SecurityAttributes, size: u32) -> i32;
    fn SetHandleInformation(h: isize, mask: u32, flags: u32) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sa: *const SecurityAttributes,
        disp: u32,
        flags: u32,
        tmpl: isize,
    ) -> isize;
    fn CreateProcessW(
        app: *const u16,
        cmdline: *mut u16,
        pa: *const c_void,
        ta: *const c_void,
        inherit: i32,
        flags: u32,
        env: *const c_void,
        cwd: *const u16,
        si: *const StartupInfoW,
        pi: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn CancelSynchronousIo(h_thread: isize) -> i32;
    fn GetExitCodeProcess(h: isize, code: *mut u32) -> i32;
    fn TerminateProcess(h: isize, code: u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn QueryFullProcessImageNameW(h: isize, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
    fn GetSystemTimeAsFileTime(ft: *mut u64);
    fn GetComputerNameW(buf: *mut u16, size: *mut u32) -> i32;
    fn CreateThread(
        sa: *const c_void,
        stack: usize,
        start: unsafe extern "system" fn(*mut c_void) -> u32,
        param: *mut c_void,
        flags: u32,
        tid: *mut u32,
    ) -> isize;
}

pub fn sleep_ms(ms: u64) {
    unsafe { Sleep(ms.min((u32::MAX - 1) as u64) as u32) };
}

pub fn get_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn cpu_count() -> usize {
    let mut info: SystemInfo = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut info) };
    (info.number_of_processors as usize).max(1)
}

fn write_std_handle(std_id: u32, mut bytes: &[u8]) {
    let h = unsafe { GetStdHandle(std_id) };
    if h == 0 || h == INVALID_HANDLE_VALUE {
        return;
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(h, &mut mode) != 0 } {
        let text = String::from_utf8_lossy(bytes);
        let u16s: Vec<u16> = text.encode_utf16().collect();
        let mut slice = u16s.as_slice();
        while !slice.is_empty() {
            let mut chunk = slice.len().min(16384);
            if chunk < slice.len() && (0xD800..=0xDBFF).contains(&slice[chunk - 1]) {
                chunk -= 1;
            }
            let mut written = 0u32;
            let ok = unsafe { WriteConsoleW(h, slice.as_ptr(), chunk as u32, &mut written, std::ptr::null_mut()) };
            if ok == 0 || written == 0 {
                break;
            }
            slice = &slice[written as usize..];
        }
        return;
    }
    while !bytes.is_empty() {
        let chunk = bytes.len().min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        let ok = unsafe { WriteFile(h, bytes.as_ptr(), chunk, &mut written, std::ptr::null_mut()) };
        if ok == 0 || written == 0 {
            break;
        }
        bytes = &bytes[written as usize..];
    }
}

pub fn write_stdout(bytes: &[u8]) {
    write_std_handle(STD_OUTPUT_HANDLE, bytes);
}

pub fn write_stderr(bytes: &[u8]) {
    write_std_handle(STD_ERROR_HANDLE, bytes);
}

pub fn read_stdin() -> Result<Vec<u8>, String> {
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if h == 0 || h == INVALID_HANDLE_VALUE {
        return Err("failed opening stdin".to_string());
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(h, &mut mode) != 0 } {
        let mut u16s = Vec::new();
        let mut chunk = [0u16; 4096];
        loop {
            let mut got = 0u32;
            let ok = unsafe {
                ReadConsoleW(h, chunk.as_mut_ptr(), chunk.len() as u32, &mut got, std::ptr::null_mut())
            };
            if ok == 0 || got == 0 {
                break;
            }
            let slice = &chunk[..got as usize];
            if let Some(eof_pos) = slice.iter().position(|&c| c == 0x001A) {
                u16s.extend_from_slice(&slice[..eof_pos]);
                break;
            }
            u16s.extend_from_slice(slice);
        }
        return Ok(String::from_utf16_lossy(&u16s).into_bytes());
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut got = 0u32;
        let ok = unsafe { ReadFile(h, chunk.as_mut_ptr(), chunk.len() as u32, &mut got, std::ptr::null_mut()) };
        if ok == 0 || got == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..got as usize]);
    }
    Ok(out)
}

pub fn stdout_is_tty() -> bool {
    let h = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if h == 0 || h == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(h, &mut mode) != 0 } {
        return true;
    }
    // Check for MSYS / Git Bash / Cygwin mintty pty pipes (FILE_TYPE_PIPE = 3, FileNameInfo = 2).
    if unsafe { GetFileType(h) } != 3 {
        return false;
    }
    #[repr(C)]
    struct FileNameInfo {
        file_name_length: u32,
        file_name: [u16; 260],
    }
    let mut info = FileNameInfo {
        file_name_length: 0,
        file_name: [0u16; 260],
    };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h,
            2,
            (&mut info as *mut FileNameInfo).cast(),
            std::mem::size_of::<FileNameInfo>() as u32,
        )
    };
    if ok == 0 || info.file_name_length == 0 {
        return false;
    }
    let units = (info.file_name_length as usize / 2).min(info.file_name.len());
    let name = String::from_utf16_lossy(&info.file_name[..units]).to_ascii_lowercase();
    (name.contains("msys-") || name.contains("cygwin-")) && name.contains("-pty")
}

pub fn env_var(key: &str) -> Option<String> {
    const ERROR_ENVVAR_NOT_FOUND: u32 = 203;
    let k = wide(key);
    unsafe {
        SetLastError(0);
        let mut len = GetEnvironmentVariableW(k.as_ptr(), std::ptr::null_mut(), 0);
        if len == 0 {
            return if GetLastError() == ERROR_ENVVAR_NOT_FOUND {
                None
            } else {
                Some(String::new())
            };
        }
        loop {
            let mut buf = vec![0u16; len as usize];
            SetLastError(0);
            let got = GetEnvironmentVariableW(k.as_ptr(), buf.as_mut_ptr(), len);
            if got == 0 {
                return if GetLastError() == ERROR_ENVVAR_NOT_FOUND {
                    None
                } else {
                    Some(String::new())
                };
            }
            if got < len {
                return Some(String::from_utf16_lossy(&buf[..got as usize]));
            }
            len = got;
        }
    }
}

pub fn set_env_var(key: &str, val: Option<&str>) {
    let k = wide(key);
    match val {
        Some(v) => {
            let vw = wide(v);
            unsafe { SetEnvironmentVariableW(k.as_ptr(), vw.as_ptr()) };
        }
        None => {
            unsafe { SetEnvironmentVariableW(k.as_ptr(), std::ptr::null()) };
        }
    }
}

pub fn unix_time_secs() -> u64 {
    let mut ft: u64 = 0;
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    ft.saturating_sub(116_444_736_000_000_000) / 10_000_000
}

/// Parse Windows command line (excluding argv[0]) per standard MSVC rules.
pub fn cmdline_args() -> Vec<String> {
    let ptr = unsafe { GetCommandLineW() };
    if ptr.is_null() {
        return Vec::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
    }
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) });
    let bytes = s.as_bytes();
    let mut i = 0usize;

    // Skip argv[0]
    let mut in_q = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            in_q = !in_q;
        } else if !in_q && (b == b' ' || b == b'\t') {
            break;
        }
        i += 1;
    }

    let mut args = Vec::new();
    let chars: Vec<char> = s[i..].chars().collect();
    let mut pos = 0usize;
    while pos < chars.len() {
        while pos < chars.len() && (chars[pos] == ' ' || chars[pos] == '\t') {
            pos += 1;
        }
        if pos >= chars.len() {
            break;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while pos < chars.len() {
            let ch = chars[pos];
            if !quoted && (ch == ' ' || ch == '\t') {
                break;
            }
            if ch == '\\' {
                let mut bs = 0usize;
                while pos < chars.len() && chars[pos] == '\\' {
                    bs += 1;
                    pos += 1;
                }
                if pos < chars.len() && chars[pos] == '"' {
                    for _ in 0..(bs / 2) {
                        arg.push('\\');
                    }
                    if bs % 2 == 1 {
                        arg.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    pos += 1;
                } else {
                    for _ in 0..bs {
                        arg.push('\\');
                    }
                }
            } else if ch == '"' {
                if quoted && pos + 1 < chars.len() && chars[pos + 1] == '"' {
                    arg.push('"');
                    pos += 2;
                } else {
                    quoted = !quoted;
                    pos += 1;
                }
            } else {
                arg.push(ch);
                pos += 1;
            }
        }
        args.push(arg);
    }
    args
}

/// Spawn a detached OS thread without pulling in `std::thread`.
pub fn spawn_detached<F: FnOnce() + Send + 'static>(f: F) {
    unsafe extern "system" fn tramp<F: FnOnce()>(arg: *mut c_void) -> u32 {
        let f: Box<F> = unsafe { Box::from_raw(arg.cast()) };
        f();
        0
    }
    let ptr = Box::into_raw(Box::new(f)).cast();
    let h = unsafe { CreateThread(std::ptr::null(), 0, tramp::<F>, ptr, 0, std::ptr::null_mut()) };
    if h != 0 {
        unsafe { CloseHandle(h) };
    } else {
        let _ = unsafe { Box::from_raw(ptr as *mut F) };
    }
}

fn quote_win_arg(out: &mut String, arg: &str) {
    let needs_quotes = arg.is_empty() || arg.bytes().any(|b| b == b' ' || b == b'\t' || b == b'"');
    if !needs_quotes {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut bs = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            bs += 1;
        } else if ch == '"' {
            for _ in 0..(bs * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            bs = 0;
        } else {
            for _ in 0..bs {
                out.push('\\');
            }
            bs = 0;
            out.push(ch);
        }
    }
    for _ in 0..(bs * 2) {
        out.push('\\');
    }
    out.push('"');
}

pub fn is_existing_file(path: &str) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let w = wide(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
}

pub fn is_existing_dir(path: &str) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let w = wide(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
}

pub fn path_exists(path: &str) -> bool {
    let w = wide(path);
    unsafe { GetFileAttributesW(w.as_ptr()) != 0xFFFF_FFFF }
}

pub fn path_file_id(path: &str) -> Option<(u64, u64)> {
    let w = wide(path);
    // Access = 0 (metadata query only), FILE_SHARE_READ|WRITE|DELETE (7), OPEN_EXISTING (3), FILE_FLAG_BACKUP_SEMANTICS
    let h = unsafe { CreateFileW(w.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0200_0000, 0) };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut info: ByHandleFileInfo = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(h, &mut info) != 0 };
    unsafe { CloseHandle(h) };
    if ok {
        let idx = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
        Some((info.dw_volume_serial_number as u64, idx))
    } else {
        None
    }
}

pub fn move_file(src: &str, dst: &str, replace: bool) -> bool {
    let sw = wide(src);
    let dw = wide(dst);
    // MOVEFILE_REPLACE_EXISTING = 0x1
    unsafe { MoveFileExW(sw.as_ptr(), dw.as_ptr(), if replace { 1 } else { 0 }) != 0 }
}

pub fn create_dir(path: &str) -> bool {
    let w = wide(path);
    unsafe { CreateDirectoryW(w.as_ptr(), std::ptr::null()) != 0 }
}

pub fn delete_file(path: &str) -> bool {
    let w = wide(path);
    unsafe { DeleteFileW(w.as_ptr()) != 0 }
}

pub fn remove_dir_all(path: &str) -> bool {
    let mut w = wide(path);
    w.pop(); // strip trailing NUL; remove_dir_w appends as needed
    while w.last().is_some_and(|&c| c == b'\\' as u16 || c == b'/' as u16) {
        w.pop();
    }
    remove_dir_w(&w)
}

fn remove_dir_w(dir: &[u16]) -> bool {
    const INVALID: u32 = 0xFFFF_FFFF;
    const RO: u32 = 0x1;
    const DIR: u32 = 0x10;
    const REPARSE: u32 = 0x400;

    let mut path_z = Vec::with_capacity(dir.len() + 3);
    path_z.extend_from_slice(dir);
    path_z.push(0);
    let attrs = unsafe { GetFileAttributesW(path_z.as_ptr()) };
    if attrs == INVALID {
        return false;
    }
    if (attrs & RO) != 0 {
        unsafe { SetFileAttributesW(path_z.as_ptr(), attrs & !RO) };
    }
    if (attrs & DIR) == 0 {
        return unsafe { DeleteFileW(path_z.as_ptr()) != 0 };
    }
    if (attrs & REPARSE) != 0 {
        return unsafe { RemoveDirectoryW(path_z.as_ptr()) != 0 };
    }

    path_z.pop();
    path_z.push(b'\\' as u16);
    path_z.push(b'*' as u16);
    path_z.push(0);
    let mut data: Win32FindDataW = unsafe { std::mem::zeroed() };
    let h = unsafe { FindFirstFileW(path_z.as_ptr(), &mut data) };
    if h != INVALID_HANDLE_VALUE {
        let mut child = Vec::with_capacity(dir.len() + 32);
        loop {
            let len = data
                .c_file_name
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(data.c_file_name.len());
            let name = &data.c_file_name[..len];
            let dots = (len == 1 && name[0] == b'.' as u16)
                || (len == 2 && name[0] == b'.' as u16 && name[1] == b'.' as u16);
            if !dots {
                child.clear();
                child.extend_from_slice(dir);
                child.push(b'\\' as u16);
                child.extend_from_slice(name);
                if (data.dw_file_attributes & DIR) != 0 && (data.dw_file_attributes & REPARSE) == 0 {
                    let _ = remove_dir_w(&child);
                } else {
                    child.push(0);
                    if (data.dw_file_attributes & RO) != 0 {
                        unsafe { SetFileAttributesW(child.as_ptr(), data.dw_file_attributes & !RO) };
                    }
                    if (data.dw_file_attributes & DIR) != 0 {
                        unsafe { RemoveDirectoryW(child.as_ptr()) };
                    } else {
                        unsafe { DeleteFileW(child.as_ptr()) };
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut data) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
    path_z.truncate(dir.len());
    path_z.push(0);
    unsafe { RemoveDirectoryW(path_z.as_ptr()) != 0 }
}

fn system_dir() -> Option<String> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

fn windows_dir() -> Option<String> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

fn system_cmd_exe() -> String {
    if let Some(sys) = system_dir() {
        let p = format!("{sys}\\cmd.exe");
        if is_existing_file(&p) {
            return p;
        }
    }
    "C:\\Windows\\System32\\cmd.exe".to_string()
}

fn pathext_list() -> Vec<String> {
    let raw = env_var("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    let mut exts: Vec<String> = raw
        .split(';')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with('.') {
                s.to_string()
            } else {
                format!(".{s}")
            }
        })
        .collect();
    if exts.is_empty() {
        exts = vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()];
    }
    exts
}

/// Resolve an executable without ever searching the application directory or current directory for bare names.
/// Search order for bare names: System32 -> Windows dir -> PATH (with PATHEXT).
fn resolve_program(program: &str) -> Result<String, (u32, String)> {
    if program.is_empty() || program.bytes().any(|b| b == 0) {
        return Err((87, format!("invalid program '{program}'")));
    }
    let exts = pathext_list();
    let has_sep = program.contains('\\') || program.contains('/') || program.contains(':');
    if has_sep {
        if is_existing_file(program) {
            return Ok(program.to_string());
        }
        for ext in &exts {
            let cand = format!("{program}{ext}");
            if is_existing_file(&cand) {
                return Ok(cand);
            }
        }
        return Err((2, format!("failed to run '{program}': file not found")));
    }

    let mut dirs = Vec::new();
    if let Some(sys) = system_dir() {
        dirs.push(sys);
    }
    if let Some(win) = windows_dir() {
        dirs.push(win);
    }
    if let Some(path_env) = env_var("PATH") {
        for raw_dir in path_env.split(';') {
            let dir = raw_dir.trim().trim_matches('"').trim_end_matches(['\\', '/']);
            if dir.is_empty() || dir == "." {
                continue;
            }
            dirs.push(dir.to_string());
        }
    }

    let has_dot = program.contains('.');
    for dir in &dirs {
        if has_dot {
            let direct = format!("{dir}\\{program}");
            if is_existing_file(&direct) {
                return Ok(direct);
            }
        }
        for ext in &exts {
            let cand = format!("{dir}\\{program}{ext}");
            if is_existing_file(&cand) {
                return Ok(cand);
            }
        }
    }
    Err((2, format!("failed to run '{program}': program not found")))
}

fn is_batch_path(path: &str) -> bool {
    let trimmed = path.trim_end_matches(['.', ' ']);
    let lc = trimmed.to_ascii_lowercase();
    lc.ends_with(".cmd") || lc.ends_with(".bat")
}

/// Escape an argument for `cmd.exe /e:ON /v:OFF /d /s /c "..."` per Rust std's CVE-2024-24576 rules.
fn append_bat_arg(out: &mut String, arg: &str) -> Result<(), String> {
    if arg.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
        return Err("batch argument contains CR/LF/NUL which cannot be safely passed to cmd.exe".to_string());
    }
    const UNQUOTED: &str = r"#$*+-./:?@\_";
    let mut quote = arg.is_empty() || arg.ends_with('\\');
    if !quote {
        for ch in arg.chars() {
            let ascii_needs_quotes = ch.is_ascii() && !(ch.is_ascii_alphanumeric() || UNQUOTED.contains(ch));
            if ascii_needs_quotes || ch.is_control() {
                quote = true;
                break;
            }
        }
    }
    if quote {
        out.push('"');
    }
    let mut bs = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            bs += 1;
        } else {
            if ch == '"' {
                for _ in 0..bs {
                    out.push('\\');
                }
                out.push('"');
            } else if ch == '%' {
                // Neutralize %VAR% expansion inside cmd.exe /e:ON /c using zero-length %cd:~,%
                out.push_str("%%cd:~,");
            }
            bs = 0;
        }
        out.push(ch);
    }
    if quote {
        for _ in 0..bs {
            out.push('\\');
        }
        out.push('"');
    }
    Ok(())
}

fn make_bat_cmdline(script: &str, args: &[&str]) -> Result<String, String> {
    if script.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n' | b'"')) || script.ends_with(['\\', '/']) {
        return Err(format!("invalid batch script path '{script}'"));
    }
    let mut cmd = String::from("cmd.exe /e:ON /v:OFF /d /s /c \"\"");
    for ch in script.chars() {
        if ch == '%' {
            cmd.push_str("%%cd:~,");
        }
        cmd.push(if ch == '/' { '\\' } else { ch });
    }
    cmd.push('"');
    for a in args {
        cmd.push(' ');
        append_bat_arg(&mut cmd, a)?;
    }
    cmd.push('"');
    Ok(cmd)
}

pub struct WinChild {
    pub pid: u32,
    proc_handle: isize,
    pub stdout_h: isize,
    pub stderr_h: isize,
}

impl WinChild {
    pub fn spawn(program: &str, args: &[&str], capture: bool) -> Result<Self, String> {
        Self::spawn_in_dir(program, args, capture, None)
    }

    pub fn spawn_in_dir(program: &str, args: &[&str], capture: bool, cwd: Option<&str>) -> Result<Self, String> {
        for a in args {
            if a.bytes().any(|b| b == 0) {
                return Err("argument contains NUL byte".to_string());
            }
        }
        let resolved = resolve_program(program).map_err(|(_, msg)| msg)?;
        if is_batch_path(&resolved) {
            let cmdline = make_bat_cmdline(&resolved, args)?;
            let cmd_exe = system_cmd_exe();
            return Self::spawn_process(&cmd_exe, &cmdline, capture, cwd, program).map_err(|(_, msg)| msg);
        }
        let mut cmdline = String::new();
        quote_win_arg(&mut cmdline, &resolved);
        for a in args {
            cmdline.push(' ');
            quote_win_arg(&mut cmdline, a);
        }
        Self::spawn_process(&resolved, &cmdline, capture, cwd, program).map_err(|(_, msg)| msg)
    }

    pub fn spawn_shell(shell_cmd: &str, capture: bool) -> Result<Self, String> {
        Self::spawn_shell_in_dir(shell_cmd, capture, None)
    }

    pub fn spawn_shell_in_dir(shell_cmd: &str, capture: bool, cwd: Option<&str>) -> Result<Self, String> {
        if shell_cmd.bytes().any(|b| b == 0) {
            return Err("shell command contains NUL byte".to_string());
        }
        let cmd_exe = system_cmd_exe();
        Self::spawn_process(&cmd_exe, &format!("cmd.exe /d /s /c \"{shell_cmd}\""), capture, cwd, "cmd.exe")
            .map_err(|(_, msg)| msg)
    }

    fn spawn_process(
        app_path: &str,
        cmdline: &str,
        capture: bool,
        cwd: Option<&str>,
        label: &str,
    ) -> Result<Self, (u32, String)> {
        let sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: std::ptr::null_mut(),
            b_inherit_handle: 1,
        };

        let mut out_r: isize = INVALID_HANDLE_VALUE;
        let mut out_w: isize = INVALID_HANDLE_VALUE;
        let mut err_r: isize = INVALID_HANDLE_VALUE;
        let mut err_w: isize = INVALID_HANDLE_VALUE;
        let mut nul_h: isize = INVALID_HANDLE_VALUE;

        unsafe {
            if capture {
                if CreatePipe(&mut out_r, &mut out_w, &sa, 0) == 0
                    || CreatePipe(&mut err_r, &mut err_w, &sa, 0) == 0
                {
                    let e = GetLastError();
                    if out_r != INVALID_HANDLE_VALUE { CloseHandle(out_r); CloseHandle(out_w); }
                    if err_r != INVALID_HANDLE_VALUE { CloseHandle(err_r); CloseHandle(err_w); }
                    return Err((e, format!("CreatePipe failed for '{label}': error {e}")));
                }
                SetHandleInformation(out_r, 1, 0); // clear HANDLE_FLAG_INHERIT on parent read ends
                SetHandleInformation(err_r, 1, 0);
            } else {
                let nul_w = wide("NUL");
                nul_h = CreateFileW(nul_w.as_ptr(), 0x4000_0000, 3, &sa, 3, 0, 0); // GENERIC_WRITE, FILE_SHARE_RW, OPEN_EXISTING
            }

            let mut si: StartupInfoW = std::mem::zeroed();
            si.cb = std::mem::size_of::<StartupInfoW>() as u32;
            si.dw_flags = 0x0000_0100; // STARTF_USESTDHANDLES
            si.h_std_input = GetStdHandle(STD_INPUT_HANDLE);
            si.h_std_output = if capture { out_w } else { nul_h };
            si.h_std_error = if capture { err_w } else { nul_h };

            let mut pi: ProcessInformation = std::mem::zeroed();
            let app_w = wide(app_path);
            let mut cmd_w = wide(cmdline);
            let cwd_w = cwd.map(wide);
            let cwd_ptr = cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
            let ok = CreateProcessW(
                app_w.as_ptr(),
                cmd_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // bInheritHandles = TRUE
                0,
                std::ptr::null(),
                cwd_ptr,
                &si,
                &mut pi,
            );

            if out_w != INVALID_HANDLE_VALUE { CloseHandle(out_w); }
            if err_w != INVALID_HANDLE_VALUE { CloseHandle(err_w); }
            if nul_h != INVALID_HANDLE_VALUE { CloseHandle(nul_h); }

            if ok == 0 {
                let e = GetLastError();
                if out_r != INVALID_HANDLE_VALUE { CloseHandle(out_r); }
                if err_r != INVALID_HANDLE_VALUE { CloseHandle(err_r); }
                return Err((e, format!("failed to run '{label}': error {e}")));
            }
            CloseHandle(pi.h_thread);
            Ok(WinChild {
                pid: pi.dw_process_id,
                proc_handle: pi.h_process,
                stdout_h: out_r,
                stderr_h: err_r,
            })
        }
    }

    pub fn try_wait(&self) -> Option<i32> {
        if self.proc_handle == INVALID_HANDLE_VALUE {
            return Some(-1);
        }
        let r = unsafe { WaitForSingleObject(self.proc_handle, 0) };
        if r == 0 {
            let mut code = 0u32;
            unsafe { GetExitCodeProcess(self.proc_handle, &mut code) };
            Some(code as i32)
        } else {
            None
        }
    }

    pub fn wait(&mut self) -> i32 {
        if self.proc_handle == INVALID_HANDLE_VALUE {
            return -1;
        }
        unsafe { WaitForSingleObject(self.proc_handle, 0xFFFF_FFFF) };
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(self.proc_handle, &mut code) };
        unsafe { CloseHandle(self.proc_handle) };
        self.proc_handle = INVALID_HANDLE_VALUE;
        code as i32
    }

    pub fn terminate(&mut self) {
        if self.proc_handle != INVALID_HANDLE_VALUE {
            unsafe { TerminateProcess(self.proc_handle, 1) };
        }
    }

    pub fn close_pipes(&mut self) {
        if self.stdout_h != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.stdout_h) };
            self.stdout_h = INVALID_HANDLE_VALUE;
        }
        if self.stderr_h != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.stderr_h) };
            self.stderr_h = INVALID_HANDLE_VALUE;
        }
    }

    /// Blocking capture of stdout & stderr with optional hard timeout.
    /// Uses blocking ReadFile + WaitForSingleObject (zero Sleep/polling jitter).
    /// Shares reader buffers via Arc<Mutex<Vec<u8>>> and cancels blocked reads with
    /// CancelSynchronousIo so output written before a daemon holds the pipe open is preserved.
    pub fn capture_output(mut self, timeout_ms: Option<u32>) -> (i32, bool, Vec<u8>, Vec<u8>) {
        use std::sync::{Arc, Mutex};

        struct PipeReader {
            h: isize,
            buf: Arc<Mutex<Vec<u8>>>,
        }
        unsafe extern "system" fn read_pipe_thread(arg: *mut c_void) -> u32 {
            let task = unsafe { Box::from_raw(arg as *mut PipeReader) };
            let mut chunk = [0u8; 8192];
            loop {
                let mut got = 0u32;
                let ok = unsafe {
                    ReadFile(task.h, chunk.as_mut_ptr(), chunk.len() as u32, &mut got, std::ptr::null_mut())
                };
                if ok == 0 || got == 0 {
                    break;
                }
                if let Ok(mut b) = task.buf.lock() {
                    b.extend_from_slice(&chunk[..got as usize]);
                }
            }
            unsafe { CloseHandle(task.h) };
            0
        }

        let spawn_reader = |h: isize| -> (isize, Arc<Mutex<Vec<u8>>>) {
            let buf = Arc::new(Mutex::new(Vec::new()));
            if h == INVALID_HANDLE_VALUE {
                return (0, buf);
            }
            let ptr = Box::into_raw(Box::new(PipeReader {
                h,
                buf: Arc::clone(&buf),
            }));
            let th = unsafe { CreateThread(std::ptr::null(), 0, read_pipe_thread, ptr.cast(), 0, std::ptr::null_mut()) };
            if th == 0 {
                // Fallback: close handle and return empty buffer
                unsafe {
                    CloseHandle(h);
                    drop(Box::from_raw(ptr));
                }
                (0, buf)
            } else {
                (th, buf)
            }
        };

        let join_reader = |th: isize, buf: Arc<Mutex<Vec<u8>>>, wait_ms: u32| -> Vec<u8> {
            if th == 0 {
                return Vec::new();
            }
            let mut r = unsafe { WaitForSingleObject(th, wait_ms) };
            if r != 0 {
                // Thread is still blocked in ReadFile (e.g., an inherited grandchild daemon holds the pipe).
                // Cancel its synchronous I/O so it wakes and exits cleanly, then collect everything read so far.
                for _ in 0..5 {
                    unsafe { CancelSynchronousIo(th) };
                    r = unsafe { WaitForSingleObject(th, 100) };
                    if r == 0 {
                        break;
                    }
                }
            }
            unsafe { CloseHandle(th) };
            let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };

        let out_h = std::mem::replace(&mut self.stdout_h, INVALID_HANDLE_VALUE);
        let err_h = std::mem::replace(&mut self.stderr_h, INVALID_HANDLE_VALUE);

        if let Some(ms) = timeout_ms {
            let (t_out, b_out) = spawn_reader(out_h);
            let (t_err, b_err) = spawn_reader(err_h);
            let wait_ms = ms.min(u32::MAX - 1);
            let w = unsafe { WaitForSingleObject(self.proc_handle, wait_ms) };
            let (code, timed_out) = if w == 0 {
                let mut c = 0u32;
                unsafe { GetExitCodeProcess(self.proc_handle, &mut c) };
                unsafe { CloseHandle(self.proc_handle) };
                self.proc_handle = INVALID_HANDLE_VALUE;
                (c as i32, false)
            } else {
                kill_process_tree(self.pid);
                self.terminate();
                unsafe { WaitForSingleObject(self.proc_handle, 2000) };
                unsafe { CloseHandle(self.proc_handle) };
                self.proc_handle = INVALID_HANDLE_VALUE;
                (-1, true)
            };
            let out = join_reader(t_out, b_out, 2000);
            let err = join_reader(t_err, b_err, 2000);
            (code, timed_out, out, err)
        } else {
            let (t_err, b_err) = spawn_reader(err_h);
            let mut out = Vec::new();
            if out_h != INVALID_HANDLE_VALUE {
                let mut chunk = [0u8; 8192];
                loop {
                    let mut got = 0u32;
                    let ok = unsafe {
                        ReadFile(out_h, chunk.as_mut_ptr(), chunk.len() as u32, &mut got, std::ptr::null_mut())
                    };
                    if ok == 0 || got == 0 {
                        break;
                    }
                    out.extend_from_slice(&chunk[..got as usize]);
                }
                unsafe { CloseHandle(out_h) };
            }
            let err = join_reader(t_err, b_err, 0xFFFF_FFFF);
            let code = self.wait();
            (code, false, out, err)
        }
    }
}

impl Drop for WinChild {
    fn drop(&mut self) {
        self.close_pipes();
        if self.proc_handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.proc_handle) };
            self.proc_handle = INVALID_HANDLE_VALUE;
        }
    }
}

// ============================================================================
// Native Win32/NT System, Process, Port, Registry & Authenticode APIs
// Replaces PowerShell CIM, netstat.exe, reg.exe, taskkill.exe & Get-AuthenticodeSignature.
// ============================================================================

pub fn computer_name() -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { GetComputerNameW(buf.as_mut_ptr(), &mut len) } != 0 && len > 0 {
        Some(String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
    } else {
        None
    }
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    max_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct SystemProcessInfo {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    fn NtQueryInformationProcess(
        h: isize,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
}

pub struct WinProc {
    pub pid: u64,
    pub ppid: u64,
    pub rss_kb: u64,
    pub cpu_pct: f64,
    pub name: String,
    pub cmd: String,
}

fn query_system_processes_raw() -> Vec<u8> {
    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    let mut size = 256 * 1024usize;
    for _ in 0..8 {
        let mut buf = vec![0u8; size];
        let mut ret_len = 0u32;
        let st = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if st == 0 {
            return buf;
        }
        if st == STATUS_INFO_LENGTH_MISMATCH {
            size = (ret_len as usize).max(size * 2) + 65536;
        } else {
            break;
        }
    }
    Vec::new()
}

pub fn process_command_line(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;

    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h == 0 {
        return None;
    }
    let mut res = None;
    let mut buf = vec![0u8; 1024];
    for _ in 0..2 {
        let mut ret_len = 0u32;
        let st = unsafe {
            NtQueryInformationProcess(
                h,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if st == 0 && buf.len() >= std::mem::size_of::<UnicodeString>() {
            let us = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
            if !us.buffer.is_null() && us.length > 0 {
                let units = (us.length / 2) as usize;
                let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(us.buffer, units) });
                let trimmed = s.trim().to_string();
                if !trimmed.is_empty() {
                    res = Some(trimmed);
                }
            }
            break;
        }
        if (st == STATUS_INFO_LENGTH_MISMATCH || st == STATUS_BUFFER_TOO_SMALL) && ret_len > 0 {
            buf.resize(ret_len as usize + 64, 0);
        } else {
            break;
        }
    }
    if res.is_none() {
        let mut wbuf = [0u16; 1024];
        let mut wlen = wbuf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(h, 0, wbuf.as_mut_ptr(), &mut wlen) } != 0 && wlen > 0 {
            res = Some(String::from_utf16_lossy(&wbuf[..(wlen as usize).min(wbuf.len())]));
        }
    }
    unsafe { CloseHandle(h) };
    res
}

pub fn process_name_by_pid(pid: u32) -> Option<String> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h == 0 {
        return None;
    }
    let mut wbuf = [0u16; 1024];
    let mut wlen = wbuf.len() as u32;
    let out = if unsafe { QueryFullProcessImageNameW(h, 0, wbuf.as_mut_ptr(), &mut wlen) } != 0 && wlen > 0 {
        let full = String::from_utf16_lossy(&wbuf[..(wlen as usize).min(wbuf.len())]);
        Some(full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string())
    } else {
        None
    };
    unsafe { CloseHandle(h) };
    out
}

#[derive(Clone, Copy, Debug)]
struct ProcSnap {
    pid: u64,
    ppid: u64,
    create_time: i64,
}

fn parse_proc_snaps(raw: &[u8]) -> Vec<ProcSnap> {
    let mut snaps = Vec::with_capacity(256);
    let mut off = 0usize;
    while off + std::mem::size_of::<SystemProcessInfo>() <= raw.len() {
        let p = unsafe { &*(raw.as_ptr().add(off) as *const SystemProcessInfo) };
        snaps.push(ProcSnap {
            pid: p.unique_process_id as u64,
            ppid: p.inherited_from_unique_process_id as u64,
            create_time: p.create_time,
        });
        if p.next_entry_offset == 0 {
            break;
        }
        let next = off.saturating_add(p.next_entry_offset as usize);
        if next <= off {
            break;
        }
        off = next;
    }
    snaps
}

/// Collect `root_pid` and all its validated descendants from a single SystemProcessInfo snapshot.
/// A process is counted as a child only if its `create_time` is strictly later than its parent's,
/// preventing Windows PID reuse and stale parent PIDs from matching unrelated processes.
fn collect_descendants(snaps: &[ProcSnap], root_pid: u64) -> Vec<u64> {
    let Some(root) = snaps.iter().find(|s| s.pid == root_pid) else {
        return Vec::new();
    };
    let mut to_kill: Vec<(u64, i64)> = vec![(root.pid, root.create_time)];
    let mut idx = 0;
    while idx < to_kill.len() {
        let (parent_pid, parent_ct) = to_kill[idx];
        idx += 1;
        for s in snaps {
            if s.pid != 0
                && s.ppid == parent_pid
                && s.create_time > parent_ct
                && !to_kill.iter().any(|&(p, _)| p == s.pid)
            {
                to_kill.push((s.pid, s.create_time));
            }
        }
    }
    to_kill.into_iter().map(|(pid, _)| pid).collect()
}

/// Collect `pid` and its validated ancestor chain (walking ppids where child.create_time > parent.create_time).
fn collect_ancestors(snaps: &[ProcSnap], pid: u64) -> Vec<u64> {
    let Some(mut cur) = snaps.iter().find(|s| s.pid == pid).copied() else {
        return Vec::new();
    };
    let mut chain = vec![cur.pid];
    while cur.ppid != 0 && !chain.contains(&cur.ppid) {
        let Some(parent) = snaps.iter().find(|s| s.pid == cur.ppid).copied() else {
            break;
        };
        if cur.create_time <= parent.create_time {
            break;
        }
        chain.push(parent.pid);
        cur = parent;
    }
    chain
}

fn excluded_pids_for_list(snaps: &[ProcSnap], exclude_pid: u64, exclude_ancestors: bool) -> Vec<u64> {
    if exclude_pid == 0 {
        return Vec::new();
    }
    let mut excluded = vec![exclude_pid];
    if exclude_ancestors {
        for pid in collect_descendants(snaps, exclude_pid) {
            if !excluded.contains(&pid) {
                excluded.push(pid);
            }
        }
        for pid in collect_ancestors(snaps, exclude_pid) {
            if !excluded.contains(&pid) {
                excluded.push(pid);
            }
        }
    } else if let Some(me) = snaps.iter().find(|s| s.pid == exclude_pid) {
        for s in snaps {
            if s.pid != 0 && s.ppid == exclude_pid && s.create_time > me.create_time && !excluded.contains(&s.pid) {
                excluded.push(s.pid);
            }
        }
    }
    excluded
}

/// Fast native process listing via NtQuerySystemInformation + ProcessCommandLineInformation.
/// Skips `exclude_pid` (and its validated direct children; when `exclude_ancestors` is true, also
/// its validated descendants and full ancestor chain), applies optional `filter` (`--match` / `--args`),
/// and stops fetching command lines once `limit` rows are collected.
pub fn list_processes(
    exclude_pid: u64,
    exclude_ancestors: bool,
    filter: Option<&str>,
    in_args: bool,
    limit: usize,
) -> Vec<WinProc> {
    let raw = query_system_processes_raw();
    if raw.is_empty() {
        return Vec::new();
    }
    let mut now_ft = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut now_ft) };
    let now = now_ft as i64;

    // Collect basic info first so we have create_time for every PID in the same snapshot,
    // then filter exclusions and sort by PID so output order matches macOS/Linux `ps`.
    let mut snaps: Vec<ProcSnap> = Vec::with_capacity(256);
    let mut all_entries: Vec<(u64, u64, u64, f64, String)> = Vec::with_capacity(256);
    let mut off = 0usize;
    while off + std::mem::size_of::<SystemProcessInfo>() <= raw.len() {
        let p = unsafe { &*(raw.as_ptr().add(off) as *const SystemProcessInfo) };
        let pid = p.unique_process_id as u64;
        let ppid = p.inherited_from_unique_process_id as u64;
        snaps.push(ProcSnap {
            pid,
            ppid,
            create_time: p.create_time,
        });
        if pid != 0 {
            let name = if !p.image_name.buffer.is_null() && p.image_name.length > 0 {
                let units = (p.image_name.length / 2) as usize;
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p.image_name.buffer, units) })
            } else {
                "System".to_string()
            };
            let rss_kb = (p.working_set_size as u64) / 1024;
            let cpu_pct = if p.create_time > 0 && now > p.create_time {
                let elapsed = (now - p.create_time) as f64;
                let used = (p.kernel_time.saturating_add(p.user_time)).max(0) as f64;
                ((used / elapsed * 1000.0).round() / 10.0).min(100.0 * cpu_count() as f64)
            } else {
                0.0
            };
            all_entries.push((pid, ppid, rss_kb, cpu_pct, name));
        }
        if p.next_entry_offset == 0 {
            break;
        }
        let next = off.saturating_add(p.next_entry_offset as usize);
        if next <= off {
            break;
        }
        off = next;
    }

    let excluded = excluded_pids_for_list(&snaps, exclude_pid, exclude_ancestors);
    let mut entries: Vec<(u64, u64, u64, f64, String)> = all_entries
        .into_iter()
        .filter(|(pid, ..)| !excluded.contains(pid))
        .collect();

    crate::cli::sort_by(&mut entries, |a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(limit.min(entries.len()));
    for (pid, ppid, rss_kb, cpu_pct, name) in entries {
        if out.len() >= limit {
            break;
        }
        let name_hit = filter.is_none_or(|f| name.to_ascii_lowercase().contains(f));
        if !name_hit && !in_args {
            continue;
        }
        let cmd = process_command_line(pid as u32).unwrap_or_else(|| name.clone());
        if !name_hit {
            if let Some(f) = filter {
                if !cmd.to_ascii_lowercase().contains(f) {
                    continue;
                }
            }
        }
        out.push(WinProc {
            pid,
            ppid,
            rss_kb,
            cpu_pct,
            name,
            cmd,
        });
    }
    out
}

/// Kill a process natively via Win32. When `!force`, posts WM_CLOSE to any top-level windows first,
/// then falls back to TerminateProcess if no GUI windows exist or it didn't exit within 250ms.
pub fn kill_pid(pid: u32, force: bool) -> bool {
    const PROCESS_TERMINATE: u32 = 0x0001;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    if pid == 0 {
        return false;
    }
    let h = unsafe { OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid) };
    if h == 0 {
        return false;
    }
    if !force {
        if let Ok(u32_lib) = WinLib::open(b"user32.dll\0") {
            type EnumWindowsFn = unsafe extern "system" fn(unsafe extern "system" fn(isize, isize) -> i32, isize) -> i32;
            type GetWinPidFn = unsafe extern "system" fn(isize, *mut u32) -> u32;
            type PostMsgFn = unsafe extern "system" fn(isize, u32, usize, isize) -> i32;
            type IsVisibleFn = unsafe extern "system" fn(isize) -> i32;
            if let (Ok(enum_w), Ok(get_pid_fn), Ok(post_msg), Ok(is_visible)) = unsafe {
                (
                    u32_lib.sym::<EnumWindowsFn>(b"EnumWindows\0"),
                    u32_lib.sym::<GetWinPidFn>(b"GetWindowThreadProcessId\0"),
                    u32_lib.sym::<PostMsgFn>(b"PostMessageW\0"),
                    u32_lib.sym::<IsVisibleFn>(b"IsWindowVisible\0"),
                )
            } {
                struct CloseCtx {
                    pid: u32,
                    sent: bool,
                    get_pid: GetWinPidFn,
                    post_msg: PostMsgFn,
                    is_visible: IsVisibleFn,
                }
                unsafe extern "system" fn close_cb(hwnd: isize, lparam: isize) -> i32 {
                    let ctx = unsafe { &mut *(lparam as *mut CloseCtx) };
                    let mut wpid = 0u32;
                    unsafe { (ctx.get_pid)(hwnd, &mut wpid) };
                    if wpid == ctx.pid && unsafe { (ctx.is_visible)(hwnd) } != 0 {
                        // WM_CLOSE = 0x0010
                        unsafe { (ctx.post_msg)(hwnd, 0x0010, 0, 0) };
                        ctx.sent = true;
                    }
                    1
                }
                let mut ctx = CloseCtx {
                    pid,
                    sent: false,
                    get_pid: get_pid_fn,
                    post_msg,
                    is_visible,
                };
                unsafe { enum_w(close_cb, &mut ctx as *mut CloseCtx as isize) };
                if ctx.sent {
                    // Like `taskkill /PID` without /F: a GUI app that received WM_CLOSE decides
                    // for itself (it may show a "save changes?" prompt). Never terminate it
                    // unless --force was given.
                    unsafe { WaitForSingleObject(h, 250) };
                    unsafe { CloseHandle(h) };
                    return true;
                }
            }
        }
    }
    let ok = unsafe { TerminateProcess(h, 1) } != 0;
    if ok {
        unsafe { WaitForSingleObject(h, 2000) };
    }
    unsafe { CloseHandle(h) };
    ok
}

/// Kill `root_pid` and all its validated descendant processes natively without spawning taskkill.exe.
pub fn kill_process_tree(root_pid: u32) {
    let raw = query_system_processes_raw();
    let snaps = parse_proc_snaps(&raw);
    let to_kill = collect_descendants(&snaps, root_pid as u64);
    // Kill children first, then root.
    for &pid in to_kill.iter().rev() {
        let _ = kill_pid(pid as u32, true);
    }
}

// ============================================================================
// Native TCP Listening Ports via iphlpapi.dll GetExtendedTcpTable
// ============================================================================

pub struct TcpListenerRow {
    pub pid: u64,
    pub process: Option<String>,
    pub address: String,
    pub port: u16,
}

pub fn list_tcp_listeners(filter_port: Option<u16>) -> Result<Vec<TcpListenerRow>, String> {
    let lib = WinLib::open(b"iphlpapi.dll\0")?;
    type GetExtTcpTableFn = unsafe extern "system" fn(*mut c_void, *mut u32, i32, u32, u32, u32) -> u32;
    let get_table: GetExtTcpTableFn = unsafe { lib.sym(b"GetExtendedTcpTable\0")? };

    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_LISTENER: u32 = 3;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[repr(C)]
    struct MibTcpRowOwnerPid {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        owning_pid: u32,
    }

    #[repr(C)]
    struct MibTcp6RowOwnerPid {
        local_addr: [u8; 16],
        local_scope_id: u32,
        local_port: u32,
        remote_addr: [u8; 16],
        remote_scope_id: u32,
        remote_port: u32,
        state: u32,
        owning_pid: u32,
    }

    let query_family = |family: u32| -> Vec<u8> {
        let mut size = 0u32;
        let rc = unsafe { get_table(std::ptr::null_mut(), &mut size, 0, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
        if (rc != 0 && rc != ERROR_INSUFFICIENT_BUFFER) || size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize + 256];
        let mut sz = buf.len() as u32;
        if unsafe { get_table(buf.as_mut_ptr().cast(), &mut sz, 0, family, TCP_TABLE_OWNER_PID_LISTENER, 0) } == 0 {
            buf.truncate(sz as usize);
            buf
        } else {
            Vec::new()
        }
    };

    let mut pid_cache: Vec<(u32, Option<String>)> = Vec::new();
    let mut lookup_name = |pid: u32| -> Option<String> {
        if let Some((_, cached)) = pid_cache.iter().find(|(p, _)| *p == pid) {
            return cached.clone();
        }
        let name = if pid == 4 {
            Some("System".to_string())
        } else {
            process_name_by_pid(pid)
        };
        pid_cache.push((pid, name.clone()));
        name
    };

    let mut rows = Vec::new();

    // IPv4 listeners
    let v4 = query_family(AF_INET);
    if v4.len() >= 4 {
        let count = u32::from_ne_bytes([v4[0], v4[1], v4[2], v4[3]]) as usize;
        let row_sz = std::mem::size_of::<MibTcpRowOwnerPid>();
        for i in 0..count {
            let off = 4 + i * row_sz;
            if off + row_sz > v4.len() {
                break;
            }
            let r = unsafe { &*(v4.as_ptr().add(off) as *const MibTcpRowOwnerPid) };
            let port = u16::from_be((r.local_port & 0xFFFF) as u16);
            if filter_port.is_some_and(|fp| fp != port) {
                continue;
            }
            let ip = r.local_addr.to_ne_bytes();
            let address = if ip == [0, 0, 0, 0] {
                format!("*:{port}")
            } else {
                format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3])
            };
            let pid = r.owning_pid as u64;
            if !rows.iter().any(|e: &TcpListenerRow| e.pid == pid && e.address == address) {
                rows.push(TcpListenerRow {
                    pid,
                    process: lookup_name(r.owning_pid),
                    address,
                    port,
                });
            }
        }
    }

    // IPv6 listeners
    let v6 = query_family(AF_INET6);
    if v6.len() >= 4 {
        let count = u32::from_ne_bytes([v6[0], v6[1], v6[2], v6[3]]) as usize;
        let row_sz = std::mem::size_of::<MibTcp6RowOwnerPid>();
        for i in 0..count {
            let off = 4 + i * row_sz;
            if off + row_sz > v6.len() {
                break;
            }
            let r = unsafe { &*(v6.as_ptr().add(off) as *const MibTcp6RowOwnerPid) };
            let port = u16::from_be((r.local_port & 0xFFFF) as u16);
            if filter_port.is_some_and(|fp| fp != port) {
                continue;
            }
            let address = if r.local_addr == [0u8; 16] {
                format!("*:{port}")
            } else if r.local_addr == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1] {
                format!("[::1]:{port}")
            } else {
                let mut s = String::from("[");
                for g in 0..8 {
                    if g > 0 {
                        s.push(':');
                    }
                    let w = u16::from_be_bytes([r.local_addr[g * 2], r.local_addr[g * 2 + 1]]);
                    s.push_str(&format!("{w:x}"));
                }
                s.push_str(&format!("]:{port}"));
                s
            };
            let pid = r.owning_pid as u64;
            if !rows.iter().any(|e: &TcpListenerRow| e.pid == pid && e.address == address) {
                rows.push(TcpListenerRow {
                    pid,
                    process: lookup_name(r.owning_pid),
                    address,
                    port,
                });
            }
        }
    }

    Ok(rows)
}

// ============================================================================
// Native Registry Reader via advapi32.dll (replaces reg.exe)
// ============================================================================

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(hkey: isize, sub: *const u16, opts: u32, sam: u32, out: *mut isize) -> i32;
    fn RegQueryValueExW(
        hkey: isize,
        name: *const u16,
        reserved: *const u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegEnumValueW(
        hkey: isize,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *const u32,
        kind: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> i32;
    fn RegQueryInfoKeyW(
        hkey: isize,
        class: *mut u16,
        class_len: *mut u32,
        reserved: *const u32,
        subkeys: *mut u32,
        max_subkey_len: *mut u32,
        max_class_len: *mut u32,
        values: *mut u32,
        max_value_name_len: *mut u32,
        max_value_len: *mut u32,
        sec_desc: *mut u32,
        last_write: *mut u64,
    ) -> i32;
    fn RegCloseKey(hkey: isize) -> i32;
}

fn format_reg_data(kind: u32, data: &[u8]) -> crate::json::Value {
    use crate::json::Value;
    match kind {
        1 | 2 => {
            // REG_SZ / REG_EXPAND_SZ
            let u16s: Vec<u16> = data
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let s = String::from_utf16_lossy(&u16s).trim_end_matches('\0').to_string();
            Value::str_val(s)
        }
        4 if data.len() >= 4 => {
            let v = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            Value::str_val(v.to_string())
        }
        11 if data.len() >= 8 => {
            let v = u64::from_le_bytes([data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]]);
            Value::str_val(v.to_string())
        }
        7 => {
            // REG_MULTI_SZ
            let u16s: Vec<u16> = data
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let parts: Vec<String> = u16s
                .split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            Value::str_val(parts.join("\n"))
        }
        _ => {
            // REG_BINARY or other: hex string
            Value::str_val(crate::crypto::to_hex(data))
        }
    }
}

pub fn reg_query(domain: &str, value_name: Option<&str>) -> Result<crate::json::Value, String> {
    let norm = domain.replace('/', "\\");
    let (hive_str, subkey) = norm.split_once('\\').unwrap_or((&norm, ""));
    let hive: isize = match hive_str.to_ascii_uppercase().as_str() {
        "HKCR" | "HKEY_CLASSES_ROOT" => 0x8000_0000u32 as i32 as isize,
        "HKCU" | "HKEY_CURRENT_USER" => 0x8000_0001u32 as i32 as isize,
        "HKLM" | "HKEY_LOCAL_MACHINE" => 0x8000_0002u32 as i32 as isize,
        "HKU" | "HKEY_USERS" => 0x8000_0003u32 as i32 as isize,
        "HKCC" | "HKEY_CURRENT_CONFIG" => 0x8000_0005u32 as i32 as isize,
        other => return Err(format!("unknown registry root '{other}' (expected HKLM, HKCU, HKCR, HKU, HKCC)")),
    };

    const KEY_READ: u32 = 0x20019;
    let sub_w = wide(subkey);
    let mut hkey: isize = 0;
    let rc = unsafe { RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 {
        return Err(format!("registry open failed for '{domain}' (error {rc})"));
    }

    let result = if let Some(vname) = value_name {
        let name_w = wide(vname);
        let mut kind = 0u32;
        let mut len = 0u32;
        let rc1 = unsafe {
            RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut len)
        };
        if rc1 != 0 {
            Err(format!("registry value '{vname}' not found under '{domain}' (error {rc1})"))
        } else {
            let mut buf = vec![0u8; len as usize];
            let rc2 = unsafe {
                RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr(), &mut len)
            };
            if rc2 != 0 {
                Err(format!("registry read failed for '{vname}' (error {rc2})"))
            } else {
                buf.truncate(len as usize);
                Ok(format_reg_data(kind, &buf))
            }
        }
    } else {
        let mut max_name_len = 0u32;
        let mut max_data_len = 0u32;
        let _ = unsafe {
            RegQueryInfoKeyW(
                hkey,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut max_name_len,
                &mut max_data_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        let mut pairs = Vec::new();
        let mut idx = 0u32;
        let mut retries = 0u32;
        let mut enum_err: Option<String> = None;
        let mut name_buf = vec![0u16; (max_name_len as usize).saturating_add(2).max(512)];
        let mut data_buf = vec![0u8; (max_data_len as usize).saturating_add(64).max(4096)];
        loop {
            let mut nlen = name_buf.len() as u32;
            let mut dlen = data_buf.len() as u32;
            let mut kind = 0u32;
            let rc = unsafe {
                RegEnumValueW(
                    hkey,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut nlen,
                    std::ptr::null(),
                    &mut kind,
                    data_buf.as_mut_ptr(),
                    &mut dlen,
                )
            };
            if rc == 259 {
                // ERROR_NO_MORE_ITEMS
                break;
            }
            if rc == 234 {
                // ERROR_MORE_DATA: either data_buf or name_buf was too small.
                retries += 1;
                if retries > 8 {
                    enum_err = Some(format!(
                        "registry enumerate failed for '{domain}' at index {idx} (error 234)"
                    ));
                    break;
                }
                let mut grew = false;
                if (dlen as usize) > data_buf.len() {
                    data_buf.resize((dlen as usize).saturating_add(64), 0);
                    grew = true;
                }
                if !grew || nlen >= name_buf.len() as u32 {
                    let new_nlen = name_buf.len().saturating_mul(2).min(65536);
                    if new_nlen > name_buf.len() {
                        name_buf.resize(new_nlen, 0);
                    } else {
                        let new_dlen = data_buf.len().saturating_mul(2).max(4096);
                        data_buf.resize(new_dlen, 0);
                    }
                }
                continue;
            }
            if rc != 0 {
                break;
            }
            let vname = String::from_utf16_lossy(&name_buf[..(nlen as usize).min(name_buf.len())]);
            let key_label = if vname.is_empty() { "(Default)".to_string() } else { vname };
            let data_end = (dlen as usize).min(data_buf.len());
            pairs.push((key_label, format_reg_data(kind, &data_buf[..data_end])));
            idx += 1;
            retries = 0;
        }
        match enum_err {
            Some(e) => Err(e),
            None => Ok(crate::json::Value::Object(pairs)),
        }
    };

    unsafe { RegCloseKey(hkey) };
    result
}

// ============================================================================
// Native Authenticode Verification via wintrust.dll + crypt32.dll (replaces PowerShell)
// ============================================================================

pub fn verify_authenticode(path: &str) -> Result<(bool, String, Option<String>, Option<String>), String> {
    const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid {
        d1: 0x00aa_c56b,
        d2: 0xcd44,
        d3: 0x11d0,
        d4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee],
    };
    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_CHOICE_CATALOG: u32 = 2;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_PROV_FLAGS: u32 = 0x0000_0010 | 0x0000_1000; // REVOCATION_CHECK_NONE | CACHE_ONLY_URL_RETRIEVAL
    const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;

    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: isize,
        pg_known_subject: *const Guid,
    }

    #[repr(C)]
    struct WinTrustCatalogInfo {
        cb_struct: u32,
        dw_catalog_version: u32,
        pcwsz_catalog_file_path: *const u16,
        pcwsz_member_tag: *const u16,
        pcwsz_member_file_path: *const u16,
        h_member_file: isize,
        pb_calculated_file_hash: *mut u8,
        cb_calculated_file_hash: u32,
        pc_catalog_context: *const c_void,
        h_cat_admin: *mut c_void,
    }

    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_union: *mut c_void,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[repr(C)]
    struct CatalogInfo {
        cb_struct: u32,
        wsz_catalog_file: [u16; 260],
    }

    #[repr(C)]
    struct CryptoApiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[repr(C)]
    struct CryptAlgorithmIdentifier {
        psz_obj_id: *mut u8,
        parameters: CryptoApiBlob,
    }

    #[repr(C)]
    struct CertInfo {
        dw_version: u32,
        serial_number: CryptoApiBlob,
        signature_algorithm: CryptAlgorithmIdentifier,
        issuer: CryptoApiBlob,
        not_before: u64,
        not_after: u64,
        subject: CryptoApiBlob,
    }

    #[repr(C)]
    struct CertContext {
        dw_cert_encoding_type: u32,
        pb_cert_encoded: *const u8,
        cb_cert_encoded: u32,
        p_cert_info: *const CertInfo,
        h_cert_store: *mut c_void,
    }

    #[repr(C)]
    struct CryptProviderCert {
        cb_struct: u32,
        p_cert: *const CertContext,
    }

    let wt = WinLib::open(b"wintrust.dll\0")?;
    let c32 = WinLib::open(b"crypt32.dll\0")?;

    type WinVerifyTrustFn = unsafe extern "system" fn(isize, *const Guid, *mut WinTrustData) -> i32;
    type ProvDataFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    type SignerFn = unsafe extern "system" fn(*mut c_void, u32, i32, u32) -> *mut c_void;
    type CertFn = unsafe extern "system" fn(*mut c_void, u32) -> *const CryptProviderCert;
    type CertNameToStrWFn = unsafe extern "system" fn(u32, *const CryptoApiBlob, u32, *mut u16, u32) -> u32;

    let win_verify: WinVerifyTrustFn = unsafe { wt.sym(b"WinVerifyTrust\0")? };
    let prov_data_fn: ProvDataFn = unsafe { wt.sym(b"WTHelperProvDataFromStateData\0")? };
    let signer_fn: SignerFn = unsafe { wt.sym(b"WTHelperGetProvSignerFromChain\0")? };
    let cert_fn: CertFn = unsafe { wt.sym(b"WTHelperGetProvCertFromChain\0")? };
    let cert_name_to_str: CertNameToStrWFn = unsafe { c32.sym(b"CertNameToStrW\0")? };

    let extract_names = |state_data: *mut c_void| -> (Option<String>, Option<String>) {
        if state_data.is_null() {
            return (None, None);
        }
        unsafe {
            let pd = prov_data_fn(state_data);
            if pd.is_null() {
                return (None, None);
            }
            let signer = signer_fn(pd, 0, 0, 0);
            if signer.is_null() {
                return (None, None);
            }
            let pcert = cert_fn(signer, 0);
            if pcert.is_null() || (*pcert).p_cert.is_null() || (*(*pcert).p_cert).p_cert_info.is_null() {
                return (None, None);
            }
            let info = &*(*(*pcert).p_cert).p_cert_info;
            let read_blob = |blob: &CryptoApiBlob| -> Option<String> {
                let mut buf = [0u16; 512];
                // X509_ASN_ENCODING = 1, CERT_X500_NAME_STR = 3
                let n = cert_name_to_str(1, blob as *const CryptoApiBlob, 3, buf.as_mut_ptr(), buf.len() as u32);
                if n > 1 {
                    let s = String::from_utf16_lossy(&buf[..(n as usize - 1).min(buf.len())]);
                    Some(s)
                } else {
                    None
                }
            };
            (read_blob(&info.subject), read_blob(&info.issuer))
        }
    };

    let path_w = wide(path);
    let mut file_info = WinTrustFileInfo {
        cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: path_w.as_ptr(),
        h_file: 0,
        pg_known_subject: std::ptr::null(),
    };
    let mut wtd = WinTrustData {
        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_union: (&mut file_info as *mut WinTrustFileInfo).cast(),
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null_mut(),
        dw_prov_flags: WTD_PROV_FLAGS,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };

    let mut hr = unsafe { win_verify(INVALID_HANDLE_VALUE, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut wtd) };
    let (mut subject, mut issuer) = extract_names(wtd.h_wvt_state_data);
    wtd.dw_state_action = WTD_STATEACTION_CLOSE;
    unsafe { win_verify(INVALID_HANDLE_VALUE, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut wtd) };

    // If not embedded-signed, check Windows security catalogs (many OS binaries like notepad.exe are catalog-signed).
    if hr as u32 == TRUST_E_NOSIGNATURE {
        type AcquireCtx2Fn = unsafe extern "system" fn(*mut *mut c_void, *const Guid, *const u16, *const c_void, u32) -> i32;
        type CalcHash2Fn = unsafe extern "system" fn(*mut c_void, isize, *mut u32, *mut u8, u32) -> i32;
        type EnumCatFn = unsafe extern "system" fn(*mut c_void, *const u8, u32, u32, *mut *mut c_void) -> *mut c_void;
        type CatInfoFn = unsafe extern "system" fn(*mut c_void, *mut CatalogInfo, u32) -> i32;
        type RelCatFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> i32;
        type RelCtxFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;

        if let (Ok(acq), Ok(calc), Ok(enum_cat), Ok(cat_info), Ok(rel_cat), Ok(rel_ctx)) = unsafe {
            (
                wt.sym::<AcquireCtx2Fn>(b"CryptCATAdminAcquireContext2\0"),
                wt.sym::<CalcHash2Fn>(b"CryptCATAdminCalcHashFromFileHandle2\0"),
                wt.sym::<EnumCatFn>(b"CryptCATAdminEnumCatalogFromHash\0"),
                wt.sym::<CatInfoFn>(b"CryptCATCatalogInfoFromContext\0"),
                wt.sym::<RelCatFn>(b"CryptCATAdminReleaseCatalogContext\0"),
                wt.sym::<RelCtxFn>(b"CryptCATAdminReleaseContext\0"),
            )
        } {
            let hfile = unsafe {
                // GENERIC_READ (0x80000000), FILE_SHARE_READ|WRITE|DELETE (7), OPEN_EXISTING (3)
                CreateFileW(path_w.as_ptr(), 0x8000_0000, 7, std::ptr::null(), 3, 0, 0)
            };
            if hfile != INVALID_HANDLE_VALUE {
                for alg in ["SHA256", "SHA1"] {
                    let alg_w = wide(alg);
                    let mut h_admin: *mut c_void = std::ptr::null_mut();
                    if unsafe { acq(&mut h_admin, std::ptr::null(), alg_w.as_ptr(), std::ptr::null(), 0) } == 0 {
                        continue;
                    }
                    let mut hash_len = 0u32;
                    let _ = unsafe { calc(h_admin, hfile, &mut hash_len, std::ptr::null_mut(), 0) };
                    if hash_len > 0 && hash_len <= 64 {
                        let mut hash = vec![0u8; hash_len as usize];
                        if unsafe { calc(h_admin, hfile, &mut hash_len, hash.as_mut_ptr(), 0) } != 0 {
                            let h_cat = unsafe { enum_cat(h_admin, hash.as_ptr(), hash_len, 0, std::ptr::null_mut()) };
                            if !h_cat.is_null() {
                                let mut ci = CatalogInfo {
                                    cb_struct: std::mem::size_of::<CatalogInfo>() as u32,
                                    wsz_catalog_file: [0u16; 260],
                                };
                                if unsafe { cat_info(h_cat, &mut ci, 0) } != 0 {
                                    let tag = crate::crypto::to_hex(&hash).to_ascii_uppercase();
                                    let tag_w = wide(&tag);
                                    let mut wci = WinTrustCatalogInfo {
                                        cb_struct: std::mem::size_of::<WinTrustCatalogInfo>() as u32,
                                        dw_catalog_version: 0,
                                        pcwsz_catalog_file_path: ci.wsz_catalog_file.as_ptr(),
                                        pcwsz_member_tag: tag_w.as_ptr(),
                                        pcwsz_member_file_path: path_w.as_ptr(),
                                        h_member_file: hfile,
                                        pb_calculated_file_hash: hash.as_mut_ptr(),
                                        cb_calculated_file_hash: hash_len,
                                        pc_catalog_context: std::ptr::null(),
                                        h_cat_admin: h_admin,
                                    };
                                    let mut cwtd = WinTrustData {
                                        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
                                        p_policy_callback_data: std::ptr::null_mut(),
                                        p_sip_client_data: std::ptr::null_mut(),
                                        dw_ui_choice: WTD_UI_NONE,
                                        fdw_revocation_checks: WTD_REVOKE_NONE,
                                        dw_union_choice: WTD_CHOICE_CATALOG,
                                        p_union: (&mut wci as *mut WinTrustCatalogInfo).cast(),
                                        dw_state_action: WTD_STATEACTION_VERIFY,
                                        h_wvt_state_data: std::ptr::null_mut(),
                                        pwsz_url_reference: std::ptr::null_mut(),
                                        dw_prov_flags: WTD_PROV_FLAGS,
                                        dw_ui_context: 0,
                                        p_signature_settings: std::ptr::null_mut(),
                                    };
                                    hr = unsafe { win_verify(INVALID_HANDLE_VALUE, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut cwtd) };
                                    let (s, i) = extract_names(cwtd.h_wvt_state_data);
                                    subject = s;
                                    issuer = i;
                                    cwtd.dw_state_action = WTD_STATEACTION_CLOSE;
                                    unsafe { win_verify(INVALID_HANDLE_VALUE, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut cwtd) };
                                }
                                unsafe { rel_cat(h_admin, h_cat, 0) };
                                unsafe { rel_ctx(h_admin, 0) };
                                break;
                            }
                        }
                    }
                    unsafe { rel_ctx(h_admin, 0) };
                }
                unsafe { CloseHandle(hfile) };
            }
        }
    }

    let status = match hr as u32 {
        0 => "Valid".to_string(),
        0x800B_0100 => "NotSigned".to_string(),
        0x8009_6010 => "HashMismatch".to_string(),
        0x800B_0101 => "Expired".to_string(),
        0x800B_0109 | 0x800B_010A | 0x800B_0111 => "Untrusted".to_string(),
        code => format!("Error(0x{code:08x})"),
    };
    Ok((hr == 0, status, subject, issuer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_var_distinguishes_empty_from_unset() {
        let key = "DAKUN_TEST_EMPTY_ENV_VAR_91827";
        let kw = wide(key);
        unsafe { SetEnvironmentVariableW(kw.as_ptr(), std::ptr::null()) };
        assert_eq!(env_var(key), None);

        let empty = wide("");
        assert_ne!(unsafe { SetEnvironmentVariableW(kw.as_ptr(), empty.as_ptr()) }, 0);
        assert_eq!(env_var(key), Some(String::new()));

        let non_ascii = wide("café");
        assert_ne!(unsafe { SetEnvironmentVariableW(kw.as_ptr(), non_ascii.as_ptr()) }, 0);
        assert_eq!(env_var(key), Some("café".to_string()));

        unsafe { SetEnvironmentVariableW(kw.as_ptr(), std::ptr::null()) };
        assert_eq!(env_var(key), None);
    }

    #[test]
    fn resolve_program_prefers_system32_and_never_searches_cwd() {
        let resolved = resolve_program("cmd").expect("cmd must resolve");
        let sys = system_dir().expect("system dir").to_ascii_lowercase();
        assert!(
            resolved.to_ascii_lowercase().starts_with(&sys),
            "expected System32 cmd.exe, got {resolved}"
        );

        let planted = std::env::current_dir()
            .unwrap()
            .join("dakun_planted_probe_91827.exe");
        std::fs::write(&planted, b"MZ").unwrap();
        let res = resolve_program("dakun_planted_probe_91827");
        let _ = std::fs::remove_file(&planted);
        assert!(res.is_err(), "bare name must not resolve planted file in cwd: {res:?}");
    }

    #[test]
    fn batch_escaping_blocks_injection_and_preserves_metachars() {
        let dir = std::env::temp_dir().join(format!("dakun bat test {}", get_pid()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("check.cmd");
        let sentinel = dir.join("pwned.txt");
        let _ = std::fs::remove_file(&sentinel);
        // Use %* / %~1 safely by calling powershell or printing args with delayed expansion off.
        // In batch, `set "A=%~1"` fails if %1 contains quotes, so pass args to a small python/dakun or
        // simply echo via `setlocal EnableDelayedExpansion`? Even simpler: have the batch script echo `OK`
        // AND write its raw args to stdout using `echo [%1] [%2] [%3] [%4]`.
        std::fs::write(&script, "@echo off\r\necho A1=%1\r\necho A2=%2\r\necho A3=%3\r\necho A4=%4\r\n").unwrap();
        let script_s = script.to_string_lossy().into_owned();
        let pwn_arg = format!("x&echo PWNED>\"{}\"", sentinel.display());

        let (code, stdout, stderr) = crate::cli::run_cmd_capture(
            &script_s,
            &[&pwn_arg, "%PATH%", "a^b", "q\"u&echo PWNED"],
        )
        .expect("batch execution should succeed");

        assert_eq!(code, 0, "stderr={stderr}");
        assert!(!sentinel.exists(), "command injection ran! stdout={stdout}");
        assert!(!stdout.contains("System32"), "%PATH% was expanded! stdout={stdout}");
        assert!(stdout.contains("%PATH%"), "literal %PATH% missing: {stdout}");
        assert!(stdout.contains("a^b"), "literal a^b missing: {stdout}");
        assert!(!stdout.lines().any(|l| l.trim() == "PWNED"), "quoted injection ran: {stdout}");

        // Arguments containing CR or LF must be rejected cleanly.
        let err = crate::cli::run_cmd_capture(&script_s, &["ok\necho PWNED"]).unwrap_err();
        assert!(err.contains("CR/LF"), "expected CR/LF rejection, got: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_ps_ports_reg_and_authenticode_work() {
        // 1. Native process listing: find self by passing exclude_pid = 0
        let me = get_pid() as u64;
        let procs = list_processes(0, false, None, false, usize::MAX);
        assert!(procs.len() > 5, "expected real process list, got {}", procs.len());
        let self_proc = procs.iter().find(|p| p.pid == me).expect("must find own PID");
        assert!(self_proc.rss_kb > 0, "expected non-zero RSS for self");
        assert!(!self_proc.name.is_empty());
        assert!(!self_proc.cmd.is_empty());

        // 2. Native TCP listeners: bind a real port and verify we see it with our PID and process name
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let rows = list_tcp_listeners(Some(port)).expect("GetExtendedTcpTable should succeed");
        assert!(
            rows.iter().any(|r| r.port == port && r.pid == me && r.process.is_some()),
            "expected listener on port {port} owned by {me}"
        );
        drop(listener);

        // 3. Native Registry read
        let prod = reg_query(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", Some("ProductName"))
            .expect("reg_query ProductName should succeed");
        assert!(prod.as_str().is_some_and(|s| s.contains("Windows")), "unexpected ProductName: {prod:?}");

        // 4. Native Authenticode verification on signed Windows binary
        let (signed, status, subject, issuer) =
            verify_authenticode(r"C:\Windows\System32\notepad.exe").expect("verify_authenticode should succeed");
        assert!(signed, "notepad.exe should be signed, got status={status}");
        assert_eq!(status, "Valid");
        assert!(subject.as_deref().is_some_and(|s| s.contains("Microsoft")), "subject={subject:?}");
        assert!(issuer.as_deref().is_some_and(|s| s.contains("Microsoft")), "issuer={issuer:?}");
    }

    #[test]
    fn proc_tree_and_ancestors_validate_create_time() {
        let snaps = vec![
            // Older unrelated process (e.g., explorer.exe) whose stale ppid happens to equal reused PID 500
            ProcSnap { pid: 600, ppid: 500, create_time: 200 },
            // Explorer's own child
            ProcSnap { pid: 601, ppid: 600, create_time: 300 },
            // Reused PID 400 started AFTER shell 450 (stale ppid link must break ancestor walk)
            ProcSnap { pid: 400, ppid: 4, create_time: 5800 },
            // Shell (PID 450) whose original parent PID 400 exited and was reused
            ProcSnap { pid: 450, ppid: 400, create_time: 4000 },
            // Root process (reused PID 500) spawned by shell 450
            ProcSnap { pid: 500, ppid: 450, create_time: 5000 },
            // Real child and grandchild of PID 500
            ProcSnap { pid: 700, ppid: 500, create_time: 5100 },
            ProcSnap { pid: 701, ppid: 700, create_time: 5200 },
            // Equal create_time must not count as child
            ProcSnap { pid: 702, ppid: 500, create_time: 5000 },
        ];

        // 1. Descendant tree must include real descendants only, never stale explorer (600/601) or equal-time (702)
        let desc = collect_descendants(&snaps, 500);
        assert_eq!(desc, vec![500, 700, 701]);
        assert!(collect_descendants(&snaps, 9999).is_empty());

        // 2. Ancestor walk from 700 walks 700 -> 500 -> 450 and stops before reused PID 400 (ct 5800 > 4000)
        let anc = collect_ancestors(&snaps, 700);
        assert_eq!(anc, vec![700, 500, 450]);

        // 3. list_processes exclusion without ancestors excludes self (500) and real direct child (700), not stale 600
        let excl_ps = excluded_pids_for_list(&snaps, 500, false);
        assert!(excl_ps.contains(&500));
        assert!(excl_ps.contains(&700));
        assert!(!excl_ps.contains(&600));
        assert!(!excl_ps.contains(&450));

        // 4. list_processes exclusion with ancestors excludes self (700), descendants (701), and valid ancestors (500, 450), not 400 or 600
        let excl_kill = excluded_pids_for_list(&snaps, 700, true);
        assert!(excl_kill.contains(&700));
        assert!(excl_kill.contains(&701));
        assert!(excl_kill.contains(&500));
        assert!(excl_kill.contains(&450));
        assert!(!excl_kill.contains(&400));
        assert!(!excl_kill.contains(&600));
    }

    #[test]
    fn capture_output_preserves_stdout_when_daemon_holds_pipe() {
        let dir = std::env::temp_dir().join(format!("dakun_daemon_cap_{}", get_pid()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("daemon.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho BEFORE_DAEMON_OUTPUT\r\nstart /b \"\" cmd /c \"ping -n 5 127.0.0.1 >nul\"\r\n",
        )
        .unwrap();
        let script_s = script.to_string_lossy().into_owned();
        let child = WinChild::spawn(&script_s, &[], true).expect("spawn daemon.cmd");
        let (code, timed_out, out, _err) = child.capture_output(Some(10_000));
        let stdout = String::from_utf8_lossy(&out);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0);
        assert!(!timed_out);
        assert!(
            stdout.contains("BEFORE_DAEMON_OUTPUT"),
            "expected stdout preserved after reader timeout, got: {stdout:?}"
        );
    }

    #[test]
    fn reg_query_enumerates_long_value_name_without_hanging() {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegCreateKeyExW(
                hkey: isize,
                sub: *const u16,
                reserved: u32,
                class: *const u16,
                opts: u32,
                sam: u32,
                sa: *const c_void,
                out: *mut isize,
                disp: *mut u32,
            ) -> i32;
            fn RegSetValueExW(
                hkey: isize,
                name: *const u16,
                reserved: u32,
                kind: u32,
                data: *const u8,
                len: u32,
            ) -> i32;
            fn RegDeleteKeyW(hkey: isize, sub: *const u16) -> i32;
        }
        const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
        const KEY_ALL_ACCESS: u32 = 0xF003F;
        let sub = format!("Software\\dakun_reg_long_test_{}", get_pid());
        let sub_w = wide(&sub);
        let mut hkey: isize = 0;
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_ALL_ACCESS,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0, "RegCreateKeyExW failed: {rc}");
        let long_name = "k".repeat(600);
        let name_w = wide(&long_name);
        let val_w = wide("ok_long_value");
        let rc_set = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                1, // REG_SZ
                val_w.as_ptr() as *const u8,
                (val_w.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        assert_eq!(rc_set, 0, "RegSetValueExW failed: {rc_set}");

        let queried = reg_query(&format!("HKCU\\{sub}"), None);
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, sub_w.as_ptr()) };

        let obj = queried.expect("reg_query must succeed on >512-unit value name");
        let got = obj.get(&long_name).and_then(|v| v.as_str());
        assert_eq!(got, Some("ok_long_value"));
    }

    #[test]
    fn winhttp_follows_and_disables_redirects() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut req = [0u8; 1024];
                let n = stream.read(&mut req).unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                let resp = if head.starts_with("GET /start ") {
                    "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\narrived"
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let url = format!("http://127.0.0.1:{port}/start");
        let r_follow = winhttp_request("GET", &url, &[], None, 5, true)
            .expect("winhttp follow_redirects=true should succeed");
        assert_eq!(r_follow.status, 200);
        assert_eq!(r_follow.body, b"arrived");

        let r_nofollow = winhttp_request("GET", &url, &[], None, 5, false)
            .expect("winhttp follow_redirects=false should succeed");
        assert_eq!(r_nofollow.status, 302);
        let _ = handle.join();
    }
}
