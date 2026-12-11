//! dakun: Ultra-small, ultra-fast cross-platform utility CLI built for AI agents.

#![cfg_attr(all(any(unix, windows), not(test)), no_main)]
#![cfg_attr(test, allow(dead_code, unused_imports))]

mod binutil;
mod cli;
mod crypto;
mod data;
#[cfg(target_os = "macos")]
mod dylib;
#[cfg(target_os = "windows")]
mod winapi;
#[cfg(target_os = "linux")]
mod linux_dylib;
#[cfg(target_os = "linux")]
mod linux_img;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod vp8l;
mod envmgr;
mod img;
mod json;
mod media;
mod net;
mod ops;
mod screen;
mod script;
mod sys;

use cli::{Args, print_json, write_stderr_line, write_stdout_bytes};
use json::Value;

const VERSION_LINE: &[u8] = concat!("dakun ", env!("CARGO_PKG_VERSION"), "\n").as_bytes();

const HELP_TEXT: &[u8] = concat!(
    "dakun ",
    env!("CARGO_PKG_VERSION"),
    " - ultra-fast agent utility CLI (JSON-first, cross-platform)

TOP-LEVEL POWER TOOLS:
  bench    Benchmark any command (warmup + N runs -> min/p50/p95/p99/mean/stddev ms)
  run      Managed server start-wait-test-teardown or hard-timeout command runner
  log      Extract & deduplicate errors/panics from noisy build/test/server logs

DOMAINS:
  img      Visual QA: info, resize, crop, diff, blank, grid, annotate, raster
  media    Media QA: probe, frames, fixture, analyze, trim, transcode
  screen   Desktop: displays, windows, focus, move, capture, record
  data     Data & UTF-8: json, diff, convert, sqlite, utf8, calc
  sys      System: ports, free-port, ps, kill, du, info, settings, doctor
  net      Network: fetch, probe, extract, serve, wait, cdp
  bin      Archives & Forensics: list, unpack, pack, info, strings, hash, sign
  env      Tool Cache & Config: list, which, ensure, dotenv, path, doctor
  script   Saved Scripts: save, run, list, show, rm

DISCOVERY:
  dakun list [domain]    Compact machine-readable JSON catalog for agents
  dakun <domain> help    Show commands and flags for one domain\n"
)
.as_bytes();

const LIST_COMPACT: &[u8] = concat!(
    r#"{"name":"dakun","version":""#,
    env!("CARGO_PKG_VERSION"),
    r#"","domains":[{"domain":"bench","description":"Built-in Command Benchmarker (min/p50/p95/p99/mean/stddev)","commands":["bench"]},{"domain":"run","description":"Managed Start-Wait-Test-Teardown & Hard Timeout Runner","commands":["run"]},{"domain":"log","description":"Smart Log Error Extractor & Deduplicator","commands":["log"]},{"domain":"img","description":"Visual QA & Image Toolkit (+ SVG/Icon Rasterizer)","commands":["info","resize","crop","diff","blank","grid","annotate","raster"]},{"domain":"media","description":"Media Probing, Frames & Test Fixtures","commands":["probe","frames","fixture","analyze","trim","transcode"]},{"domain":"screen","description":"Desktop Displays, Windows, Capture & Recording","commands":["displays","windows","focus","move","capture","record"]},{"domain":"data","description":"JSON/YAML/TOML/CSV/Plist, SQLite, UTF-8 & Math","commands":["json","diff","convert","sqlite","utf8","calc"]},{"domain":"sys","description":"Processes, Ports, Disk Usage, Hardware & OS Diagnostics","commands":["ports","free-port","ps","kill","du","info","settings","doctor"]},{"domain":"net","description":"HTTP Probing, HTML Extract, Range Server, Port Wait & CDP","commands":["fetch","probe","extract","serve","wait","cdp"]},{"domain":"bin","description":"Archives (ZIP/TAR/ASAR/APK/7z) & Binary Forensics","commands":["list","unpack","pack","info","strings","hash","sign"]},{"domain":"env","description":"Portable Tool Cache (~/.dakun/tools), Dotenv Audit & Doctor","commands":["list","which","ensure","dotenv","path","doctor"]},{"domain":"script","description":"Saved Reusable Scripts (~/.dakun/scripts & ./.dakun/scripts)","commands":["save","run","list","show","rm"]}]}"#,
    "\n"
)
.as_bytes();

