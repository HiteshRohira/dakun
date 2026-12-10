//! Domain 3: Cross-Platform Screen Capture, Recording, Window Control & Clipboard.
//! Uses native OS APIs (CoreGraphics FFI on macOS, Win32 FFI on Windows) for instant <2ms window/display queries.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::json::Value;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "displays" => cmd_displays(args),
        "windows" => cmd_windows(args),
        "focus" => cmd_focus(args),
        "move" => cmd_move(args),
        "capture" => cmd_capture(args),
        "record" => cmd_record(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun screen <subcommand>
  displays                     List connected and virtual displays with exact bounds
  windows [--app name]         List visible desktop windows (ID, app, title, PID, bounds)
  focus <app_or_title>         Bring application or window to front
  move <app> --box x,y,w,h     Move and resize an application's front window
  capture -o <out.png>         Capture display (--display N), window (--window ID), or region (--box x,y,w,h)
  record -o <out.mp4> --duration 5  Bounded screen recording via FFmpeg",
            );
            Ok(())
        }
        other => Err(format!("unknown screen subcommand '{other}' (try 'dakun screen help')")),
    }
}

// --- Lazy macOS CoreGraphics + CoreFoundation FFI (zero launch-time dyld cost!) ---
#[cfg(target_os = "macos")]
mod mac_cg {
    use crate::dylib::Lib;
    use crate::json::Value;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicPtr, Ordering};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    struct CgFns {
        get_active_displays: unsafe extern "C" fn(u32, *mut u32, *mut u32) -> i32,
        display_bounds: unsafe extern "C" fn(u32) -> CGRect,
        display_px_wide: unsafe extern "C" fn(u32) -> usize,
        display_px_high: unsafe extern "C" fn(u32) -> usize,
        main_display_id: unsafe extern "C" fn() -> u32,
        window_list_copy: unsafe extern "C" fn(u32, u32) -> *const c_void,

        cf_array_count: unsafe extern "C" fn(*const c_void) -> isize,
        cf_array_at: unsafe extern "C" fn(*const c_void, isize) -> *const c_void,
        cf_dict_get: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
        cf_str_create: unsafe extern "C" fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void,
        cf_str_get_cstr: unsafe extern "C" fn(*const c_void, *mut u8, isize, u32) -> u8,
        cf_num_get_val: unsafe extern "C" fn(*const c_void, isize, *mut c_void) -> u8,
        cf_release: unsafe extern "C" fn(*const c_void),
    }

    static CG: AtomicPtr<CgFns> = AtomicPtr::new(std::ptr::null_mut());

    fn cg() -> Option<&'static CgFns> {
        let p = CG.load(Ordering::Acquire);
        if !p.is_null() {
            return Some(unsafe { &*p });
        }
        let cg = Lib::open("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics").ok()?;
        let cf = Lib::open("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation").ok()?;
        let fns = Box::into_raw(Box::new(unsafe {
            CgFns {
                get_active_displays: cg.sym(b"CGGetActiveDisplayList\0").ok()?,
                display_bounds: cg.sym(b"CGDisplayBounds\0").ok()?,
                display_px_wide: cg.sym(b"CGDisplayPixelsWide\0").ok()?,
                display_px_high: cg.sym(b"CGDisplayPixelsHigh\0").ok()?,
                main_display_id: cg.sym(b"CGMainDisplayID\0").ok()?,
                window_list_copy: cg.sym(b"CGWindowListCopyWindowInfo\0").ok()?,

                cf_array_count: cf.sym(b"CFArrayGetCount\0").ok()?,
                cf_array_at: cf.sym(b"CFArrayGetValueAtIndex\0").ok()?,
                cf_dict_get: cf.sym(b"CFDictionaryGetValue\0").ok()?,
                cf_str_create: cf.sym(b"CFStringCreateWithBytes\0").ok()?,
                cf_str_get_cstr: cf.sym(b"CFStringGetCString\0").ok()?,
                cf_num_get_val: cf.sym(b"CFNumberGetValue\0").ok()?,
                cf_release: cf.sym(b"CFRelease\0").ok()?,
            }
        }));
        CG.store(fns, Ordering::Release);
        Some(unsafe { &*fns })
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
    const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
    const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

    fn cf_str(f: &CgFns, s: &str) -> *const c_void {
        unsafe {
            (f.cf_str_create)(
                std::ptr::null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        }
    }

    fn read_cf_string(f: &CgFns, ptr: *const c_void) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut buf = [0u8; 512];
        let ok = unsafe { (f.cf_str_get_cstr)(ptr, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }

    fn read_cf_i64(f: &CgFns, ptr: *const c_void) -> Option<i64> {
        if ptr.is_null() {
            return None;
        }
        let mut out: i64 = 0;
        let ok = unsafe { (f.cf_num_get_val)(ptr, K_CF_NUMBER_SINT64_TYPE, (&mut out as *mut i64).cast()) };
        if ok != 0 { Some(out) } else { None }
    }

    fn read_cf_f64(f: &CgFns, ptr: *const c_void) -> Option<f64> {
        if ptr.is_null() {
            return None;
        }
        let mut out: f64 = 0.0;
        let ok = unsafe { (f.cf_num_get_val)(ptr, K_CF_NUMBER_FLOAT64_TYPE, (&mut out as *mut f64).cast()) };
        if ok != 0 { Some(out) } else { None }
    }

    pub fn displays() -> Vec<Value> {
        let Some(f) = cg() else { return Vec::new(); };
        let mut ids = [0u32; 16];
        let mut count = 0u32;
        let main_id = unsafe { (f.main_display_id)() };
        let rc = unsafe { (f.get_active_displays)(16, ids.as_mut_ptr(), &mut count) };
        if rc != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &id in &ids[..count as usize] {
            let b = unsafe { (f.display_bounds)(id) };
            let pw = unsafe { (f.display_px_wide)(id) };
            let ph = unsafe { (f.display_px_high)(id) };
            out.push(Value::obj(vec![
                ("id", Value::uint(id as u64)),
                ("is_main", Value::Bool(id == main_id)),
                ("x", Value::num(b.origin.x)),
                ("y", Value::num(b.origin.y)),
                ("width", Value::num(b.size.width)),
                ("height", Value::num(b.size.height)),
                ("pixel_width", Value::uint(pw as u64)),
                ("pixel_height", Value::uint(ph as u64)),
            ]));
        }
        out
    }

    pub fn windows(filter_app: Option<&str>) -> Vec<Value> {
        let Some(f) = cg() else { return Vec::new(); };
        let arr = unsafe {
            (f.window_list_copy)(
                K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
                0,
            )
        };
        if arr.is_null() {
            return Vec::new();
        }
        let k_owner = cf_str(f, "kCGWindowOwnerName");
        let k_name = cf_str(f, "kCGWindowName");
        let k_pid = cf_str(f, "kCGWindowOwnerPID");
        let k_num = cf_str(f, "kCGWindowNumber");
        let k_layer = cf_str(f, "kCGWindowLayer");
        let k_bounds = cf_str(f, "kCGWindowBounds");
        let k_x = cf_str(f, "X");
        let k_y = cf_str(f, "Y");
        let k_w = cf_str(f, "Width");
        let k_h = cf_str(f, "Height");

        let filter_lc = filter_app.map(|s| s.to_ascii_lowercase());
        let count = unsafe { (f.cf_array_count)(arr) };
        let mut out = Vec::new();

        for i in 0..count {
            let dict = unsafe { (f.cf_array_at)(arr, i) };
            if dict.is_null() {
                continue;
            }
            let layer = read_cf_i64(f, unsafe { (f.cf_dict_get)(dict, k_layer) }).unwrap_or(0);
            if layer != 0 {
                continue;
            }
            let owner = read_cf_string(f, unsafe { (f.cf_dict_get)(dict, k_owner) }).unwrap_or_default();
            let title = read_cf_string(f, unsafe { (f.cf_dict_get)(dict, k_name) }).unwrap_or_default();
            if let Some(ref f_str) = filter_lc {
                if !owner.to_ascii_lowercase().contains(f_str) && !title.to_ascii_lowercase().contains(f_str) {
                    continue;
                }
            }
            let pid = read_cf_i64(f, unsafe { (f.cf_dict_get)(dict, k_pid) }).unwrap_or(0);
            let wid = read_cf_i64(f, unsafe { (f.cf_dict_get)(dict, k_num) }).unwrap_or(0);
            let bdict = unsafe { (f.cf_dict_get)(dict, k_bounds) };
            let (x, y, w, h) = if !bdict.is_null() {
                (
                    read_cf_f64(f, unsafe { (f.cf_dict_get)(bdict, k_x) }).unwrap_or(0.0),
                    read_cf_f64(f, unsafe { (f.cf_dict_get)(bdict, k_y) }).unwrap_or(0.0),
                    read_cf_f64(f, unsafe { (f.cf_dict_get)(bdict, k_w) }).unwrap_or(0.0),
                    read_cf_f64(f, unsafe { (f.cf_dict_get)(bdict, k_h) }).unwrap_or(0.0),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            if w < 10.0 || h < 10.0 {
                continue;
            }
            out.push(Value::obj(vec![
                ("window_id", Value::int(wid)),
                ("pid", Value::int(pid)),
                ("app", Value::str_val(owner)),
                ("title", Value::str_val(title)),
                ("x", Value::num(x)),
                ("y", Value::num(y)),
                ("width", Value::num(w)),
                ("height", Value::num(h)),
            ]));
        }

        unsafe {
            for k in [k_owner, k_name, k_pid, k_num, k_layer, k_bounds, k_x, k_y, k_w, k_h, arr] {
                if !k.is_null() {
                    (f.cf_release)(k);
                }
            }
        }
        out
    }
}

// --- Native Windows Win32 FFI (zero PowerShell / C# Add-Type overhead!) ---
#[cfg(target_os = "windows")]
mod win_api {
    use crate::json::Value;

    #[repr(C)]
    #[derive(Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MONITORINFO {
        cb_size: u32,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: u32,
    }

    #[repr(C)]
    struct BITMAPINFOHEADER {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BITMAPINFO {
        header: BITMAPINFOHEADER,
        colors: [u32; 1],
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
        fn SelectObject(hdc: isize, obj: isize) -> isize;
        fn BitBlt(dst: isize, x: i32, y: i32, w: i32, h: i32, src: isize, sx: i32, sy: i32, rop: u32) -> i32;
        fn GetDIBits(hdc: isize, hbm: isize, start: u32, lines: u32, bits: *mut u8, bmi: *mut BITMAPINFO, usage: u32) -> i32;
        fn DeleteObject(obj: isize) -> i32;
        fn DeleteDC(hdc: isize) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetProcessDPIAware() -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn EnumDisplayMonitors(
            hdc: isize,
            clip: *const RECT,
            cb: unsafe extern "system" fn(isize, isize, *mut RECT, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetMonitorInfoW(hmonitor: isize, info: *mut MONITORINFO) -> i32;
        fn EnumWindows(lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn MoveWindow(hwnd: isize, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    }

    struct EnumState {
        filter: Option<String>,
        items: Vec<(isize, u32, String, String, RECT)>,
    }

    unsafe extern "system" fn enum_cb(hwnd: isize, lparam: isize) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect);
            if (rect.right - rect.left) < 10 || (rect.bottom - rect.top) < 10 {
                return 1;
            }
            let app = crate::winapi::process_name_by_pid(pid).unwrap_or_default();
            let state = &mut *(lparam as *mut EnumState);
            if let Some(ref f) = state.filter {
                if !app.to_ascii_lowercase().contains(f) && !title.to_ascii_lowercase().contains(f) {
                    return 1;
                }
            }
            state.items.push((hwnd, pid, app, title, rect));
            1
        }
    }

    /// Report physical pixels instead of DPI-virtualized coordinates.
    fn dpi_aware() {
        unsafe { SetProcessDPIAware() };
    }

    unsafe extern "system" fn monitor_cb(hmon: isize, _hdc: isize, _rect: *mut RECT, data: isize) -> i32 {
        unsafe {
            let mut info = MONITORINFO {
                cb_size: std::mem::size_of::<MONITORINFO>() as u32,
                rc_monitor: RECT::default(),
                rc_work: RECT::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(hmon, &mut info) != 0 {
                let r = &info.rc_monitor;
                let list = &mut *(data as *mut Vec<(bool, i32, i32, i32, i32)>);
                list.push((info.dw_flags & 1 != 0, r.left, r.top, r.right - r.left, r.bottom - r.top));
            }
            1
        }
    }

    /// Monitors as (is_primary, x, y, w, h) in physical pixels, primary first.
    fn monitors() -> Vec<(bool, i32, i32, i32, i32)> {
        dpi_aware();
        let mut list: Vec<(bool, i32, i32, i32, i32)> = Vec::new();
        unsafe {
            EnumDisplayMonitors(0, std::ptr::null(), monitor_cb, &mut list as *mut _ as isize);
        }
        list.sort_by_key(|m| !m.0);
        list
    }

    pub fn displays() -> Vec<Value> {
        monitors()
            .into_iter()
            .enumerate()
            .map(|(i, (primary, x, y, w, h))| {
                Value::obj(vec![
                    ("id", Value::uint(i as u64 + 1)),
                    ("is_main", Value::Bool(primary)),
                    ("x", Value::int(x as i64)),
                    ("y", Value::int(y as i64)),
                    ("width", Value::int(w as i64)),
                    ("height", Value::int(h as i64)),
                    ("pixel_width", Value::int(w as i64)),
                    ("pixel_height", Value::int(h as i64)),
                ])
            })
            .collect()
    }

    /// Screen rectangle to capture: a display (1-based, primary first), a window id, an x,y,w,h box, or the whole virtual screen.
    pub fn capture_rect(display: Option<&str>, window: Option<&str>, bx: Option<&str>) -> Result<(i32, i32, i32, i32), String> {
        dpi_aware();
        if let Some(wid) = window {
            let hwnd: isize = wid.trim().parse().map_err(|_| format!("invalid window id '{wid}'"))?;
            let mut r = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
                return Err(format!("no window with id {wid}"));
            }
            return Ok((r.left, r.top, r.right - r.left, r.bottom - r.top));
        }
        if let Some(b) = bx {
            let p: Vec<i32> = b
                .split(',')
                .map(|s| s.trim().parse::<i32>().map_err(|_| format!("invalid coord '{s}'")))
                .collect::<Result<_, _>>()?;
            if p.len() != 4 {
                return Err("expected --box x,y,w,h".to_string());
            }
            return Ok((p[0], p[1], p[2], p[3]));
        }
        if let Some(d) = display {
            let n: usize = d.trim().parse().map_err(|_| format!("invalid display '{d}'"))?;
            let mons = monitors();
            let &(_, x, y, w, h) = n
                .checked_sub(1)
                .and_then(|i| mons.get(i))
                .ok_or_else(|| format!("no display {n} (found {})", mons.len()))?;
            return Ok((x, y, w, h));
        }
        // SM_XVIRTUALSCREEN .. SM_CYVIRTUALSCREEN
        let m = |i| unsafe { GetSystemMetrics(i) };
        Ok((m(76), m(77), m(78), m(79)))
    }

    /// Copy a screen rectangle with GDI and return it as RGBA.
    pub fn capture(x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
        if w <= 0 || h <= 0 {
            return Err(format!("empty capture area {w}x{h}"));
        }
        unsafe {
            let screen = GetDC(0);
            if screen == 0 {
                return Err("no desktop to capture (GetDC failed)".to_string());
            }
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp);
            // SRCCOPY | CAPTUREBLT (include layered windows)
            let ok = BitBlt(mem, 0, 0, w, h, screen, x, y, 0x00CC_0020 | 0x4000_0000) != 0;
            SelectObject(mem, old);
            let mut buf = vec![0u8; w as usize * h as usize * 4];
            let mut bmi = BITMAPINFO {
                header: BITMAPINFOHEADER {
                    bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    bi_width: w,
                    bi_height: -h, // top-down rows
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0, // BI_RGB
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                colors: [0],
            };
            let lines = if ok { GetDIBits(mem, bmp, 0, h as u32, buf.as_mut_ptr(), &mut bmi, 0) } else { 0 };
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(0, screen);
            if lines != h {
                return Err("screen capture failed (BitBlt/GetDIBits)".to_string());
            }
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2); // BGRA -> RGBA
                px[3] = 255;
            }
            Ok(buf)
        }
    }

    pub fn windows(filter: Option<&str>) -> Vec<Value> {
        dpi_aware();
        let mut state = EnumState {
            filter: filter.map(|s| s.to_ascii_lowercase()),
            items: Vec::new(),
        };
        unsafe {
            EnumWindows(enum_cb, &mut state as *mut EnumState as isize);
        }
        state
            .items
            .into_iter()
            .map(|(hwnd, pid, app, title, r)| {
                Value::obj(vec![
                    ("window_id", Value::int(hwnd as i64)),
                    ("pid", Value::uint(pid as u64)),
                    ("app", Value::str_val(app)),
                    ("title", Value::str_val(title)),
                    ("x", Value::int(r.left as i64)),
                    ("y", Value::int(r.top as i64)),
                    ("width", Value::int((r.right - r.left) as i64)),
                    ("height", Value::int((r.bottom - r.top) as i64)),
                ])
            })
            .collect()
    }

    pub fn focus_or_move(filter: &str, mov: Option<(i32, i32, i32, i32)>) -> Result<isize, String> {
        dpi_aware();
        let mut state = EnumState {
            filter: Some(filter.to_ascii_lowercase()),
            items: Vec::new(),
        };
        unsafe {
            EnumWindows(enum_cb, &mut state as *mut EnumState as isize);
        }
        let Some(&(hwnd, _, _, _, _)) = state.items.first() else {
            return Err(format!("no visible window matching '{filter}'"));
        };
        unsafe {
            SetForegroundWindow(hwnd);
            if let Some((x, y, w, h)) = mov {
                MoveWindow(hwnd, x, y, w, h, 1);
            }
        }
        Ok(hwnd)
    }
}

fn cmd_displays(args: &Args) -> Result<(), String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return Err("display listing is supported on macOS and Windows".to_string());
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        let list = mac_cg::displays();
        #[cfg(target_os = "windows")]
        let list = win_api::displays();
        print_json(
            &Value::obj(vec![
                ("count", Value::uint(list.len() as u64)),
                ("displays", Value::Array(list)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
}

fn cmd_windows(args: &Args) -> Result<(), String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return Err("window listing is supported on macOS and Windows".to_string());
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let filter = args.opt("app").or_else(|| args.pos(0));
        #[cfg(target_os = "macos")]
        let list = mac_cg::windows(filter);
        #[cfg(target_os = "windows")]
        let list = win_api::windows(filter);
        print_json(
            &Value::obj(vec![
                ("count", Value::uint(list.len() as u64)),
                ("windows", Value::Array(list)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
}

fn cmd_focus(args: &Args) -> Result<(), String> {
    let app = args.req_pos(0, "app_or_title")?;
    #[cfg(target_os = "macos")]
    {
        if let Ok((0, _, _)) = run_cmd_capture("open", &["-a", app]) {
            print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
            return Ok(());
        }
        let script = format!("tell application \"{}\" to activate", app.replace('"', "\\\""));
        let (code, _, stderr) = run_cmd_capture("osascript", &["-e", &script])?;
        if code != 0 {
            return Err(format!("focus failed: {}", stderr.trim()));
        }
        print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let hwnd = win_api::focus_or_move(app, None)?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("app", Value::str_val(app)),
                ("window_id", Value::int(hwnd as i64)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("window focus is supported on macOS and Windows".to_string())
}

fn cmd_move(args: &Args) -> Result<(), String> {
    let app = args.req_pos(0, "app_or_title")?;
    let box_s = args.opt("box").ok_or_else(|| "missing --box x,y,w,h".to_string())?;
    let parts: Vec<i32> = box_s
        .split(',')
        .map(|s| s.trim().parse::<i32>().map_err(|_| format!("invalid coord '{s}'")))
        .collect::<Result<_, _>>()?;
    if parts.len() != 4 {
        return Err("expected --box x,y,w,h".to_string());
    }
    let (x, y, w, h) = (parts[0], parts[1], parts[2], parts[3]);
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"System Events\" to tell process \"{}\" to set {{position of window 1, size of window 1}} to {{{{{x}, {y}}}, {{{w}, {h}}}}}",
            app.replace('"', "\\\"")
        );
        let (code, _, stderr) = run_cmd_capture("osascript", &["-e", &script])?;
        if code != 0 {
            return Err(format!("move failed: {}", stderr.trim()));
        }
        print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let hwnd = win_api::focus_or_move(app, Some((x, y, w, h)))?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("app", Value::str_val(app)),
                ("window_id", Value::int(hwnd as i64)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("window move is supported on macOS and Windows".to_string())
}

fn cmd_capture(args: &Args) -> Result<(), String> {
    let out_path = args.opt("out").or_else(|| args.pos(0)).ok_or_else(|| "missing --out <out.png>".to_string())?;
    #[cfg(target_os = "macos")]
    {
        let mut sc_args = vec!["-x".to_string()];
        if let Some(wid) = args.opt("window") {
            sc_args.push("-l".to_string());
            sc_args.push(wid.to_string());
        } else if let Some(b) = args.opt("box") {
            sc_args.push("-R".to_string());
            sc_args.push(b.to_string());
        } else if let Some(disp) = args.opt("display") {
            sc_args.push("-D".to_string());
            sc_args.push(disp.to_string());
        }
        sc_args.push(out_path.to_string());
        let refs: Vec<&str> = sc_args.iter().map(|s| s.as_str()).collect();
        let (code, _, stderr) = run_cmd_capture("screencapture", &refs)?;
        if code != 0 {
            return Err(format!("screencapture failed: {}", stderr.trim()));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (x, y, w, h) = win_api::capture_rect(args.opt("display"), args.opt("window"), args.opt("box"))?;
        let rgba = win_api::capture(x, y, w, h)?;
        crate::img::save_rgba_png(w as u32, h as u32, &rgba, out_path)?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return Err("screen capture is supported on macOS and Windows".to_string());
    #[allow(unreachable_code)]
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_record(args: &Args) -> Result<(), String> {
    if args.has("help") {
        crate::cli::write_stdout_line("usage: dakun screen record -o <out.mp4> [--duration 5] [--fps 30] [--display 1:none]");
        return Ok(());
    }
    let out_path = args.opt("out").ok_or_else(|| "missing --out <out.mp4>".to_string())?;
    let dur = args.opt("duration").unwrap_or("5");
    let fps = args.opt("fps").unwrap_or("30");
    let ffmpeg = resolve_tool("ffmpeg")
        .ok_or_else(|| "ffmpeg required for screen recording (run 'dakun env ensure ffmpeg')".to_string())?;

    #[cfg(target_os = "macos")]
    let (code, _, stderr) = {
        let input = args.opt("display").unwrap_or("1:none");
        run_cmd_capture(
            &ffmpeg,
            &[
                "-y", "-f", "avfoundation", "-framerate", fps, "-i", input,
                "-t", dur, "-c:v", "libx264", "-pix_fmt", "yuv420p", out_path,
            ],
        )?
    };
    #[cfg(target_os = "windows")]
    let (code, _, stderr) = run_cmd_capture(
        &ffmpeg,
        &[
            "-y", "-f", "gdigrab", "-framerate", fps, "-i", "desktop",
            "-t", dur, "-c:v", "libx264", "-pix_fmt", "yuv420p", out_path,
        ],
    )?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (code, _, stderr) = (1, String::new(), "unsupported OS for screen record".to_string());

    if code != 0 {
        return Err(format!("screen record failed: {}", stderr.trim()));
    }
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("duration_sec", Value::str_val(dur)),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}
