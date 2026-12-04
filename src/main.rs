//! dakun: Ultra-small, ultra-fast cross-platform utility CLI built for AI agents.

mod binutil;
mod cli;
mod crypto;
mod data;
mod device;
mod envmgr;
mod img;
mod json;
mod media;
mod net;
mod screen;
mod sys;
mod vcs;

use cli::{Args, print_json};
use json::Value;

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || matches!(raw[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return;
    }
    if matches!(raw[0].as_str(), "-V" | "--version" | "version") {
        println!("dakun {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let domain = raw[0].as_str();
    let result = match domain {
        "list" | "schema" => {
            let args = Args::parse(&raw[1..]);
            cmd_schema(&args)
        }
        "doctor" => {
            let args = Args::parse(&raw[1..]);
            envmgr::cmd_doctor(&args)
        }
        "img" => dispatch_domain(&raw[1..], img::dispatch),
        "media" => dispatch_domain(&raw[1..], media::dispatch),
        "screen" => dispatch_domain(&raw[1..], screen::dispatch),
        "data" => dispatch_domain(&raw[1..], data::dispatch),
        "sys" => dispatch_domain(&raw[1..], sys::dispatch),
        "net" => dispatch_domain(&raw[1..], net::dispatch),
        "bin" => dispatch_domain(&raw[1..], binutil::dispatch),
        "env" => dispatch_domain(&raw[1..], envmgr::dispatch),
        "device" => dispatch_domain(&raw[1..], device::dispatch),
        "git" => dispatch_domain(&raw[1..], vcs::dispatch),
        other => Err(format!(
            "unknown domain '{other}' (run 'dakun list' or 'dakun --help')"
        )),
    };

    if let Err(msg) = result {
        let err = Value::obj(vec![
            ("ok", Value::Bool(false)),
            ("error", Value::str_val(msg)),
        ]);
        eprintln!("{}", err.to_compact_string());
        std::process::exit(1);
    }
}

fn dispatch_domain(rest: &[String], handler: fn(&str, &Args) -> Result<(), String>) -> Result<(), String> {
    let sub = rest.first().map(|s| s.as_str()).unwrap_or("help");
    let args = if rest.len() > 1 {
        Args::parse(&rest[1..])
    } else {
        Args::parse(&[])
    };
    handler(sub, &args)
}

fn print_help() {
    println!(
        "dakun {} - ultra-fast agent utility CLI (JSON-first, cross-platform)

DOMAINS:
  img      Visual QA: info, resize, convert, crop, diff, blank, grid, annotate, pixel
  media    Media QA: probe, frames, fixture, analyze, trim, transcode, gif
  screen   Desktop: displays, windows, focus, move, capture, record, clip
  data     Data & UTF-8: json, diff, convert, sqlite, utf8, calc, encode
  sys      System: ports, free-port, ps, kill, info, settings, doctor
  net      Network: fetch, probe, extract, serve, echo, ftp, wait, cdp
  bin      Archives & Forensics: list, unpack, pack, info, strings, hash, sign
  env      Tool Cache: list, which, ensure, path, doctor
  device   Mobile & VMs: list, apk, adb-screen, adb-logs, vm
  git      VCS Helpers: summary, release-download

DISCOVERY:
  dakun list [domain]    Compact machine-readable JSON catalog for agents
  dakun <domain> help    Show commands and flags for one domain",
        env!("CARGO_PKG_VERSION")
    );
}

fn cmd_schema(args: &Args) -> Result<(), String> {
    let filter = args.pos(0);
    let domains = vec![
        ("img", "Visual QA & Image Toolkit", vec!["info", "resize", "convert", "crop", "diff", "blank", "grid", "annotate", "pixel"]),
        ("media", "Media Probing, Frames & Test Fixtures", vec!["probe", "frames", "fixture", "analyze", "trim", "transcode", "gif"]),
        ("screen", "Screen Capture, Recording, Windows & Clipboard", vec!["displays", "windows", "focus", "move", "capture", "record", "clip"]),
        ("data", "JSON/YAML/TOML/CSV/Plist, SQLite, UTF-8 & Math", vec!["json", "diff", "convert", "sqlite", "utf8", "calc", "encode"]),
        ("sys", "Processes, Ports, Hardware & OS Diagnostics", vec!["ports", "free-port", "ps", "kill", "info", "settings", "doctor"]),
        ("net", "HTTP Probing, HTML Extract, Local HTTP/FTP/Echo Servers & CDP", vec!["fetch", "probe", "extract", "serve", "echo", "ftp", "wait", "cdp"]),
        ("bin", "Universal Archives (ZIP/TAR/ASAR/APK/7z/Inno) & Binary Forensics", vec!["list", "unpack", "pack", "info", "strings", "hash", "sign"]),
        ("env", "Portable Tool Cache (~/.dakun/tools) & Doctor", vec!["list", "which", "ensure", "path", "doctor"]),
        ("device", "Android ADB, iOS Simulators, VMs & APK Audit", vec!["list", "apk", "adb-screen", "adb-logs", "vm"]),
        ("git", "Git Repo Snapshot & Verified Release Download", vec!["summary", "release-download"]),
    ];

    let entries: Vec<Value> = domains
        .into_iter()
        .filter(|(id, _, _)| filter.is_none_or(|f| f == *id))
        .map(|(id, desc, cmds)| {
            Value::obj(vec![
                ("domain", Value::str_val(id)),
                ("description", Value::str_val(desc)),
                ("commands", Value::Array(cmds.into_iter().map(Value::str_val).collect())),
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