#[cfg(all(unix, not(test)))]
/// C entry point.
///
/// # Safety
///
/// Called once by the C runtime with a valid `argv` of `argc` NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: i32, argv: *const *const std::ffi::c_char) -> i32 {
    if argc <= 1 {
        write_stdout_bytes(HELP_TEXT);
        return 0;
    }
    let first = unsafe { std::ffi::CStr::from_ptr(*argv.add(1)) }.to_bytes();
    match first {
        b"-h" | b"--help" | b"help" => {
            write_stdout_bytes(HELP_TEXT);
            return 0;
        }
        b"-V" | b"--version" | b"version" => {
            write_stdout_bytes(VERSION_LINE);
            return 0;
        }
        b"list" | b"schema" if argc == 3 => {
            let second = unsafe { std::ffi::CStr::from_ptr(*argv.add(2)) }.to_bytes();
            if second == b"--minify" {
                write_stdout_bytes(LIST_COMPACT);
                return 0;
            }
        }
        _ => {}
    }

    let mut raw = Vec::with_capacity((argc - 1) as usize);
    for i in 1..argc as usize {
        let cs = unsafe { std::ffi::CStr::from_ptr(*argv.add(i)) };
        raw.push(cs.to_string_lossy().into_owned());
    }
    run_app(&raw)
}

#[cfg(all(windows, dakun_no_crt))]
#[used]
#[unsafe(no_mangle)]
static _fltused: i32 = 0;

#[cfg(all(windows, dakun_no_crt))]
#[unsafe(no_mangle)]
pub extern "system" fn dakun_entry() -> ! {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ExitProcess(code: u32) -> !;
    }
    let code = main();
    unsafe { ExitProcess(code as u32) }
}

#[cfg(all(windows, not(test)))]
#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    let raw = winapi::cmdline_args();
    if raw.is_empty() || matches!(raw[0].as_str(), "-h" | "--help" | "help") {
        write_stdout_bytes(HELP_TEXT);
        return 0;
    }
    if matches!(raw[0].as_str(), "-V" | "--version" | "version") {
        write_stdout_bytes(VERSION_LINE);
        return 0;
    }
    if matches!(raw[0].as_str(), "list" | "schema") && raw.len() == 2 && raw[1] == "--minify" {
        write_stdout_bytes(LIST_COMPACT);
        return 0;
    }
    run_app(&raw)
}

#[cfg(not(any(unix, windows)))]
fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || matches!(raw[0].as_str(), "-h" | "--help" | "help") {
        write_stdout_bytes(HELP_TEXT);
        return;
    }
    if matches!(raw[0].as_str(), "-V" | "--version" | "version") {
        write_stdout_bytes(VERSION_LINE);
        return;
    }
    let code = run_app(&raw);
    if code != 0 {
        std::process::exit(code);
    }
}

