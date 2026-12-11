//! Domain 8: Managed Portable Tool Cache (~/.dakun/tools), PATH Resolution & Environment Doctor.
//! Eliminates missing-CLI errors (rg, ffmpeg, 7z, gh, adb, jadx, innoextract, sqlite3) and Windows PATH staleness.

use crate::binutil;
use crate::cli::{Args, print_json, run_cmd_capture};
use crate::json::Value;
use crate::net;
use std::path::{Path, PathBuf};

const MANAGED_TOOLS: &[&str] = &[
    "rg",
    "ffmpeg",
    "ffprobe",
    "git",
    "gh",
    "sqlite3",
    "7z",
    "adb",
    "jadx",
    "resvg",
    "cua-driver",
    "agent-device",
    "docker",
];

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "list" => cmd_list(args),
        "which" => cmd_which(args),
        "ensure" => cmd_ensure(args),
        "dotenv" => cmd_dotenv(args),
        "path" => cmd_path(args),
        "doctor" => cmd_doctor(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun env <subcommand>
  list                         Show all managed/known tools and their resolved locations
  which <tool>                 Resolve tool in ~/.dakun/tools or system PATH (skips Windows stubs)
  ensure <tool>                Install/cache portable tool (rg, ffmpeg, adb, jadx, 7z, gh, sqlite3)
  dotenv [file] [--example ex] Secret-safe .env audit: set/empty, duplicates, example drift; never prints values
  path                         Print ~/.dakun/tools/bin directory for PATH export
  doctor                       Full environment diagnostic (OS, PATH, tools, Windows policy/stub checks)",
            );
            Ok(())
        }
        other => Err(format!("unknown env subcommand '{other}' (try 'dakun env help')")),
    }
}

