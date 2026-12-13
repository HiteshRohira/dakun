//! Domain 3: Cross-Platform Screen Capture, Recording, Window Control & Clipboard.
//! Uses native OS APIs (CoreGraphics FFI on macOS, Win32 FFI on Windows) for instant <2ms window/display queries.

#[cfg(not(target_os = "linux"))]
use crate::cli::{Args, print_json, run_cmd_capture};
#[cfg(target_os = "linux")]
use crate::cli::{Args, print_json};
#[cfg(not(target_os = "linux"))]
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
            if let Some(ref f_str) = filter_lc
                && !owner.to_ascii_lowercase().contains(f_str) && !title.to_ascii_lowercase().contains(f_str) {
                    continue;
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

    // --- Fast libproc PID lookup + lazy ApplicationServices Accessibility FFI ---

    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: i32) -> i32;
        fn proc_name(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
        fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
    }

    fn cstr_from_buf(buf: &[u8]) -> &str {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        std::str::from_utf8(&buf[..end]).unwrap_or("")
    }

    fn app_bundle_name(path: &str) -> Option<&str> {
        let before = path.rsplit_once(".app/Contents/MacOS/")?.0;
        let name = before.rsplit('/').next().unwrap_or(before);
        if name.is_empty() { None } else { Some(name) }
    }

    /// Find running macOS PIDs matching `query` (exact/substring on `.app` bundle or process name).
    /// Prioritizes main app bundles over Helper/XPC/extension processes and lower PIDs (parent first).
    fn find_app_pids(query: &str) -> Vec<i32> {
        let q = query.trim().trim_end_matches(".app").to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let est = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if est <= 0 {
            return Vec::new();
        }
        let mut pids = vec![0i32; (est as usize) + 128];
        let count = unsafe {
            proc_listallpids(
                pids.as_mut_ptr().cast(),
                (pids.len() * std::mem::size_of::<i32>()) as i32,
            )
        };
        if count <= 0 {
            return Vec::new();
        }
        pids.truncate((count as usize).min(pids.len()));

        let mut matches: Vec<(u8, i32)> = Vec::new();
        let mut name_buf = [0u8; 256];
        let mut path_buf = [0u8; 4096];

        for &pid in &pids {
            if pid <= 0 {
                continue;
            }
            name_buf[0] = 0;
            let nlen = unsafe { proc_name(pid, name_buf.as_mut_ptr().cast(), name_buf.len() as u32) };
            let pname = if nlen > 0 { cstr_from_buf(&name_buf) } else { "" };

            path_buf[0] = 0;
            let plen = unsafe { proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32) };
            let ppath = if plen > 0 { cstr_from_buf(&path_buf) } else { "" };

            let is_helper = ppath.contains("/Helpers/")
                || ppath.contains(".appex/")
                || ppath.contains(".xpc/")
                || pname.contains("Helper");
            let bundle = app_bundle_name(ppath);
            let bundle_lc = bundle.map(|s| s.to_ascii_lowercase());
            let name_lc = pname.to_ascii_lowercase();

            let prio = if !is_helper && bundle_lc.as_deref() == Some(q.as_str()) {
                Some(0)
            } else if !is_helper && !name_lc.is_empty() && name_lc == q {
                Some(1)
            } else if !is_helper
                && (bundle_lc.as_deref().is_some_and(|b| b.contains(&q))
                    || (!name_lc.is_empty() && name_lc.contains(&q)))
            {
                Some(2)
            } else if !name_lc.is_empty() && (name_lc == q || name_lc.contains(&q)) {
                Some(3)
            } else {
                None
            };
            if let Some(p) = prio {
                matches.push((p, pid));
            }
        }
        matches.sort_unstable();
        matches.into_iter().map(|(_, pid)| pid).collect()
    }

    struct AxFns {
        is_trusted: unsafe extern "C" fn() -> u8,
        create_app: unsafe extern "C" fn(i32) -> *const c_void,
        copy_attr: unsafe extern "C" fn(*const c_void, *const c_void, *mut *const c_void) -> i32,
        set_attr: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void) -> i32,
        perform_action: unsafe extern "C" fn(*const c_void, *const c_void) -> i32,
        value_create: unsafe extern "C" fn(u32, *const c_void) -> *const c_void,
        cf_str_create: unsafe extern "C" fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void,
        cf_array_count: unsafe extern "C" fn(*const c_void) -> isize,
        cf_array_at: unsafe extern "C" fn(*const c_void, isize) -> *const c_void,
        cf_release: unsafe extern "C" fn(*const c_void),
        cf_bool_true: *const c_void,
    }

    static AX: AtomicPtr<AxFns> = AtomicPtr::new(std::ptr::null_mut());

    fn ax() -> Option<&'static AxFns> {
        let p = AX.load(Ordering::Acquire);
        if !p.is_null() {
            return Some(unsafe { &*p });
        }
        let app_svc = Lib::open("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices").ok()?;
        let cf = Lib::open("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation").ok()?;
        let bool_ptr: *const *const c_void = unsafe { cf.sym(b"kCFBooleanTrue\0").ok()? };
        let fns = Box::into_raw(Box::new(unsafe {
            AxFns {
                is_trusted: app_svc.sym(b"AXIsProcessTrusted\0").ok()?,
                create_app: app_svc.sym(b"AXUIElementCreateApplication\0").ok()?,
                copy_attr: app_svc.sym(b"AXUIElementCopyAttributeValue\0").ok()?,
                set_attr: app_svc.sym(b"AXUIElementSetAttributeValue\0").ok()?,
                perform_action: app_svc.sym(b"AXUIElementPerformAction\0").ok()?,
                value_create: app_svc.sym(b"AXValueCreate\0").ok()?,
                cf_str_create: cf.sym(b"CFStringCreateWithBytes\0").ok()?,
                cf_array_count: cf.sym(b"CFArrayGetCount\0").ok()?,
                cf_array_at: cf.sym(b"CFArrayGetValueAtIndex\0").ok()?,
                cf_release: cf.sym(b"CFRelease\0").ok()?,
                cf_bool_true: *bool_ptr,
            }
        }));
        AX.store(fns, Ordering::Release);
        Some(unsafe { &*fns })
    }

    const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
    const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;

    fn ax_cf_str(f: &AxFns, s: &str) -> *const c_void {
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

    /// Find the first accessible window element of `app_el`, returning `(window_ref, owner_to_release)`.
    /// `owner_to_release` is either the window itself (from AXFocusedWindow/AXMainWindow) or the AXWindows array.
    unsafe fn ax_first_window(
        f: &AxFns,
        app_el: *const c_void,
        k_focused: *const c_void,
        k_main: *const c_void,
        k_windows: *const c_void,
    ) -> Result<(*const c_void, *const c_void), i32> {
        let mut last_err = 0i32;
        for key in [k_focused, k_main] {
            let mut win: *const c_void = std::ptr::null();
            let err = unsafe { (f.copy_attr)(app_el, key, &mut win) };
            if err == 0 && !win.is_null() {
                return Ok((win, win));
            }
            last_err = err;
        }
        let mut arr: *const c_void = std::ptr::null();
        let err = unsafe { (f.copy_attr)(app_el, k_windows, &mut arr) };
        if err == 0 && !arr.is_null() {
            let count = unsafe { (f.cf_array_count)(arr) };
            if count > 0 {
                let win = unsafe { (f.cf_array_at)(arr, 0) };
                if !win.is_null() {
                    return Ok((win, arr));
                }
            }
            unsafe { (f.cf_release)(arr) };
            return Err(0);
        }
        Err(if err != 0 { err } else { last_err })
    }

    pub fn move_window(app: &str, x: i32, y: i32, w: i32, h: i32) -> Result<i32, String> {
        if w <= 0 || h <= 0 {
            return Err("window width and height must be positive".to_string());
        }
        let mut pids = find_app_pids(app);
        if pids.is_empty() && app.chars().all(|c| c.is_ascii_digit())
            && let Ok(wid) = app.parse::<i64>()
        {
            for win in windows(None) {
                if win.get("window_id").and_then(|v| v.as_f64()).map(|n| n as i64) == Some(wid)
                    && let Some(p) = win.get("pid").and_then(|v| v.as_f64())
                {
                    pids.push(p as i32);
                    break;
                }
            }
        }
        if pids.is_empty() {
            return Err(format!("no running application matching '{app}'"));
        }
        let f = ax().ok_or_else(|| "failed to load macOS Accessibility framework".to_string())?;
        if unsafe { (f.is_trusted)() } == 0 {
            return Err(
                "macOS Accessibility permission required (grant access in System Settings > Privacy & Security > Accessibility)"
                    .to_string(),
            );
        }

        let k_focused = ax_cf_str(f, "AXFocusedWindow");
        let k_main = ax_cf_str(f, "AXMainWindow");
        let k_windows = ax_cf_str(f, "AXWindows");
        let k_pos = ax_cf_str(f, "AXPosition");
        let k_size = ax_cf_str(f, "AXSize");

        let pt = CGPoint { x: x as f64, y: y as f64 };
        let sz = CGSize { width: w as f64, height: h as f64 };
        let pos_val = unsafe { (f.value_create)(K_AX_VALUE_CGPOINT_TYPE, (&pt as *const CGPoint).cast()) };
        let size_val = unsafe { (f.value_create)(K_AX_VALUE_CGSIZE_TYPE, (&sz as *const CGSize).cast()) };

        let mut moved_pid: Option<i32> = None;
        let mut last_err = 0i32;

        if !pos_val.is_null() && !size_val.is_null() {
            for &pid in pids.iter().take(8) {
                let app_el = unsafe { (f.create_app)(pid) };
                if app_el.is_null() {
                    continue;
                }
                match unsafe { ax_first_window(f, app_el, k_focused, k_main, k_windows) } {
                    Ok((win, owner)) => {
                        let e1 = unsafe { (f.set_attr)(win, k_pos, pos_val) };
                        let e2 = unsafe { (f.set_attr)(win, k_size, size_val) };
                        unsafe { (f.cf_release)(owner) };
                        unsafe { (f.cf_release)(app_el) };
                        if e1 == 0 && e2 == 0 {
                            moved_pid = Some(pid);
                            break;
                        }
                        last_err = if e1 != 0 { e1 } else { e2 };
                    }
                    Err(e) => {
                        unsafe { (f.cf_release)(app_el) };
                        if e != 0 {
                            last_err = e;
                        }
                    }
                }
            }
        }

        unsafe {
            for r in [k_focused, k_main, k_windows, k_pos, k_size, pos_val, size_val] {
                if !r.is_null() {
                    (f.cf_release)(r);
                }
            }
        }

        if let Some(pid) = moved_pid {
            Ok(pid)
        } else if last_err != 0 {
            Err(format!("move failed for '{app}' (AXError {last_err})"))
        } else {
            Err(format!("no accessible window found for '{app}'"))
        }
    }

    pub fn focus_running(app: &str) -> Option<i32> {
        let pids = find_app_pids(app);
        if pids.is_empty() {
            return None;
        }
        let f = ax()?;
        if unsafe { (f.is_trusted)() } == 0 {
            return None;
        }
        let k_focused = ax_cf_str(f, "AXFocusedWindow");
        let k_main = ax_cf_str(f, "AXMainWindow");
        let k_windows = ax_cf_str(f, "AXWindows");
        let k_frontmost = ax_cf_str(f, "AXFrontmost");
        let k_raise = ax_cf_str(f, "AXRaise");

        let mut focused_pid = None;
        for &pid in pids.iter().take(8) {
            let app_el = unsafe { (f.create_app)(pid) };
            if app_el.is_null() {
                continue;
            }
            if let Ok((win, owner)) = unsafe { ax_first_window(f, app_el, k_focused, k_main, k_windows) } {
                let e = unsafe { (f.set_attr)(app_el, k_frontmost, f.cf_bool_true) };
                let _ = unsafe { (f.perform_action)(win, k_raise) };
                unsafe { (f.cf_release)(owner) };
                unsafe { (f.cf_release)(app_el) };
                if e == 0 {
                    focused_pid = Some(pid);
                    break;
                }
            } else {
                unsafe { (f.cf_release)(app_el) };
            }
        }

        unsafe {
            for r in [k_focused, k_main, k_windows, k_frontmost, k_raise] {
                if !r.is_null() {
                    (f.cf_release)(r);
                }
            }
        }
        focused_pid
    }
}

