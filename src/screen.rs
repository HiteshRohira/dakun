//! Domain 3: Cross-Platform Screen Capture, Recording, Window Control & Clipboard.
//! Uses native OS APIs (CoreGraphics FFI on macOS, Win32 FFI on Windows) for instant <2ms window/display queries.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "displays" => cmd_displays(args),
        "windows" => cmd_windows(args),
        "focus" => cmd_focus(args),
        "move" => cmd_move(args),
        "capture" => cmd_capture(args),
        "record" => cmd_record(args),
        "clip" => cmd_clip(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun screen <subcommand>
  displays                     List connected and virtual displays with exact bounds
  windows [--app name]         List visible desktop windows (ID, app, title, PID, bounds)
  focus <app_or_title>         Bring application or window to front
  move <app> --box x,y,w,h     Move and resize an application's front window
  capture -o <out.png>         Capture display (--display N), window (--window ID), or region (--box x,y,w,h)
  record -o <out.mp4> --duration 5  Bounded screen recording via FFmpeg
  clip <get|set> [text]        Cross-platform UTF-8 clipboard read/write"
            );
            Ok(())
        }
        other => Err(format!("unknown screen subcommand '{other}' (try 'dakun screen help')")),
    }
}

// --- Native macOS CoreGraphics FFI (zero subprocess overhead!) ---
#[cfg(target_os = "macos")]
mod mac_cg {
    use crate::json::Value;
    use std::ffi::c_void;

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

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(max_displays: u32, active_displays: *mut u32, display_count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGDisplayPixelsWide(display: u32) -> usize;
        fn CGDisplayPixelsHigh(display: u32) -> usize;
        fn CGMainDisplayID() -> u32;
        fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(arr: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(arr: *const c_void, idx: isize) -> *const c_void;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external: u8,
        ) -> *const c_void;
        fn CFStringGetCString(s: *const c_void, buf: *mut u8, buf_size: isize, encoding: u32) -> u8;
        fn CFNumberGetValue(num: *const c_void, the_type: isize, value_ptr: *mut c_void) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
    const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
    const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

    fn cf_str(s: &str) -> *const c_void {
        unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        }
    }

    fn read_cf_string(ptr: *const c_void) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut buf = [0u8; 512];
        let ok = unsafe { CFStringGetCString(ptr, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }

    fn read_cf_i64(ptr: *const c_void) -> Option<i64> {
        if ptr.is_null() {
            return None;
        }
        let mut out: i64 = 0;
        let ok = unsafe { CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, (&mut out as *mut i64).cast()) };
        if ok != 0 { Some(out) } else { None }
    }

    fn read_cf_f64(ptr: *const c_void) -> Option<f64> {
        if ptr.is_null() {
            return None;
        }
        let mut out: f64 = 0.0;
        let ok = unsafe { CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, (&mut out as *mut f64).cast()) };
        if ok != 0 { Some(out) } else { None }
    }

    pub fn displays() -> Vec<Value> {
        let mut ids = [0u32; 16];
        let mut count = 0u32;
        let main_id = unsafe { CGMainDisplayID() };
        let rc = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
        if rc != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &id in &ids[..count as usize] {
            let b = unsafe { CGDisplayBounds(id) };
            let pw = unsafe { CGDisplayPixelsWide(id) };
            let ph = unsafe { CGDisplayPixelsHigh(id) };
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
        let arr = unsafe {
            CGWindowListCopyWindowInfo(
                K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
                0,
            )
        };
        if arr.is_null() {
            return Vec::new();
        }
        let k_owner = cf_str("kCGWindowOwnerName");
        let k_name = cf_str("kCGWindowName");
        let k_pid = cf_str("kCGWindowOwnerPID");
        let k_num = cf_str("kCGWindowNumber");
        let k_layer = cf_str("kCGWindowLayer");
        let k_bounds = cf_str("kCGWindowBounds");
        let k_x = cf_str("X");
        let k_y = cf_str("Y");
        let k_w = cf_str("Width");
        let k_h = cf_str("Height");

        let filter_lc = filter_app.map(|s| s.to_ascii_lowercase());
        let count = unsafe { CFArrayGetCount(arr) };
        let mut out = Vec::new();

        for i in 0..count {
            let dict = unsafe { CFArrayGetValueAtIndex(arr, i) };
            if dict.is_null() {
                continue;
            }
            let layer = read_cf_i64(unsafe { CFDictionaryGetValue(dict, k_layer) }).unwrap_or(0);
            if layer != 0 {
                continue;
            }
            let owner = read_cf_string(unsafe { CFDictionaryGetValue(dict, k_owner) }).unwrap_or_default();
            let title = read_cf_string(unsafe { CFDictionaryGetValue(dict, k_name) }).unwrap_or_default();
            if let Some(ref f) = filter_lc {
                if !owner.to_ascii_lowercase().contains(f) && !title.to_ascii_lowercase().contains(f) {
                    continue;
                }
            }
            let pid = read_cf_i64(unsafe { CFDictionaryGetValue(dict, k_pid) }).unwrap_or(0);
            let wid = read_cf_i64(unsafe { CFDictionaryGetValue(dict, k_num) }).unwrap_or(0);
            let bdict = unsafe { CFDictionaryGetValue(dict, k_bounds) };
            let (x, y, w, h) = if !bdict.is_null() {
                (
                    read_cf_f64(unsafe { CFDictionaryGetValue(bdict, k_x) }).unwrap_or(0.0),
                    read_cf_f64(unsafe { CFDictionaryGetValue(bdict, k_y) }).unwrap_or(0.0),
                    read_cf_f64(unsafe { CFDictionaryGetValue(bdict, k_w) }).unwrap_or(0.0),
                    read_cf_f64(unsafe { CFDictionaryGetValue(bdict, k_h) }).unwrap_or(0.0),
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
                    CFRelease(k);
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
        let Some((hwnd, _, _, _)) = state.items.first().copied() else {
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

fn cmd_clip(args: &Args) -> Result<(), String> {
    let op = args.req_pos(0, "get|set")?;
    match op {
        "get" => {
            #[cfg(target_os = "macos")]
            let (_, stdout, _) = run_cmd_capture("pbpaste", &[])?;
            #[cfg(target_os = "windows")]
            let (_, stdout, _) = run_cmd_capture(
                "powershell.exe",
                &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "Get-Clipboard -Raw"],
            )?;
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let stdout = String::new();
            if args.has("json") {
                print_json(&Value::obj(vec![("text", Value::str_val(stdout))]), !args.has("minify"));
            } else {
                print!("{stdout}");
            }
            Ok(())
        }
        "set" => {
            let text = args.req_pos(1, "text")?;
            #[cfg(target_os = "macos")]
            let prog: (&str, &[&str]) = ("pbcopy", &[]);
            #[cfg(target_os = "windows")]
            let prog: (&str, &[&str]) = ("clip.exe", &[]);
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            return Err("clipboard set is supported on macOS and Windows".to_string());

            let mut child = Command::new(prog.0)
                .args(prog.1)
                .stdin(Stdio::piped())
                .spawn()
                .map_err(|e| format!("clipboard spawn failed: {e}"))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            print_json(&Value::obj(vec![("ok", Value::Bool(true)), ("bytes", Value::uint(text.len() as u64))]), !args.has("minify"));
            Ok(())
        }
        other => Err(format!("unknown clip op '{other}' (use get or set)")),
    }
}
