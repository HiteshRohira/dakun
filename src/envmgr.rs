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
    "innoextract",
    "cua-driver",
    "agent-device",
    "docker",
    "VBoxManage",
    "tart",
];

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "list" => cmd_list(args),
        "which" => cmd_which(args),
        "ensure" => cmd_ensure(args),
        "path" => cmd_path(args),
        "doctor" => cmd_doctor(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun env <subcommand>
  list                         Show all managed/known tools and their resolved locations
  which <tool>                 Resolve tool in ~/.dakun/tools or system PATH (skips Windows stubs)
  ensure <tool>                Install/cache portable tool (rg, ffmpeg, adb, jadx, innoextract, 7z, gh)
  path                         Print ~/.dakun/tools/bin directory for PATH export
  doctor                       Full environment diagnostic (OS, PATH, tools, Windows policy/stub checks)"
            );
            Ok(())
        }
        other => Err(format!("unknown env subcommand '{other}' (try 'dakun env help')")),
    }
}

pub fn dakun_tools_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".dakun").join("tools")
}

pub fn dakun_bin_dir() -> PathBuf {
    dakun_tools_dir().join("bin")
}

/// Resolve a tool executable, checking ~/.dakun/tools first, then system PATH,
/// then common WinGet / Homebrew locations (fixing stale Windows PATH!).
pub fn resolve_tool(name: &str) -> Option<String> {
    let exe_names: Vec<String> = if cfg!(target_os = "windows") {
        vec![format!("{name}.exe"), format!("{name}.cmd"), name.to_string()]
    } else {
        vec![name.to_string()]
    };

    // 1. Check ~/.dakun/tools/bin and ~/.dakun/tools/<name>
    let bin_dir = dakun_bin_dir();
    for en in &exe_names {
        let p = bin_dir.join(en);
        if p.is_file() {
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
    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if cfg!(target_os = "windows") { ';' } else { ':' };
        for dir in path_var.split(sep) {
            if dir.is_empty() {
                continue;
            }
            // Skip Windows Store App Execution Alias stubs
            #[cfg(target_os = "windows")]
            if dir.to_ascii_lowercase().contains("windowsapps") && matches!(name, "python" | "python3") {
                continue;
            }
            for en in &exe_names {
                let candidate = Path::new(dir).join(en);
                if candidate.is_file() {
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
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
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
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(fname)) {
                    return Some(p);
                }
            }
        } else if p.is_dir() {
            if let Some(found) = find_exe_recursive(&p, names, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn cmd_list(args: &Args) -> Result<(), String> {
    let mut rows = Vec::new();
    for &t in MANAGED_TOOLS {
        let resolved = resolve_tool(t);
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
    match resolve_tool(name) {
        Some(p) => {
            if args.has("raw") {
                println!("{p}");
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
        println!("{}", p.to_string_lossy());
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
        ("adb", "linux", _) => Some("https://dl.google.com/android/repository/platform-tools-latest-linux.zip"),
        ("jadx", _, _) => Some("https://github.com/skylot/jadx/releases/download/v1.5.1/jadx-1.5.1.zip"),
        ("innoextract", "windows", _) => Some("https://github.com/dscharrer/innoextract/releases/download/1.9/innoextract-1.9-windows.zip"),
        ("ffmpeg" | "ffprobe", "windows", _) => Some("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"),
        ("rg", "macos", "aarch64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-aarch64-apple-darwin.tar.gz"),
        ("rg", "macos", "x86_64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-apple-darwin.tar.gz"),
        ("rg", "windows", "x86_64") => Some("https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip"),
        _ => None,
    };

    if let Some(dl_url) = url {
        let dest = dakun_tools_dir().join(tool);
        std::fs::create_dir_all(&dest).map_err(|e| format!("cannot create cache dir: {e}"))?;
        let resp = net::http_request("GET", dl_url, &[], None, 120, true)?;
        if resp.status < 200 || resp.status >= 400 {
            return Err(format!("download failed ({}) from {dl_url}", resp.status));
        }
        if dl_url.ends_with(".zip") {
            binutil::zip_extract_all(&resp.body, &dest)?;
        } else if dl_url.ends_with(".tar.gz") {
            let tar = binutil::gunzip(&resp.body)?;
            binutil::tar_extract_or_list(&tar, Some(&dest))?;
        }
        // Ensure executable bit on Unix
        #[cfg(unix)]
        if let Some(found) = resolve_tool(tool) {
            let _ = run_cmd_capture("chmod", &["+x", &found]);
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

    // Fallback to OS package manager (Homebrew on macOS, WinGet on Windows)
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
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err(format!("no portable recipe configured for '{tool}' on {os}/{arch}"))
}

pub fn cmd_doctor(args: &Args) -> Result<(), String> {
    let mut available = Vec::new();
    let mut missing = Vec::new();
    for &t in MANAGED_TOOLS {
        if let Some(p) = resolve_tool(t) {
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
        if let Ok(path_var) = std::env::var("PATH") {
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