// --- Native Windows Win32 FFI (zero PowerShell / C# Add-Type overhead!) ---
#[cfg(target_os = "windows")]
mod win_api {
    use crate::json::Value;

    #[allow(clippy::upper_case_acronyms)]
    #[repr(C)]
    #[derive(Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[allow(clippy::upper_case_acronyms)]
    #[repr(C)]
    struct MONITORINFO {
        cb_size: u32,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: u32,
    }

    #[allow(clippy::upper_case_acronyms)]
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

    #[allow(clippy::upper_case_acronyms)]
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
            if let Some(ref f) = state.filter
                && !app.to_ascii_lowercase().contains(f) && !title.to_ascii_lowercase().contains(f) {
                    return 1;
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
            for px in buf.as_chunks_mut::<4>().0 {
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

// --- Lazy Linux X11 / XRandR FFI + Pure Wayland Fallback ---
#[cfg(target_os = "linux")]
mod linux_x11 {
    use crate::cli::run_cmd_capture;
    use crate::envmgr::resolve_tool;
    use crate::json::Value;
    use crate::linux_dylib::{Lib, fn_cast};
    use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
    use std::sync::atomic::{AtomicPtr, Ordering};

    type Display = c_void;
    type Window = c_ulong;
    type Atom = c_ulong;

    #[repr(C)]
    struct XWindowAttributes {
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        _pad1: [u8; 76],
        map_state: c_int,
        _pad2: [u8; 40],
    }

    #[repr(C)]
    struct XImage {
        width: c_int,
        height: c_int,
        xoffset: c_int,
        format: c_int,
        data: *mut u8,
        byte_order: c_int,
        bitmap_unit: c_int,
        bitmap_bit_order: c_int,
        bitmap_pad: c_int,
        depth: c_int,
        bytes_per_line: c_int,
        bits_per_pixel: c_int,
        _pad0: c_int,
        red_mask: c_ulong,
        green_mask: c_ulong,
        blue_mask: c_ulong,
        obdata: *mut c_void,
        f_create_image: *mut c_void,
        f_destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
        _rest: [*mut c_void; 4],
    }

    #[repr(C)]
    struct XClientMessageEvent {
        kind: c_int,
        _pad0: c_int,
        serial: c_ulong,
        send_event: c_int,
        _pad1: c_int,
        display: *mut Display,
        window: Window,
        message_type: Atom,
        format: c_int,
        _pad2: c_int,
        data: [c_long; 5],
        _tail: [c_long; 12],
    }

    #[repr(C)]
    struct XRRMonitorInfo {
        name: Atom,
        primary: c_int,
        automatic: c_int,
        noutput: c_int,
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        mwidth: c_int,
        mheight: c_int,
        _pad: c_int,
        outputs: *mut c_ulong,
    }

    struct X11Fns {
        open_display: unsafe extern "C" fn(*const c_char) -> *mut Display,
        close_display: unsafe extern "C" fn(*mut Display) -> c_int,
        default_screen: unsafe extern "C" fn(*mut Display) -> c_int,
        root_window: unsafe extern "C" fn(*mut Display, c_int) -> Window,
        display_width: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
        display_height: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
        intern_atom: unsafe extern "C" fn(*mut Display, *const c_char, c_int) -> Atom,
        get_window_property: unsafe extern "C" fn(
            *mut Display, Window, Atom, c_long, c_long, c_int, Atom,
            *mut Atom, *mut c_int, *mut c_ulong, *mut c_ulong, *mut *mut u8,
        ) -> c_int,
        get_window_attributes: unsafe extern "C" fn(*mut Display, Window, *mut XWindowAttributes) -> c_int,
        translate_coords: unsafe extern "C" fn(
            *mut Display, Window, Window, c_int, c_int, *mut c_int, *mut c_int, *mut Window,
        ) -> c_int,
        query_tree: unsafe extern "C" fn(
            *mut Display, Window, *mut Window, *mut Window, *mut *mut Window, *mut c_uint,
        ) -> c_int,
        get_image: unsafe extern "C" fn(
            *mut Display, Window, c_int, c_int, c_uint, c_uint, c_ulong, c_int,
        ) -> *mut XImage,
        send_event: unsafe extern "C" fn(*mut Display, Window, c_int, c_long, *mut c_void) -> c_int,
        raise_window: unsafe extern "C" fn(*mut Display, Window) -> c_int,
        set_input_focus: unsafe extern "C" fn(*mut Display, Window, c_int, c_ulong) -> c_int,
        move_resize_window: unsafe extern "C" fn(*mut Display, Window, c_int, c_int, c_uint, c_uint) -> c_int,
        flush: unsafe extern "C" fn(*mut Display) -> c_int,
        sync: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
        xfree: unsafe extern "C" fn(*mut c_void) -> c_int,
        set_error_handler: unsafe extern "C" fn(unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int) -> *mut c_void,
        rr_get_monitors: Option<unsafe extern "C" fn(*mut Display, Window, c_int, *mut c_int) -> *mut XRRMonitorInfo>,
        rr_free_monitors: Option<unsafe extern "C" fn(*mut XRRMonitorInfo)>,
    }

    static X11: AtomicPtr<X11Fns> = AtomicPtr::new(std::ptr::null_mut());

    unsafe extern "C" fn ignore_x_error(_dpy: *mut Display, _err: *mut c_void) -> c_int {
        0
    }

    fn load_x11() -> Result<&'static X11Fns, String> {
        let p = X11.load(Ordering::Acquire);
        if !p.is_null() {
            return Ok(unsafe { &*p });
        }
        let lib = Lib::open_any(&["libX11.so.6", "libX11.so"])?;
        let s = lib.load_syms(&[
            b"XOpenDisplay\0",
            b"XCloseDisplay\0",
            b"XDefaultScreen\0",
            b"XRootWindow\0",
            b"XDisplayWidth\0",
            b"XDisplayHeight\0",
            b"XInternAtom\0",
            b"XGetWindowProperty\0",
            b"XGetWindowAttributes\0",
            b"XTranslateCoordinates\0",
            b"XQueryTree\0",
            b"XGetImage\0",
            b"XSendEvent\0",
            b"XRaiseWindow\0",
            b"XSetInputFocus\0",
            b"XMoveResizeWindow\0",
            b"XFlush\0",
            b"XSync\0",
            b"XFree\0",
            b"XSetErrorHandler\0",
        ])?;
        let (rr_get_monitors, rr_free_monitors) = match Lib::open_any(&["libXrandr.so.2", "libXrandr.so"]) {
            Ok(rr) => {
                let g = rr.sym_raw(b"XRRGetMonitors\0").ok().map(|p| unsafe { fn_cast(p) });
                let f = rr.sym_raw(b"XRRFreeMonitors\0").ok().map(|p| unsafe { fn_cast(p) });
                (g, f)
            }
            Err(_) => (None, None),
        };
        let fns = Box::into_raw(Box::new(unsafe {
            X11Fns {
                open_display: fn_cast(s[0]),
                close_display: fn_cast(s[1]),
                default_screen: fn_cast(s[2]),
                root_window: fn_cast(s[3]),
                display_width: fn_cast(s[4]),
                display_height: fn_cast(s[5]),
                intern_atom: fn_cast(s[6]),
                get_window_property: fn_cast(s[7]),
                get_window_attributes: fn_cast(s[8]),
                translate_coords: fn_cast(s[9]),
                query_tree: fn_cast(s[10]),
                get_image: fn_cast(s[11]),
                send_event: fn_cast(s[12]),
                raise_window: fn_cast(s[13]),
                set_input_focus: fn_cast(s[14]),
                move_resize_window: fn_cast(s[15]),
                flush: fn_cast(s[16]),
                sync: fn_cast(s[17]),
                xfree: fn_cast(s[18]),
                set_error_handler: fn_cast(s[19]),
                rr_get_monitors,
                rr_free_monitors,
            }
        }));
        X11.store(fns, Ordering::Release);
        Ok(unsafe { &*fns })
    }

    struct XConn {
        f: &'static X11Fns,
        dpy: *mut Display,
        screen: c_int,
        root: Window,
    }

    impl XConn {
        fn open() -> Result<Self, String> {
            Self::open_named(None)
        }

        /// Open `name` (e.g. ":1") or, with `None`, the display named by $DISPLAY.
        fn open_named(name: Option<&str>) -> Result<Self, String> {
            let f = load_x11().map_err(|_| {
                "libX11.so.6 not found; install libX11 (or use grim/wf-recorder on Wayland)".to_string()
            })?;
            let cname = match name {
                Some(n) => Some(CString::new(n).map_err(|_| "invalid display name".to_string())?),
                None => None,
            };
            let dpy = unsafe { (f.open_display)(cname.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())) };
            if dpy.is_null() {
                let wayland = crate::cli::env_var("WAYLAND_DISPLAY").is_some();
                return Err(if wayland {
                    "cannot open X11 display (pure Wayland session without XWayland)".to_string()
                } else {
                    "cannot open X11 display (is DISPLAY set and X server running?)".to_string()
                });
            }
            unsafe { (f.set_error_handler)(ignore_x_error) };
            let screen = unsafe { (f.default_screen)(dpy) };
            let root = unsafe { (f.root_window)(dpy, screen) };
            Ok(Self { f, dpy, screen, root })
        }

        fn atom(&self, name: &str) -> Atom {
            let Ok(c) = CString::new(name) else { return 0 };
            unsafe { (self.f.intern_atom)(self.dpy, c.as_ptr(), 0) }
        }

        fn get_prop_bytes(&self, win: Window, prop: Atom, req_type: Atom) -> Option<(c_int, usize, Vec<u8>)> {
            if prop == 0 {
                return None;
            }
            let mut actual_type: Atom = 0;
            let mut actual_fmt: c_int = 0;
            let mut nitems: c_ulong = 0;
            let mut bytes_after: c_ulong = 0;
            let mut data: *mut u8 = std::ptr::null_mut();
            let rc = unsafe {
                (self.f.get_window_property)(
                    self.dpy, win, prop, 0, 65536, 0, req_type,
                    &mut actual_type, &mut actual_fmt, &mut nitems, &mut bytes_after, &mut data,
                )
            };
            if rc != 0 || data.is_null() || nitems == 0 {
                if !data.is_null() {
                    unsafe { (self.f.xfree)(data as *mut c_void) };
                }
                return None;
            }
            let unit = match actual_fmt {
                8 => 1usize,
                16 => 2usize,
                32 => std::mem::size_of::<c_ulong>(),
                _ => {
                    unsafe { (self.f.xfree)(data as *mut c_void) };
                    return None;
                }
            };
            let len = (nitems as usize).saturating_mul(unit);
            let out = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
            unsafe { (self.f.xfree)(data as *mut c_void) };
            Some((actual_fmt, nitems as usize, out))
        }

        fn get_prop_ulongs(&self, win: Window, prop: Atom) -> Vec<c_ulong> {
            let Some((32, n, bytes)) = self.get_prop_bytes(win, prop, 0 /* AnyPropertyType */) else {
                return Vec::new();
            };
            let sz = std::mem::size_of::<c_ulong>();
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let mut arr = [0u8; std::mem::size_of::<c_ulong>()];
                arr.copy_from_slice(&bytes[i * sz..(i + 1) * sz]);
                out.push(c_ulong::from_ne_bytes(arr));
            }
            out
        }

        fn get_prop_string(&self, win: Window, prop: Atom) -> Option<String> {
            let (8, _, bytes) = self.get_prop_bytes(win, prop, 0)? else { return None };
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            let s = String::from_utf8_lossy(&bytes[..end]).into_owned();
            if s.is_empty() { None } else { Some(s) }
        }

        fn get_wm_class(&self, win: Window) -> Option<String> {
            let prop = self.atom("WM_CLASS");
            let (8, _, bytes) = self.get_prop_bytes(win, prop, 0)? else { return None };
            let parts: Vec<&[u8]> = bytes.split(|&b| b == 0).filter(|s| !s.is_empty()).collect();
            let chosen = parts.get(1).or_else(|| parts.first())?;
            Some(String::from_utf8_lossy(chosen).into_owned())
        }

        fn screen_size(&self) -> (i32, i32) {
            unsafe {
                (
                    (self.f.display_width)(self.dpy, self.screen),
                    (self.f.display_height)(self.dpy, self.screen),
                )
            }
        }

        fn raw_displays(&self) -> Vec<(u64, bool, i32, i32, i32, i32)> {
            if let (Some(get_m), Some(free_m)) = (self.f.rr_get_monitors, self.f.rr_free_monitors) {
                let mut n: c_int = 0;
                let mons = unsafe { get_m(self.dpy, self.root, 1, &mut n) };
                if !mons.is_null() && n > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(mons, n as usize) };
                    let any_primary = slice.iter().any(|m| m.primary != 0);
                    let mut out = Vec::with_capacity(slice.len());
                    for (idx, m) in slice.iter().enumerate() {
                        out.push((
                            (idx + 1) as u64,
                            m.primary != 0 || (!any_primary && idx == 0),
                            m.x,
                            m.y,
                            m.width,
                            m.height,
                        ));
                    }
                    unsafe { free_m(mons) };
                    return out;
                }
                if !mons.is_null() {
                    unsafe { free_m(mons) };
                }
            }
            let (sw, sh) = self.screen_size();
            vec![(1, true, 0, 0, sw, sh)]
        }

        /// (window, pid, title, class, x, y, width, height)
        #[allow(clippy::type_complexity)]
        fn raw_windows(&self) -> Vec<(Window, i64, String, String, i32, i32, i32, i32)> {
            let a_client_list = self.atom("_NET_CLIENT_LIST");
            let a_wm_name = self.atom("_NET_WM_NAME");
            let a_legacy_name = self.atom("WM_NAME");
            let a_wm_pid = self.atom("_NET_WM_PID");

            let mut wids = self.get_prop_ulongs(self.root, a_client_list);
            if wids.is_empty() {
                // Fallback for WMs without EWMH _NET_CLIENT_LIST (e.g. Xvfb without WM or rootless XWayland/WSLg).
                // Walk root children and 1 level of WM reparent frames.
                let mut stack = vec![(self.root, 0u8)];
                while let Some((parent, depth)) = stack.pop() {
                    let mut r: Window = 0;
                    let mut p: Window = 0;
                    let mut children: *mut Window = std::ptr::null_mut();
                    let mut nchildren: c_uint = 0;
                    if unsafe { (self.f.query_tree)(self.dpy, parent, &mut r, &mut p, &mut children, &mut nchildren) } != 0
                        && !children.is_null()
                    {
                        let slice = unsafe { std::slice::from_raw_parts(children, nchildren as usize) };
                        for &c in slice {
                            wids.push(c);
                            if depth < 2 {
                                stack.push((c, depth + 1));
                            }
                        }
                        unsafe { (self.f.xfree)(children as *mut c_void) };
                    }
                }
            }

            let mut out = Vec::new();
            let mut seen = Vec::new();
            for wid in wids {
                if wid == 0 || seen.contains(&wid) {
                    continue;
                }
                seen.push(wid);
                let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
                if unsafe { (self.f.get_window_attributes)(self.dpy, wid, &mut attr) } == 0 {
                    continue;
                }
                if attr.map_state != 2 || attr.width < 10 || attr.height < 10 {
                    continue;
                }
                let mut rx: c_int = attr.x;
                let mut ry: c_int = attr.y;
                let mut child: Window = 0;
                unsafe {
                    (self.f.translate_coords)(self.dpy, wid, self.root, 0, 0, &mut rx, &mut ry, &mut child);
                }
                let title = self
                    .get_prop_string(wid, a_wm_name)
                    .or_else(|| self.get_prop_string(wid, a_legacy_name))
                    .unwrap_or_default();
                let pid = self
                    .get_prop_ulongs(wid, a_wm_pid)
                    .first()
                    .copied()
                    .unwrap_or(0) as i64;
                let app = self
                    .get_wm_class(wid)
                    .or_else(|| {
                        if pid > 0 {
                            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                                .ok()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                if title.is_empty() && app.is_empty() {
                    continue;
                }
                out.push((wid, pid, app, title, rx, ry, attr.width, attr.height));
            }
            out
        }

        fn find_window(&self, query: &str) -> Result<(Window, String, i32, i32, i32, i32), String> {
            let wins = self.raw_windows();
            // Match exact numeric window_id (decimal or 0x hex) first
            let parsed_id = if let Some(hex) = query.strip_prefix("0x").or_else(|| query.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                query.parse::<u64>().ok()
            };
            if let Some(id) = parsed_id
                && let Some(&(wid, _, ref app, _, x, y, w, h)) = wins.iter().find(|r| r.0 == id) {
                    return Ok((wid, app.clone(), x, y, w, h));
                }
            let q = query.to_ascii_lowercase();
            if let Some(&(wid, _, ref app, _, x, y, w, h)) = wins
                .iter()
                .find(|r| r.2.to_ascii_lowercase().contains(&q) || r.3.to_ascii_lowercase().contains(&q))
            {
                return Ok((wid, app.clone(), x, y, w, h));
            }
            Err(format!("no visible window matching '{query}'"))
        }

        fn capture_drawable_rgba(&self, drawable: Window, x: i32, y: i32, w: i32, h: i32, clamp_root: bool) -> Result<(u32, u32, Vec<u8>), String> {
            let (x0, y0, cw, ch) = if clamp_root {
                let (sw, sh) = self.screen_size();
                // Clip the requested rectangle to the screen: a negative origin shrinks it, never shifts it.
                let x0 = x.max(0);
                let y0 = y.max(0);
                let cw = x.saturating_add(w).min(sw) - x0;
                let ch = y.saturating_add(h).min(sh) - y0;
                if cw <= 0 || ch <= 0 {
                    return Err(format!("capture region {x},{y},{w},{h} is outside screen {sw}x{sh}"));
                }
                (x0, y0, cw, ch)
            } else {
                if w <= 0 || h <= 0 {
                    return Err("capture dimensions must be positive".to_string());
                }
                (x, y, w, h)
            };
            // AllPlanes = !0, ZPixmap = 2
            let ximg = unsafe {
                (self.f.get_image)(self.dpy, drawable, x0, y0, cw as c_uint, ch as c_uint, !0 as c_ulong, 2)
            };
            if ximg.is_null() {
                return Err("XGetImage failed".to_string());
            }
            let img = unsafe { &*ximg };
            let bpp = img.bits_per_pixel;
            let bpl = img.bytes_per_line as usize;
            let rm = img.red_mask as u32;
            let gm = img.green_mask as u32;
            let bm = img.blue_mask as u32;
            let rs = rm.trailing_zeros();
            let gs = gm.trailing_zeros();
            let bs = bm.trailing_zeros();
            let rmax = (rm >> rs).max(1);
            let gmax = (gm >> gs).max(1);
            let bmax = (bm >> bs).max(1);
            let msb = img.byte_order != 0;

            let mut rgba = vec![255u8; (cw as usize) * (ch as usize) * 4];
            let bytes_per_px = (bpp / 8) as usize;
            for row in 0..ch as usize {
                let src_row = unsafe { std::slice::from_raw_parts(img.data.add(row * bpl), bpl) };
                let dst_row = row * (cw as usize) * 4;
                for col in 0..cw as usize {
                    let o = col * bytes_per_px;
                    let pix: u32 = match bytes_per_px {
                        4 if o + 4 <= bpl => {
                            let b = [src_row[o], src_row[o + 1], src_row[o + 2], src_row[o + 3]];
                            if msb { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
                        }
                        3 if o + 3 <= bpl => {
                            if msb {
                                ((src_row[o] as u32) << 16) | ((src_row[o + 1] as u32) << 8) | src_row[o + 2] as u32
                            } else {
                                (src_row[o] as u32) | ((src_row[o + 1] as u32) << 8) | ((src_row[o + 2] as u32) << 16)
                            }
                        }
                        2 if o + 2 <= bpl => {
                            let b = [src_row[o], src_row[o + 1]];
                            (if msb { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }) as u32
                        }
                        _ => 0,
                    };
                    let d = dst_row + col * 4;
                    rgba[d] = if rmax == 255 { ((pix & rm) >> rs) as u8 } else { ((((pix & rm) >> rs) * 255) / rmax) as u8 };
                    rgba[d + 1] = if gmax == 255 { ((pix & gm) >> gs) as u8 } else { ((((pix & gm) >> gs) * 255) / gmax) as u8 };
                    rgba[d + 2] = if bmax == 255 { ((pix & bm) >> bs) as u8 } else { ((((pix & bm) >> bs) * 255) / bmax) as u8 };
                    rgba[d + 3] = 255;
                }
            }
            if let Some(destroy) = img.f_destroy_image {
                unsafe { destroy(ximg) };
            } else {
                unsafe { (self.f.xfree)(ximg as *mut c_void) };
            }
            Ok((cw as u32, ch as u32, rgba))
        }
    }

    impl Drop for XConn {
        fn drop(&mut self) {
            unsafe { (self.f.close_display)(self.dpy) };
        }
    }

    pub fn displays() -> Result<Vec<Value>, String> {
        match XConn::open() {
            Ok(conn) => {
                let list = conn
                    .raw_displays()
                    .into_iter()
                    .map(|(id, is_main, x, y, w, h)| {
                        Value::obj(vec![
                            ("id", Value::uint(id)),
                            ("is_main", Value::Bool(is_main)),
                            ("x", Value::num(x as f64)),
                            ("y", Value::num(y as f64)),
                            ("width", Value::num(w as f64)),
                            ("height", Value::num(h as f64)),
                            ("pixel_width", Value::uint(w.max(0) as u64)),
                            ("pixel_height", Value::uint(h.max(0) as u64)),
                        ])
                    })
                    .collect();
                Ok(list)
            }
            Err(xerr) => {
                // Pure Wayland fallback via wlr-randr --json if available
                if let Some(wr) = resolve_tool("wlr-randr")
                    && let Ok((0, stdout, _)) = run_cmd_capture(&wr, &["--json"])
                        && let Ok(Value::Array(arr)) = crate::json::parse(&stdout) {
                            let mut out = Vec::new();
                            for (i, item) in arr.iter().enumerate() {
                                let x = item.get("position").and_then(|p| p.get("x")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let y = item.get("position").and_then(|p| p.get("y")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let cur_mode = item.get("modes").and_then(|m| m.as_array()).and_then(|ms| {
                                    ms.iter().find(|m| matches!(m.get("current"), Some(Value::Bool(true))))
                                });
                                let w = cur_mode.and_then(|m| m.get("width")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let h = cur_mode.and_then(|m| m.get("height")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                                out.push(Value::obj(vec![
                                    ("id", Value::uint((i + 1) as u64)),
                                    ("is_main", Value::Bool(i == 0)),
                                    ("x", Value::num(x)),
                                    ("y", Value::num(y)),
                                    ("width", Value::num(w)),
                                    ("height", Value::num(h)),
                                    ("pixel_width", Value::uint(w.max(0.0) as u64)),
                                    ("pixel_height", Value::uint(h.max(0.0) as u64)),
                                ]));
                            }
                            return Ok(out);
                        }
                Err(xerr.to_string())
            }
        }
    }

    pub fn windows(filter_app: Option<&str>) -> Result<Vec<Value>, String> {
        let conn = XConn::open()?;
        let filter_lc = filter_app.map(|s| s.to_ascii_lowercase());
        let mut out = Vec::new();
        for (wid, pid, app, title, x, y, w, h) in conn.raw_windows() {
            if let Some(ref fl) = filter_lc
                && !app.to_ascii_lowercase().contains(fl)
                    && !title.to_ascii_lowercase().contains(fl)
                    && wid.to_string() != *fl
                {
                    continue;
                }
            out.push(Value::obj(vec![
                ("window_id", Value::int(wid as i64)),
                ("pid", Value::int(pid)),
                ("app", Value::str_val(app)),
                ("title", Value::str_val(title)),
                ("x", Value::num(x as f64)),
                ("y", Value::num(y as f64)),
                ("width", Value::num(w as f64)),
                ("height", Value::num(h as f64)),
            ]));
        }
        Ok(out)
    }

    pub fn focus(query: &str) -> Result<(u64, String), String> {
        let conn = XConn::open()?;
        let (wid, app, ..) = conn.find_window(query)?;
        let a_active = conn.atom("_NET_ACTIVE_WINDOW");
        let mut ev: XClientMessageEvent = unsafe { std::mem::zeroed() };
        ev.kind = 33; // ClientMessage
        ev.send_event = 1;
        ev.display = conn.dpy;
        ev.window = wid;
        ev.message_type = a_active;
        ev.format = 32;
        ev.data = [1, 0, 0, 0, 0]; // source = application, timestamp = CurrentTime
        let mask: c_long = (1 << 20) | (1 << 19); // SubstructureRedirectMask | SubstructureNotifyMask
        unsafe {
            (conn.f.send_event)(conn.dpy, conn.root, 0, mask, (&mut ev as *mut XClientMessageEvent).cast());
            (conn.f.raise_window)(conn.dpy, wid);
            (conn.f.set_input_focus)(conn.dpy, wid, 1 /* RevertToPointerRoot */, 0);
            (conn.f.flush)(conn.dpy);
            (conn.f.sync)(conn.dpy, 0);
        }
        Ok((wid, app))
    }

    pub fn move_window(query: &str, x: i32, y: i32, w: i32, h: i32) -> Result<(u64, String), String> {
        if w <= 0 || h <= 0 {
            return Err("window width and height must be positive".to_string());
        }
        let conn = XConn::open()?;
        let (wid, app, ..) = conn.find_window(query)?;
        unsafe {
            (conn.f.move_resize_window)(conn.dpy, wid, x, y, w as c_uint, h as c_uint);
            (conn.f.flush)(conn.dpy);
            (conn.f.sync)(conn.dpy, 0);
        }
        Ok((wid, app))
    }

    pub fn capture(
        display_opt: Option<&str>,
        window_opt: Option<&str>,
        box_opt: Option<&str>,
        out_path: &str,
    ) -> Result<(), String> {
        let mut x11_err: Option<String> = None;
        if let Ok(conn) = XConn::open() {
            let res = if let Some(b) = box_opt {
                let p: Vec<i32> = b
                    .split(',')
                    .map(|s| s.trim().parse::<i32>().map_err(|_| format!("invalid box coord '{s}'")))
                    .collect::<Result<_, _>>()?;
                if p.len() != 4 || p[2] <= 0 || p[3] <= 0 {
                    return Err("expected --box x,y,w,h with positive w,h".to_string());
                }
                conn.capture_drawable_rgba(conn.root, p[0], p[1], p[2], p[3], true)
            } else if let Some(warg) = window_opt {
                let (wid, _, wx, wy, ww, wh) = conn.find_window(warg)?;
                conn.capture_drawable_rgba(wid, 0, 0, ww, wh, false)
                    .or_else(|_| conn.capture_drawable_rgba(conn.root, wx, wy, ww, wh, true))
            } else if let Some(darg) = display_opt {
                let idx: u64 = darg.parse().map_err(|_| format!("invalid display '{darg}'"))?;
                let disps = conn.raw_displays();
                let d = disps
                    .iter()
                    .find(|d| d.0 == idx)
                    .or_else(|| disps.get(idx.saturating_sub(1) as usize))
                    .ok_or_else(|| format!("display {darg} not found"))?;
                conn.capture_drawable_rgba(conn.root, d.2, d.3, d.4, d.5, true)
            } else {
                let (sw, sh) = conn.screen_size();
                conn.capture_drawable_rgba(conn.root, 0, 0, sw, sh, true)
            };
            match res {
                Ok((cw, ch, rgba)) => return crate::img::save_rgba_path(cw, ch, rgba, out_path),
                Err(e) => {
                    if crate::cli::env_var("WAYLAND_DISPLAY").is_none() {
                        return Err(e);
                    }
                    x11_err = Some(e);
                }
            }
        }

        // Pure Wayland fallback: grim
        if let Some(grim) = resolve_tool("grim") {
            let mut gargs: Vec<String> = Vec::new();
            if let Some(b) = box_opt {
                let p: Vec<i32> = b
                    .split(',')
                    .map(|s| s.trim().parse::<i32>().map_err(|_| format!("invalid box coord '{s}'")))
                    .collect::<Result<_, _>>()?;
                if p.len() != 4 || p[2] <= 0 || p[3] <= 0 {
                    return Err("expected --box x,y,w,h with positive w,h".to_string());
                }
                gargs.push("-g".into());
                gargs.push(format!("{},{} {}x{}", p[0], p[1], p[2], p[3]));
            } else if let Some(d) = display_opt {
                gargs.push("-o".into());
                gargs.push(d.to_string());
            }
            gargs.push(out_path.to_string());
            let refs: Vec<&str> = gargs.iter().map(String::as_str).collect();
            let (code, _, stderr) = run_cmd_capture(&grim, &refs)?;
            if code != 0 {
                return Err(format!("grim capture failed: {}", stderr.trim()));
            }
            return Ok(());
        }

        // Pure Wayland fallback: xdg-desktop-portal Screenshot via gdbus
        if crate::cli::env_var("WAYLAND_DISPLAY").is_some()
            && let Some(gdbus) = resolve_tool("gdbus") {
                let (code, stdout, _) = run_cmd_capture(
                    &gdbus,
                    &[
                        "call", "--session",
                        "--dest", "org.freedesktop.portal.Desktop",
                        "--object-path", "/org/freedesktop/portal/desktop",
                        "--method", "org.freedesktop.portal.Screenshot.Screenshot",
                        "", "{'interactive': <false>}",
                    ],
                )?;
                if code == 0 && stdout.contains("file://")
                    && let Some(rest) = stdout.split("file://").nth(1) {
                        let uri_path = rest.split(['\'', '"', ',', ')', '}']).next().unwrap_or("");
                        if !uri_path.is_empty() && std::path::Path::new(uri_path).is_file() {
                            std::fs::copy(uri_path, out_path)
                                .map_err(|e| format!("failed copying portal screenshot: {e}"))?;
                            return Ok(());
                        }
                    }
            }

        let detail = x11_err.unwrap_or_else(|| "no X11 display (DISPLAY unset)".to_string());
        Err(format!(
            "screen capture failed: {detail} and no Wayland capture backend found; \
             install grim (wlroots Wayland), xdg-desktop-portal, or run under X11/XWayland with libX11"
        ))
    }

    pub fn record(out_path: &str, dur: &str, fps: &str, display_opt: Option<&str>) -> Result<(), String> {
        // X11 / XWayland via ffmpeg x11grab
        let x_display = display_opt
            .filter(|d| d.starts_with(':'))
            .map(String::from)
            .or_else(|| crate::cli::env_var("DISPLAY"));

        if let Some(disp) = x_display {
            let ffmpeg = resolve_tool("ffmpeg")
                .ok_or_else(|| "ffmpeg required for screen recording (run 'dakun env ensure ffmpeg')".to_string())?;
            // Size the capture from the display we will actually grab, not from $DISPLAY.
            let (x, y, w, h) = if let Ok(conn) = XConn::open_named(Some(&disp)) {
                if let Some(darg) = display_opt.filter(|d| !d.starts_with(':')) {
                    let idx: u64 = darg.parse().unwrap_or(1);
                    let disps = conn.raw_displays();
                    let d = disps.iter().find(|d| d.0 == idx).or_else(|| disps.first()).copied();
                    d.map(|m| (m.2, m.3, m.4, m.5)).unwrap_or((0, 0, 1280, 720))
                } else {
                    let (sw, sh) = conn.screen_size();
                    (0, 0, sw, sh)
                }
            } else {
                (0, 0, 1280, 720)
            };
            // Ensure even dimensions for yuv420p
            let ew = (w & !1).max(2);
            let eh = (h & !1).max(2);
            let vsize = format!("{ew}x{eh}");
            let input = format!("{disp}+{x},{y}");
            let (code, _, stderr) = run_cmd_capture(
                &ffmpeg,
                &[
                    "-v", "error", "-y", "-f", "x11grab", "-framerate", fps,
                    "-video_size", &vsize, "-i", &input, "-t", dur,
                    "-c:v", "libx264", "-preset", "fast", "-pix_fmt", "yuv420p", out_path,
                ],
            )?;
            if code != 0 {
                return Err(format!("screen record failed: {}", stderr.trim()));
            }
            return Ok(());
        }

        // Pure Wayland fallback: wf-recorder
        if let Some(wfr) = resolve_tool("wf-recorder") {
            let secs: f64 = dur.parse::<f64>().unwrap_or(5.0).max(0.2);
            let mut cmd = std::process::Command::new(&wfr);
            cmd.args(["-f", out_path, "-r", fps])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped());
            let child = cmd.spawn().map_err(|e| format!("failed spawning wf-recorder: {e}"))?;
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe { kill(child.id() as i32, 2 /* SIGINT */) };
            let out = child.wait_with_output().map_err(|e| format!("wf-recorder wait failed: {e}"))?;
            if !std::path::Path::new(out_path).is_file() {
                return Err(format!(
                    "wf-recorder failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            return Ok(());
        }

        Err(
            "screen record failed: no X11 display (DISPLAY unset) and wf-recorder not found; \
             install ffmpeg (for X11/XWayland) or wf-recorder (for Wayland)"
                .to_string(),
        )
    }
}

fn cmd_displays(args: &Args) -> Result<(), String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err("display listing is not supported on this OS".to_string());
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let list = mac_cg::displays();
        #[cfg(target_os = "windows")]
        let list = win_api::displays();
        #[cfg(target_os = "linux")]
        let list = linux_x11::displays()?;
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
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err("window listing is not supported on this OS".to_string());
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        let filter = args.opt("app").or_else(|| args.pos(0));
        #[cfg(target_os = "macos")]
        let list = mac_cg::windows(filter);
        #[cfg(target_os = "windows")]
        let list = win_api::windows(filter);
        #[cfg(target_os = "linux")]
        let list = linux_x11::windows(filter)?;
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
        if mac_cg::focus_running(app).is_some() {
            print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
            return Ok(());
        }
        let (code, _, stderr) = run_cmd_capture("open", &["-a", app])?;
        if code == 0 {
            print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
            return Ok(());
        }
        if stderr.contains("Unable to find application named") {
            return Err(format!("focus failed: {}", stderr.trim()));
        }
        let script = format!("tell application \"{}\" to activate", app.replace('"', "\\\""));
        let (code, _, stderr) = run_cmd_capture("osascript", &["-e", &script])?;
        if code != 0 {
            return Err(format!("focus failed: {}", stderr.trim()));
        }
        print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("app", Value::str_val(app))]), !args.has("minify"));
        Ok(())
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
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let (wid, matched_app) = linux_x11::focus(app)?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("app", Value::str_val(if matched_app.is_empty() { app.to_string() } else { matched_app })),
                ("window_id", Value::int(wid as i64)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    Err("window focus is not supported on this OS".to_string())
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
        let pid = mac_cg::move_window(app, x, y, w, h)?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("app", Value::str_val(app)),
                ("pid", Value::int(pid as i64)),
            ]),
            !args.has("minify"),
        );
        Ok(())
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
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let (wid, matched_app) = linux_x11::move_window(app, x, y, w, h)?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("app", Value::str_val(if matched_app.is_empty() { app.to_string() } else { matched_app })),
                ("window_id", Value::int(wid as i64)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    Err("window move is not supported on this OS".to_string())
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
    #[cfg(target_os = "linux")]
    {
        linux_x11::capture(args.opt("display"), args.opt("window"), args.opt("box"), out_path)?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err("screen capture is not supported on this OS".to_string());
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

    #[cfg(target_os = "macos")]
    {
        let ffmpeg = resolve_tool("ffmpeg")
            .ok_or_else(|| "ffmpeg required for screen recording (run 'dakun env ensure ffmpeg')".to_string())?;
        let detected;
        let input = match args.opt("display") {
            Some(d) => d,
            None => {
                detected = detect_avfoundation_screen(&ffmpeg);
                &detected
            }
        };
        let (code, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &[
                "-y", "-f", "avfoundation", "-framerate", fps, "-i", input,
                "-t", dur, "-c:v", "libx264", "-pix_fmt", "yuv420p", out_path,
            ],
        )?;
        if code != 0 {
            return Err(format!("screen record failed: {}", stderr.trim()));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let ffmpeg = resolve_tool("ffmpeg")
            .ok_or_else(|| "ffmpeg required for screen recording (run 'dakun env ensure ffmpeg')".to_string())?;
        let (code, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &[
                "-y", "-f", "gdigrab", "-framerate", fps, "-i", "desktop",
                "-t", dur, "-c:v", "libx264", "-pix_fmt", "yuv420p", out_path,
            ],
        )?;
        if code != 0 {
            return Err(format!("screen record failed: {}", stderr.trim()));
        }
    }
    #[cfg(target_os = "linux")]
    {
        linux_x11::record(out_path, dur, fps, args.opt("display"))?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err("unsupported OS for screen record".to_string());

    #[allow(unreachable_code)]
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

/// Parse the first `Capture screen` device index from `ffmpeg -f avfoundation -list_devices true -i ""` stderr.
#[cfg(any(target_os = "macos", test))]
fn parse_avfoundation_screen_index(stderr: &str) -> Option<String> {
    let mut in_video = false;
    for line in stderr.lines() {
        if line.contains("AVFoundation video devices:") {
            in_video = true;
            continue;
        }
        if line.contains("AVFoundation audio devices:") {
            break;
        }
        if in_video && let Some(prefix) = line.split("Capture screen").next()
            && prefix.len() < line.len()
            && let Some(open) = prefix.rfind('[')
            && let Some(close_rel) = prefix[open + 1..].find(']')
        {
            let idx = prefix[open + 1..open + 1 + close_rel].trim();
            if !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()) {
                return Some(format!("{idx}:none"));
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn detect_avfoundation_screen(ffmpeg: &str) -> String {
    run_cmd_capture(ffmpeg, &["-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .ok()
        .and_then(|(_, _, stderr)| parse_avfoundation_screen_index(&stderr))
        .unwrap_or_else(|| "1:none".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avfoundation_capture_screen_index() {
        let sample = "\
[AVFoundation indev @ 0x7c63014180] AVFoundation video devices:
[AVFoundation indev @ 0x7c63014180] [0] FaceTime HD Camera
[AVFoundation indev @ 0x7c63014180] [1] iPhone Camera
[AVFoundation indev @ 0x7c63014180] [2] iPhone Desk View Camera
[AVFoundation indev @ 0x7c63014180] [3] Capture screen 0
[AVFoundation indev @ 0x7c63014180] AVFoundation audio devices:
[AVFoundation indev @ 0x7c63014180] [0] Capture screen audio
";
        assert_eq!(parse_avfoundation_screen_index(sample).as_deref(), Some("3:none"));
        assert_eq!(parse_avfoundation_screen_index("no devices here"), None);
    }
}