fn run_app(raw: &[String]) -> i32 {
    let domain = raw[0].as_str();
    let result = match domain {
        "list" | "schema" => cmd_schema(&Args::parse(&raw[1..])),
        "doctor" => envmgr::cmd_doctor(&Args::parse(&raw[1..])),
        "bench" => ops::cmd_bench(&raw[1..]),
        "run" => ops::cmd_run(&raw[1..]),
        "log" => ops::cmd_log(&Args::parse(&raw[1..])),
        "img" => dispatch_domain(&raw[1..], img::dispatch),
        "media" => dispatch_domain(&raw[1..], media::dispatch),
        "screen" => dispatch_domain(&raw[1..], screen::dispatch),
        "data" => dispatch_domain(&raw[1..], data::dispatch),
        "sys" => dispatch_domain(&raw[1..], sys::dispatch),
        "net" => dispatch_domain(&raw[1..], net::dispatch),
        "bin" => dispatch_domain(&raw[1..], binutil::dispatch),
        "env" => dispatch_domain(&raw[1..], envmgr::dispatch),
        "script" => dispatch_domain(&raw[1..], script::dispatch),
        other => Err(format!(
            "unknown domain '{other}' (run 'dakun list' or 'dakun --help')"
        )),
    };

    if let Err(msg) = result {
        if msg.is_empty() {
            return 1; // the command already printed its own `"ok": false` result
        }
        let err = Value::obj(vec![
            ("ok", Value::Bool(false)),
            ("error", Value::str_val(msg)),
        ]);
        write_stderr_line(&err.to_compact_string());
        return 1;
    }
    0
}

fn dispatch_domain(
    rest: &[String],
    handler: fn(&str, &Args) -> Result<(), String>,
) -> Result<(), String> {
    let sub = rest.first().map(|s| s.as_str()).unwrap_or("help");
    let args = if rest.len() > 1 {
        Args::parse(&rest[1..])
    } else {
        Args::parse(&[])
    };
    if args.has("help") && !matches!(sub, "help" | "--help" | "-h") {
        cli::set_help_for(sub);
        return handler("help", &args);
    }
    handler(sub, &args)
}

fn cmd_schema(args: &Args) -> Result<(), String> {
    let filter = args.pos(0);
    let domains: &[(&str, &str, &[&str])] = &[
        ("bench", "Built-in Command Benchmarker (min/p50/p95/p99/mean/stddev)", &["bench"]),
        ("run", "Managed Start-Wait-Test-Teardown & Hard Timeout Runner", &["run"]),
        ("log", "Smart Log Error Extractor & Deduplicator", &["log"]),
        ("img", "Visual QA & Image Toolkit (+ SVG/Icon Rasterizer)", &["info", "resize", "crop", "diff", "blank", "grid", "annotate", "raster"]),
        ("media", "Media Probing, Frames & Test Fixtures", &["probe", "frames", "fixture", "analyze", "trim", "transcode"]),
        ("screen", "Desktop Displays, Windows, Capture & Recording", &["displays", "windows", "focus", "move", "capture", "record"]),
        ("data", "JSON/YAML/TOML/CSV/Plist, SQLite, UTF-8 & Math", &["json", "diff", "convert", "sqlite", "utf8", "calc"]),
        ("sys", "Processes, Ports, Disk Usage, Hardware & OS Diagnostics", &["ports", "free-port", "ps", "kill", "du", "info", "settings", "doctor"]),
        ("net", "HTTP Probing, HTML Extract, Range Server, Port Wait & CDP", &["fetch", "probe", "extract", "serve", "wait", "cdp"]),
        ("bin", "Archives (ZIP/TAR/ASAR/APK/7z) & Binary Forensics", &["list", "unpack", "pack", "info", "strings", "hash", "sign"]),
        ("env", "Portable Tool Cache (~/.dakun/tools), Dotenv Audit & Doctor", &["list", "which", "ensure", "dotenv", "path", "doctor"]),
        ("script", "Saved Reusable Scripts (~/.dakun/scripts & ./.dakun/scripts)", &["save", "run", "list", "show", "rm"]),
    ];

    let entries: Vec<Value> = domains
        .iter()
        .filter(|(id, _, _)| filter.is_none_or(|f| f == *id))
        .map(|(id, desc, cmds)| {
            Value::obj(vec![
                ("domain", Value::str_val(*id)),
                ("description", Value::str_val(*desc)),
                (
                    "commands",
                    Value::Array(cmds.iter().map(|c| Value::str_val(*c)).collect()),
                ),
            ])
        })
        .collect();

    print_json(
        &Value::obj(vec![
            ("name", Value::str_val("dakun")),
            ("version", Value::str_val(env!("CARGO_PKG_VERSION"))),
            ("domains", Value::Array(entries)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}
