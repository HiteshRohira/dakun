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
            (f.set_option)(h_req, 63, &disable as *const u32 as *const c_void, 4);
        } else {
            // WINHTTP_OPTION_REDIRECT_POLICY (88) = ALWAYS (2)
            let policy: u32 = 2;
            (f.set_option)(h_req, 88, &policy as *const u32 as *const c_void, 4);
            // WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS (84) = 10
            let max_redirs: u32 = 10;
            (f.set_option)(h_req, 84, &max_redirs as *const u32 as *const c_void, 4);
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

#[link(name = "kernel32")]
unsafe extern "system" {
    fn Sleep(ms: u32);
    fn GetStdHandle(n_std_handle: u32) -> isize;
    fn WriteFile(h: isize, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ReadFile(h: isize, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetConsoleMode(h: isize, mode: *mut u32) -> i32;
    fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, size: u32) -> u32;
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
    fn PeekNamedPipe(
        h: isize,
        buf: *mut u8,
        size: u32,
        read: *mut u32,
        avail: *mut u32,
        left: *mut u32,
    ) -> i32;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn GetExitCodeProcess(h: isize, code: *mut u32) -> i32;
    fn TerminateProcess(h: isize, code: u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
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
    unsafe { Sleep(ms.min(u32::MAX as u64) as u32) };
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
    unsafe { GetConsoleMode(h, &mut mode) != 0 }
}

pub fn env_var(key: &str) -> Option<String> {
    let k = wide(key);
    let len = unsafe { GetEnvironmentVariableW(k.as_ptr(), std::ptr::null_mut(), 0) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let got = unsafe { GetEnvironmentVariableW(k.as_ptr(), buf.as_mut_ptr(), len) };
    if got == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..got as usize]))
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

pub struct WinChild {
    pub pid: u32,
    proc_handle: isize,
    pub stdout_h: isize,
    pub stderr_h: isize,
}

impl WinChild {
    pub fn spawn(program: &str, args: &[&str], capture: bool) -> Result<Self, String> {
        let mut cmdline = String::new();
        quote_win_arg(&mut cmdline, program);
        for a in args {
            cmdline.push(' ');
            quote_win_arg(&mut cmdline, a);
        }
        let is_batch = program.to_ascii_lowercase().ends_with(".cmd")
            || program.to_ascii_lowercase().ends_with(".bat");
        if is_batch {
            return Self::spawn_raw_cmdline(&format!("cmd.exe /C {cmdline}"), capture, program)
                .map_err(|(_, msg)| msg);
        }
        match Self::spawn_raw_cmdline(&cmdline, capture, program) {
            Ok(c) => Ok(c),
            Err((193, _)) => {
                // ERROR_BAD_EXE_FORMAT: likely a .cmd/.bat script resolved on PATH
                Self::spawn_raw_cmdline(&format!("cmd.exe /C {cmdline}"), capture, program)
                    .map_err(|(_, msg)| msg)
            }
            Err((_, msg)) => Err(msg),
        }
    }

    pub fn spawn_shell(shell_cmd: &str, capture: bool) -> Result<Self, String> {
        Self::spawn_raw_cmdline(&format!("cmd.exe /C {shell_cmd}"), capture, "cmd.exe")
            .map_err(|(_, msg)| msg)
    }

    fn spawn_raw_cmdline(cmdline: &str, capture: bool, label: &str) -> Result<Self, (u32, String)> {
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
            let mut cmd_w = wide(cmdline);
            let ok = CreateProcessW(
                std::ptr::null(),
                cmd_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // bInheritHandles = TRUE
                0,
                std::ptr::null(),
                std::ptr::null(),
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

    /// Non-blocking drain of any available bytes from stdout/stderr pipes.
    /// Returns true if any bytes were read.
    pub fn drain_pipes(&mut self, out: &mut Vec<u8>, err: &mut Vec<u8>) -> bool {
        let mut got_any = false;
        let mut buf = [0u8; 4096];
        for (h_slot, dst) in [(&mut self.stdout_h, out), (&mut self.stderr_h, err)] {
            while *h_slot != INVALID_HANDLE_VALUE {
                let mut avail = 0u32;
                let ok = unsafe {
                    PeekNamedPipe(
                        *h_slot,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        &mut avail,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    unsafe { CloseHandle(*h_slot) };
                    *h_slot = INVALID_HANDLE_VALUE;
                    break;
                }
                if avail == 0 {
                    break;
                }
                let want = (avail as usize).min(buf.len()) as u32;
                let mut got = 0u32;
                let rok = unsafe { ReadFile(*h_slot, buf.as_mut_ptr(), want, &mut got, std::ptr::null_mut()) };
                if rok != 0 && got > 0 {
                    dst.extend_from_slice(&buf[..got as usize]);
                    got_any = true;
                } else {
                    unsafe { CloseHandle(*h_slot) };
                    *h_slot = INVALID_HANDLE_VALUE;
                    break;
                }
            }
        }
        got_any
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
