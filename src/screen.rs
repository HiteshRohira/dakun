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

    #[link(name = "user32")]
    unsafe extern "system" {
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
        items: Vec<(isize, u32, String, RECT)>,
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
            let state = &mut *(lparam as *mut EnumState);
            if let Some(ref f) = state.filter {
                if !title.to_ascii_lowercase().contains(f) {
                    return 1;
                }
            }
            state.items.push((hwnd, pid, title, rect));
            1
        }
    }

    pub fn windows(filter: Option<&str>) -> Vec<Value> {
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
            .map(|(hwnd, pid, title, r)| {
                Value::obj(vec![
                    ("window_id", Value::int(hwnd as i64)),
                    ("pid", Value::uint(pid as u64)),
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
        let mut state = EnumState {
            filter: Some(filter.to_ascii_lowercase()),
            items: Vec::new(),
        };
        unsafe {
            EnumWindows(enum_cb, &mut state as *mut EnumState as isize);
        }
        let Some(&(hwnd, _, _, _)) = state.items.first() else {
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
    #[cfg(target_os = "macos")]
    let list = mac_cg::displays();
    #[cfg(not(target_os = "macos"))]
    let list: Vec<Value> = Vec::new();
    print_json(
        &Value::obj(vec![
            ("count", Value::uint(list.len() as u64)),
            ("displays", Value::Array(list)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_windows(args: &Args) -> Result<(), String> {
    let filter = args.opt("app").or_else(|| args.pos(0));
    #[cfg(target_os = "macos")]
    let list = mac_cg::windows(filter);
    #[cfg(target_os = "windows")]
    let list = win_api::windows(filter);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let list: Vec<Value> = Vec::new();

    print_json(
        &Value::obj(vec![
            ("count", Value::uint(list.len() as u64)),
            ("windows", Value::Array(list)),
        ]),
        !args.has("minify"),
    );
    Ok(())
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
        print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("window_id", Value::int(hwnd as i64))]), !args.has("minify"));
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
        print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("window_id", Value::int(hwnd as i64))]), !args.has("minify"));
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
        let ps_cmd = format!(
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[System.Windows.Forms.SystemInformation]::VirtualScreen; $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); $bmp.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()",
            out_path.replace('\'', "''")
        );
        let (code, _, stderr) = run_cmd_capture(
            "powershell.exe",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_cmd],
        )?;
        if code != 0 {
            return Err(format!("screen capture failed: {}", stderr.trim()));
        }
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