pub fn dakun_tools_dir() -> PathBuf {
    let home = crate::cli::env_var_nonempty("HOME")
        .or_else(|| crate::cli::env_var_nonempty("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".dakun").join("tools")
}

pub fn dakun_bin_dir() -> PathBuf {
    dakun_tools_dir().join("bin")
}

/// True if a directory or file path has a `WindowsApps` component (Store execution alias stubs).
#[cfg(any(target_os = "windows", test))]
pub fn is_windows_apps_path(path: &str) -> bool {
    path.split(['\\', '/'])
        .any(|seg| seg.eq_ignore_ascii_case("windowsapps"))
}

/// Scan PATH entries for an exact filename, skipping directories matched by `skip`.
#[cfg(target_os = "windows")]
pub fn find_in_path_filtered(exe_name: &str, skip: fn(&str) -> bool) -> Option<String> {
    let path_var = crate::cli::env_var("PATH")?;
    for raw_dir in path_var.split(';') {
        let dir = raw_dir.trim().trim_matches('"');
        if dir.is_empty() || skip(dir) {
            continue;
        }
        let cand = Path::new(dir).join(exe_name);
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

/// Resolve a tool executable, checking ~/.dakun/tools first, then system PATH,
/// then common WinGet / Homebrew locations (fixing stale Windows PATH!).
pub fn resolve_tool(name: &str) -> Option<String> {
    let path_var = crate::cli::env_var("PATH");
    resolve_tool_with_path(name, path_var.as_deref(), false)
}

#[cfg(target_os = "linux")]
fn is_wsl_env() -> bool {
    crate::cli::env_var("WSL_DISTRO_NAME").is_some()
        || crate::cli::env_var("WSL_INTEROP").is_some()
        || Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
}

#[cfg(target_os = "linux")]
fn is_wsl_win_mount(dir: &str) -> bool {
    let b = dir.as_bytes();
    b.len() >= 7 && dir.starts_with("/mnt/") && b[5].is_ascii_lowercase() && b[6] == b'/'
}

#[cfg(unix)]
fn is_executable_file(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(p) {
        Ok(m) => m.is_file() && (m.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn is_executable_file(p: &Path) -> bool {
    p.is_file()
}

fn resolve_tool_with_path(name: &str, path_var: Option<&str>, include_wsl_mounts: bool) -> Option<String> {
    let exe_names: Vec<String> = if cfg!(target_os = "windows") {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            name.to_string(),
        ]
    } else {
        vec![name.to_string()]
    };

    // 1. Check ~/.dakun/tools/bin and ~/.dakun/tools/<name>
    let bin_dir = dakun_bin_dir();
    for en in &exe_names {
        let p = bin_dir.join(en);
        if is_executable_file(&p) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    let tool_sub = dakun_tools_dir().join(name);
    if tool_sub.is_dir() {
        if let Some(found) = find_exe_recursive(&tool_sub, &exe_names, 4) {
            return Some(found.to_string_lossy().into_owned());
        }
    }

    // 2. Check PATH
    if let Some(path_var) = path_var {
        let sep = if cfg!(target_os = "windows") { ';' } else { ':' };
        #[cfg(target_os = "linux")]
        let skip_wsl_win = !include_wsl_mounts
            && !name.ends_with(".exe")
            && !name.ends_with(".cmd")
            && !name.ends_with(".bat")
            && is_wsl_env();
        #[cfg(not(target_os = "linux"))]
        let _ = include_wsl_mounts;
        for raw_dir in path_var.split(sep) {
            let dir = raw_dir.trim().trim_matches('"');
            if dir.is_empty() {
                continue;
            }
            // Skip slow 9P Windows drive mounts in WSL PATH for native Linux tools
            #[cfg(target_os = "linux")]
            if skip_wsl_win && is_wsl_win_mount(dir) {
                continue;
            }
            // Skip Windows Store App Execution Alias stubs
            #[cfg(target_os = "windows")]
            if is_windows_apps_path(dir) && matches!(name, "python" | "python3") {
                continue;
            }
            for en in &exe_names {
                let candidate = Path::new(dir).join(en);
                if is_executable_file(&candidate) {
                    return Some(candidate.to_string_lossy().into_owned());
                }
            }
        }
    }

    // 3. Common fallback locations (Homebrew on macOS, WinGet packages on Windows)
    #[cfg(target_os = "macos")]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            let p = Path::new(dir).join(name);
            if p.is_file() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local_app) = crate::cli::env_var_nonempty("LOCALAPPDATA") {
            let winget_links = PathBuf::from(&local_app).join("Microsoft\\WinGet\\Links");
            for en in &exe_names {
                let p = winget_links.join(en);
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
    }

    None
}

fn find_exe_recursive(dir: &Path, names: &[String], depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(usize, PathBuf)> = None;
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                if let Some(rank) = names.iter().position(|n| n.eq_ignore_ascii_case(fname)) {
                    if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                        best = Some((rank, p));
                    }
                }
            }
        } else if p.is_dir() {
            subdirs.push(p);
        }
    }
    if let Some((_, p)) = best {
        return Some(p);
    }
    for sub in subdirs {
        if let Some(found) = find_exe_recursive(&sub, names, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// Batch-resolve a list of tools. On Windows, listing each PATH directory once beats ~1,000+ stat calls
/// across `.exe`/`.cmd`/`.bat` candidates. Elsewhere a direct stat per tool and directory is cheaper than
/// listing large directories such as `/usr/bin` and Homebrew's `bin` on every call.
fn resolve_many_tools(tools: &[&str], path_var: Option<&str>) -> Vec<Option<String>> {
    if cfg!(target_os = "windows") {
        scan_many_tools(tools, path_var)
    } else {
        tools.iter().map(|t| resolve_tool_with_path(t, path_var, false)).collect()
    }
}

/// Resolve tools by scanning each PATH/cache directory once.
/// Within each directory, ranks `.exe`, then `.cmd`, then `.bat`, then the bare name — matching `resolve_tool_with_path`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn scan_many_tools(tools: &[&str], path_var: Option<&str>) -> Vec<Option<String>> {
    let mut results: Vec<Option<String>> = vec![None; tools.len()];
    let mut remaining = tools.len();

    let scan_dir = |dir: &Path, skip_py_stub: bool, results: &mut [Option<String>], remaining: &mut usize| {
        if *remaining == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut best: Vec<Option<(u8, String)>> = vec![None; tools.len()];
        for ent in rd.flatten() {
            let fname_os = ent.file_name();
            let Some(fname) = fname_os.to_str() else {
                continue;
            };
            #[cfg(target_os = "windows")]
            let (stem, rank): (&str, u8) = {
                let b = fname.as_bytes();
                if b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".exe") {
                    (&fname[..b.len() - 4], 0)
                } else if b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".cmd") {
                    (&fname[..b.len() - 4], 1)
                } else if b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".bat") {
                    (&fname[..b.len() - 4], 2)
                } else {
                    (fname, 3)
                }
            };
            #[cfg(not(target_os = "windows"))]
            let rank: u8 = 0;

            for (idx, &tool) in tools.iter().enumerate() {
                if results[idx].is_some() {
                    continue;
                }
                if skip_py_stub && matches!(tool, "python" | "python3") {
                    continue;
                }
                if best[idx].as_ref().is_some_and(|(r, _)| *r <= rank) {
                    continue;
                }
                #[cfg(target_os = "windows")]
                let matched = stem.eq_ignore_ascii_case(tool);
                #[cfg(not(target_os = "windows"))]
                let matched = fname == tool;
                if matched && is_executable_file(&ent.path()) {
                    best[idx] = Some((rank, ent.path().to_string_lossy().into_owned()));
                }
            }
        }
        for (idx, slot) in best.into_iter().enumerate() {
            if let Some((_, path)) = slot {
                results[idx] = Some(path);
                *remaining -= 1;
            }
        }
    };

    // 1. Check ~/.dakun/tools/bin and ~/.dakun/tools/<name>
    scan_dir(&dakun_bin_dir(), false, &mut results, &mut remaining);
    let tools_dir = dakun_tools_dir();
    if tools_dir.is_dir() && remaining > 0 {
        for (idx, &tool) in tools.iter().enumerate() {
            if results[idx].is_some() {
                continue;
            }
            let sub = tools_dir.join(tool);
            if sub.is_dir() {
                let exe_names: Vec<String> = if cfg!(target_os = "windows") {
                    vec![
                        format!("{tool}.exe"),
                        format!("{tool}.cmd"),
                        format!("{tool}.bat"),
                        tool.to_string(),
                    ]
                } else {
                    vec![tool.to_string()]
                };
                if let Some(found) = find_exe_recursive(&sub, &exe_names, 4) {
                    results[idx] = Some(found.to_string_lossy().into_owned());
                    remaining -= 1;
                }
            }
        }
    }

    // 2. Scan each unique PATH directory once
    if let Some(pv) = path_var {
        let sep = if cfg!(target_os = "windows") { ';' } else { ':' };
        #[cfg(target_os = "linux")]
        let skip_wsl_win = is_wsl_env();
        let mut seen: Vec<String> = Vec::new();
        for raw_dir in pv.split(sep) {
            if remaining == 0 {
                break;
            }
            let dir = raw_dir.trim().trim_matches('"');
            if dir.is_empty() {
                continue;
            }
            #[cfg(target_os = "linux")]
            if skip_wsl_win && is_wsl_win_mount(dir) {
                continue;
            }
            let key = if cfg!(target_os = "windows") {
                dir.to_ascii_lowercase()
            } else {
                dir.to_string()
            };
            if seen.contains(&key) {
                continue;
            }
            #[cfg(target_os = "windows")]
            let skip_py = is_windows_apps_path(dir);
            #[cfg(not(target_os = "windows"))]
            let skip_py = false;
            seen.push(key);
            scan_dir(Path::new(dir), skip_py, &mut results, &mut remaining);
        }
    }

    // 3. Common fallback locations
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        scan_dir(Path::new(dir), false, &mut results, &mut remaining);
    }
    #[cfg(target_os = "windows")]
    if remaining > 0 {
        if let Some(local_app) = crate::cli::env_var_nonempty("LOCALAPPDATA") {
            let winget_links = PathBuf::from(&local_app).join("Microsoft\\WinGet\\Links");
            scan_dir(&winget_links, false, &mut results, &mut remaining);
        }
    }

    results
}

fn cmd_list(args: &Args) -> Result<(), String> {
    let path_var = crate::cli::env_var("PATH");
    let resolved_all = resolve_many_tools(MANAGED_TOOLS, path_var.as_deref());
    let mut rows = Vec::new();
    for (&t, resolved) in MANAGED_TOOLS.iter().zip(resolved_all.into_iter()) {
        let source = match &resolved {
            Some(p) if p.contains(".dakun") => "dakun-cache",
            Some(_) => "system",
            None => "missing",
        };
        rows.push(Value::obj(vec![
            ("tool", Value::str_val(t)),
            ("status", Value::str_val(source)),
            ("path", resolved.map(Value::String).unwrap_or(Value::Null)),
        ]));
    }
    print_json(
        &Value::obj(vec![
            ("cache_dir", Value::str_val(dakun_tools_dir().to_string_lossy())),
            ("tools", Value::Array(rows)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_which(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "tool")?;
    let path_var = crate::cli::env_var("PATH");
    let found = resolve_tool_with_path(name, path_var.as_deref(), false)
        .or_else(|| resolve_tool_with_path(name, path_var.as_deref(), true));
    match found {
        Some(p) => {
            if args.has("raw") {
                crate::cli::write_stdout_line(&p);
            } else {
                print_json(
                    &Value::obj(vec![
                        ("tool", Value::str_val(name)),
                        ("found", Value::Bool(true)),
                        ("path", Value::str_val(p)),
                    ]),
                    !args.has("minify"),
                );
            }
            Ok(())
        }
        None => Err(format!("tool '{name}' not found (try 'dakun env ensure {name}')")),
    }
}

fn cmd_path(args: &Args) -> Result<(), String> {
    let p = dakun_bin_dir();
    if args.has("json") {
        print_json(&Value::obj(vec![("bin_dir", Value::str_val(p.to_string_lossy()))]), !args.has("minify"));
    } else {
        crate::cli::write_stdout_line(&p.to_string_lossy());
    }
    Ok(())
}

fn cmd_ensure(args: &Args) -> Result<(), String> {
    let tool = args.req_pos(0, "tool")?;
    if !args.has("force") {
        if let Some(existing) = resolve_tool(tool) {
            print_json(
                &Value::obj(vec![
                    ("ok", Value::Bool(true)),
                    ("tool", Value::str_val(tool)),
                    ("action", Value::str_val("already_available")),
                    ("path", Value::str_val(existing)),
                ]),
                !args.has("minify"),
            );
            return Ok(());
        }
    }

    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    // Portable direct-download recipes (no root/admin required!)
    let url: Option<&str> = match (tool, os, arch) {
        ("adb", "macos", _) => Some("https://dl.google.com/android/repository/platform-tools-latest-darwin.zip"),
        ("adb", "windows", _) => Some("https://dl.google.com/android/repository/platform-tools-latest-windows.zip"),
        // glibc-linked downloads: musl (Alpine) falls through to the package manager instead.
        ("adb", "linux", _) if cfg!(target_env = "gnu") => Some("https://dl.google.com/android/repository/platform-tools-latest-linux.zip"),
        ("jadx", _, _) => Some("https://github.com/skylot/jadx/releases/download/v1.5.1/jadx-1.5.1.zip"),
        ("ffmpeg" | "ffprobe", "windows", _) => Some("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"),
        ("ffmpeg" | "ffprobe", "linux", "x86_64") => Some("https://johnvansickle.com/ffmpeg/releases/ffmpeg-release-amd64-static.tar.xz"),
        ("ffmpeg" | "ffprobe", "linux", "aarch64") => Some("https://johnvansickle.com/ffmpeg/releases/ffmpeg-release-arm64-static.tar.xz"),
        ("rg", "macos", "aarch64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-aarch64-apple-darwin.tar.gz"),
        ("rg", "macos", "x86_64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-apple-darwin.tar.gz"),
        ("rg", "windows", "x86_64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip"),
        ("sqlite3", "windows", "x86_64") => Some("https://www.sqlite.org/2026/sqlite-tools-win-x64-3550000.zip"),
        ("sqlite3", "windows", "aarch64") => Some("https://www.sqlite.org/2026/sqlite-tools-win-arm64-3550000.zip"),
        ("rg", "linux", "x86_64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-unknown-linux-musl.tar.gz"),
        ("rg", "linux", "aarch64") if cfg!(target_env = "gnu") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-aarch64-unknown-linux-gnu.tar.gz"),
        ("sqlite3", "linux", "x86_64") if cfg!(target_env = "gnu") => Some("https://www.sqlite.org/2025/sqlite-tools-linux-x64-3490100.zip"),
        _ => None,
    };

    if let Some(dl_url) = url {
        let cache_name = if matches!(tool, "ffmpeg" | "ffprobe") { "ffmpeg" } else { tool };
        let dest = dakun_tools_dir().join(cache_name);
        std::fs::create_dir_all(&dest).map_err(|e| format!("cannot create cache dir: {e}"))?;
        let resp = net::http_request("GET", dl_url, &[], None, 180, true)?;
        if resp.status < 200 || resp.status >= 400 {
            return Err(format!("download failed ({}) from {dl_url}", resp.status));
        }
        if dl_url.ends_with(".zip") {
            binutil::zip_extract_all(&resp.body, &dest)?;
        } else if dl_url.ends_with(".tar.gz") {
            let tar = binutil::gunzip(&resp.body)?;
            binutil::tar_extract_or_list(&tar, Some(&dest))?;
        } else if dl_url.ends_with(".tar.xz") {
            let tmp_arc = dest.join("_download.tar.xz");
            std::fs::write(&tmp_arc, &resp.body).map_err(|e| format!("cannot write temp archive: {e}"))?;
            let tar_bin = resolve_tool("tar").ok_or_else(|| "tar is required to extract .tar.xz archives".to_string())?;
            let arc_s = tmp_arc.to_string_lossy().into_owned();
            let dest_s = dest.to_string_lossy().into_owned();
            let (code, _, stderr) = run_cmd_capture(&tar_bin, &["-xf", &arc_s, "-C", &dest_s])?;
            let _ = std::fs::remove_file(&tmp_arc);
            if code != 0 {
                return Err(format!("failed extracting {dl_url}: {}", stderr.trim()));
            }
        }
        // Ensure executable bit and link into ~/.dakun/tools/bin on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin_dir = dakun_bin_dir();
            let _ = std::fs::create_dir_all(&bin_dir);
            let link_names: &[&str] = if cache_name == "ffmpeg" { &["ffmpeg", "ffprobe"] } else { &[tool] };
            for &ln in link_names {
                if let Some(found) = find_exe_recursive(&dest, &[ln.to_string()], 5) {
                    if let Ok(m) = std::fs::metadata(&found) {
                        let mut perms = m.permissions();
                        perms.set_mode(perms.mode() | 0o755);
                        let _ = std::fs::set_permissions(&found, perms);
                    }
                    let link_path = bin_dir.join(ln);
                    let _ = std::fs::remove_file(&link_path);
                    let _ = std::os::unix::fs::symlink(&found, &link_path);
                }
            }
        }
        let resolved = resolve_tool(tool).unwrap_or_else(|| dest.to_string_lossy().into_owned());
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("tool", Value::str_val(tool)),
                ("action", Value::str_val("downloaded_portable")),
                ("path", Value::str_val(resolved)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }

    // Fallback to OS package manager (Homebrew on macOS, WinGet on Windows, apt/dnf/apk/pacman on Linux)
    #[cfg(target_os = "macos")]
    {
        let brew_pkg = match tool {
            "7z" => "sevenzip",
            "rg" => "ripgrep",
            other => other,
        };
        let (code, _, stderr) = run_cmd_capture("brew", &["install", brew_pkg])?;
        if code != 0 {
            return Err(format!("brew install {brew_pkg} failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("tool", Value::str_val(tool)),
                ("action", Value::str_val("installed_brew")),
                ("path", resolve_tool(tool).map(Value::String).unwrap_or(Value::Null)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let wg_id = match tool {
            "rg" => "BurntSushi.ripgrep.MSVC",
            "7z" => "7zip.7zip",
            "gh" => "GitHub.cli",
            "ffmpeg" | "ffprobe" => "Gyan.FFmpeg",
            "sqlite3" => "SQLite.SQLite",
            other => other,
        };
        let (code, _, stderr) = run_cmd_capture(
            "winget",
            &["install", "--id", wg_id, "--accept-package-agreements", "--accept-source-agreements"],
        )?;
        if code != 0 {
            return Err(format!("winget install {wg_id} failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("tool", Value::str_val(tool)),
                ("action", Value::str_val("installed_winget")),
                ("path", resolve_tool(tool).map(Value::String).unwrap_or(Value::Null)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        return ensure_linux_pkgmgr(tool, args);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    Err(format!("no portable recipe configured for '{tool}' on {os}/{arch}"))
}

#[cfg(target_os = "linux")]
fn ensure_linux_pkgmgr(tool: &str, args: &Args) -> Result<(), String> {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    let is_root = unsafe { geteuid() } == 0;
    let sudo_bin = if is_root { None } else { resolve_tool("sudo") };
    let can_sudo = is_root
        || sudo_bin
            .as_deref()
            .and_then(|s| run_cmd_capture(s, &["-n", "true"]).ok())
            .is_some_and(|(c, _, _)| c == 0);

    let (mgr, action, pkg, install_args, hint_cmd): (&str, &str, &str, Vec<&str>, String) =
        if let Some(apt) = resolve_tool("apt-get") {
            let pkg = match tool {
                "rg" => "ripgrep",
                "7z" => "p7zip-full",
                "ffmpeg" | "ffprobe" => "ffmpeg",
                "sqlite3" => "sqlite3",
                "rsvg-convert" => "librsvg2-bin",
                "docker" => "docker.io",
                other => other,
            };
            let hint = if is_root {
                format!("apt-get update && apt-get install -y {pkg}")
            } else {
                format!("sudo apt-get update && sudo apt-get install -y {pkg}")
            };
            // Store leaked or static? Keep owned strings cleanly below.
            let _ = apt;
            ("apt-get", "installed_apt", pkg, vec!["install", "-y", pkg], hint)
        } else if resolve_tool("dnf").is_some() {
            let pkg = match tool {
                "rg" => "ripgrep",
                "7z" => "p7zip-plugins",
                "adb" => "android-tools",
                "ffmpeg" | "ffprobe" => "ffmpeg",
                "sqlite3" => "sqlite",
                "rsvg-convert" => "librsvg2-tools",
                other => other,
            };
            let hint = if is_root { format!("dnf install -y {pkg}") } else { format!("sudo dnf install -y {pkg}") };
            ("dnf", "installed_dnf", pkg, vec!["install", "-y", pkg], hint)
        } else if resolve_tool("apk").is_some() {
            let pkg = match tool {
                "rg" => "ripgrep",
                "7z" => "7zip",
                "adb" => "android-tools",
                "ffmpeg" | "ffprobe" => "ffmpeg",
                "sqlite3" => "sqlite",
                other => other,
            };
            let hint = if is_root { format!("apk add {pkg}") } else { format!("sudo apk add {pkg}") };
            ("apk", "installed_apk", pkg, vec!["add", pkg], hint)
        } else if resolve_tool("pacman").is_some() {
            let pkg = match tool {
                "rg" => "ripgrep",
                "7z" => "p7zip",
                "adb" => "android-tools",
                "ffmpeg" | "ffprobe" => "ffmpeg",
                "sqlite3" => "sqlite",
                "rsvg-convert" => "librsvg",
                other => other,
            };
            let hint = if is_root {
                format!("pacman -S --noconfirm {pkg}")
            } else {
                format!("sudo pacman -S --noconfirm {pkg}")
            };
            ("pacman", "installed_pacman", pkg, vec!["-S", "--noconfirm", pkg], hint)
        } else {
            return Err(format!(
                "no portable recipe for '{tool}' on linux/{} and no supported package manager (apt-get, dnf, apk, pacman) found",
                std::env::consts::ARCH
            ));
        };

    if !can_sudo {
        return Err(format!(
            "cannot auto-install '{tool}' without non-interactive sudo; install it with: {hint_cmd}"
        ));
    }

    let mgr_path = resolve_tool(mgr).unwrap_or_else(|| mgr.to_string());
    let run_priv = |argv: &[&str]| -> Result<(i32, String, String), String> {
        if is_root {
            run_cmd_capture(&mgr_path, argv)
        } else {
            let mut full = vec!["-n", &mgr_path];
            full.extend_from_slice(argv);
            run_cmd_capture(sudo_bin.as_deref().unwrap_or("sudo"), &full)
        }
    };

    if mgr == "apt-get" {
        let _ = run_priv(&["update", "-qq"]);
    }
    let (code, _, stderr) = run_priv(&install_args)?;
    if code != 0 {
        return Err(format!("{mgr} failed installing '{pkg}': {} (try: {hint_cmd})", stderr.trim()));
    }
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("tool", Value::str_val(tool)),
            ("action", Value::str_val(action)),
            ("path", resolve_tool(tool).map(Value::String).unwrap_or(Value::Null)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

pub fn cmd_doctor(args: &Args) -> Result<(), String> {
    let path_var = crate::cli::env_var("PATH");
    let resolved_all = resolve_many_tools(MANAGED_TOOLS, path_var.as_deref());
    let mut available = Vec::new();
    let mut missing = Vec::new();
    for (&t, resolved) in MANAGED_TOOLS.iter().zip(resolved_all.into_iter()) {
        if let Some(p) = resolved {
            available.push(Value::obj(vec![
                ("tool", Value::str_val(t)),
                ("path", Value::str_val(p)),
            ]));
        } else {
            missing.push(Value::str_val(t));
        }
    }

    #[allow(unused_mut)]
    let mut warnings = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(path_var) = crate::cli::env_var("PATH") {
            if path_var.to_ascii_lowercase().contains("windowsapps") {
                warnings.push(Value::str_val("WindowsApps alias folder is in PATH (watch out for Store python stub)"));
            }
        }
    }

    let out = Value::obj(vec![
        ("dakun_version", Value::str_val(env!("CARGO_PKG_VERSION"))),
        ("os", Value::str_val(std::env::consts::OS)),
        ("arch", Value::str_val(std::env::consts::ARCH)),
        ("tools_cache_dir", Value::str_val(dakun_tools_dir().to_string_lossy())),
        ("available_count", Value::uint(available.len() as u64)),
        ("missing_count", Value::uint(missing.len() as u64)),
        ("available", Value::Array(available)),
        ("missing", Value::Array(missing)),
        ("warnings", Value::Array(warnings)),
    ]);
    print_json(&out, !args.has("minify"));
    Ok(())
}

fn cmd_dotenv(args: &Args) -> Result<(), String> {
    let env_path = args.pos(0).unwrap_or(".env");
    let entries = parse_dotenv_file(env_path)?;
    // Values are never echoed, not even a prefix or length: only whether each key is set.
    // Duplicates are reported with every line they appear on; the last one wins, as in dotenv loaders.
    let mut keys: Vec<(String, bool, Vec<usize>)> = Vec::new();
    for (k, v, line) in &entries {
        if let Some(slot) = keys.iter_mut().find(|(ek, _, _)| ek == k) {
            slot.1 = !v.is_empty();
            slot.2.push(*line);
        } else {
            keys.push((k.clone(), !v.is_empty(), vec![*line]));
        }
    }
    let line_list = |ls: &[usize]| Value::Array(ls.iter().map(|l| Value::uint(*l as u64)).collect());
    let empty_keys: Vec<Value> = keys.iter().filter(|k| !k.1).map(|k| Value::str_val(&k.0)).collect();
    let duplicates: Vec<Value> = keys
        .iter()
        .filter(|k| k.2.len() > 1)
        .map(|k| Value::obj(vec![("key", Value::str_val(&k.0)), ("lines", line_list(&k.2))]))
        .collect();
    let keys_out: Vec<Value> = keys
        .iter()
        .map(|(k, set, lines)| {
            Value::obj(vec![
                ("key", Value::str_val(k)),
                ("set", Value::Bool(*set)),
                ("line", Value::uint(*lines.last().unwrap_or(&0) as u64)),
            ])
        })
        .collect();

    let mut pairs = vec![
        ("path", Value::str_val(env_path)),
        ("total_keys", Value::uint(keys.len() as u64)),
        ("empty_count", Value::uint(empty_keys.len() as u64)),
        ("empty_keys", Value::Array(empty_keys)),
        ("duplicate_keys", Value::Array(duplicates)),
    ];
    if let Some(ex_path) = args.opt("example") {
        let expected = parse_dotenv_file(ex_path)?;
        let missing: Vec<Value> = expected
            .iter()
            .filter(|(ek, _, _)| !keys.iter().any(|(k, _, _)| k == ek))
            .map(|(ek, _, _)| Value::str_val(ek))
            .collect();
        let extra: Vec<Value> = keys
            .iter()
            .filter(|(k, _, _)| !expected.iter().any(|(ek, _, _)| ek == k))
            .map(|(k, _, _)| Value::str_val(k))
            .collect();
        pairs.push(("missing_from_example", Value::Array(missing)));
        pairs.push(("not_in_example", Value::Array(extra)));
    }
    pairs.push(("keys", Value::Array(keys_out)));
    print_json(&Value::obj(pairs), !args.has("minify"));
    Ok(())
}

fn parse_dotenv_file(path: &str) -> Result<Vec<(String, String, usize)>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read '{path}': {e}"))?;
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim().strip_prefix("export ").unwrap_or(raw.trim()).trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            if !key.is_empty() {
                out.push((key, val, idx + 1));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_many_tools_matches_resolve_tool_ranking() {
        let dir = std::env::temp_dir().join(format!("dakun_tool_rank_{}", crate::cli::get_pid()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Case 1: bare `x`, `x.cmd`, and `x.ps1`
        std::fs::write(dir.join("x"), b"#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("x.cmd"), b"@echo off\r\n").unwrap();
        std::fs::write(dir.join("x.ps1"), b"Write-Host ok\r\n").unwrap();

        // Case 2: bare `y`, `y.bat`, `y.ps1`
        std::fs::write(dir.join("y"), b"#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("y.bat"), b"@echo off\r\n").unwrap();
        std::fs::write(dir.join("y.ps1"), b"Write-Host ok\r\n").unwrap();

        // Case 3: bare `z`, `z.bat`, `z.cmd`, `z.exe`
        std::fs::write(dir.join("z"), b"#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("z.bat"), b"@echo off\r\n").unwrap();
        std::fs::write(dir.join("z.cmd"), b"@echo off\r\n").unwrap();
        std::fs::write(dir.join("z.exe"), b"MZ").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["x", "y", "z"] {
                std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        let pv = dir.to_string_lossy().into_owned();
        let many = scan_many_tools(&["x", "y", "z"], Some(&pv));
        let wx = resolve_tool_with_path("x", Some(&pv), false);
        let wy = resolve_tool_with_path("y", Some(&pv), false);
        let wz = resolve_tool_with_path("z", Some(&pv), false);

        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(many[0], wx, "resolve_many_tools and resolve_tool_with_path disagree for x");
        assert_eq!(many[1], wy, "resolve_many_tools and resolve_tool_with_path disagree for y");
        assert_eq!(many[2], wz, "resolve_many_tools and resolve_tool_with_path disagree for z");

        #[cfg(target_os = "windows")]
        {
            assert!(wx.as_deref().unwrap().ends_with("x.cmd"), "got {wx:?}");
            assert!(wy.as_deref().unwrap().ends_with("y.bat"), "got {wy:?}");
            assert!(wz.as_deref().unwrap().ends_with("z.exe"), "got {wz:?}");
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(wx.as_deref().unwrap().ends_with("/x"), "got {wx:?}");
            assert!(wy.as_deref().unwrap().ends_with("/y"), "got {wy:?}");
            assert!(wz.as_deref().unwrap().ends_with("/z"), "got {wz:?}");
        }
    }
}
