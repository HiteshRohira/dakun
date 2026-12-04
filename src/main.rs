//! dakun: Ultra-small, ultra-fast cross-platform utility CLI built for AI agents.

mod binutil;
mod cli;
mod crypto;
mod data;
mod envmgr;
mod img;
mod json;
mod media;
mod net;
mod ops;
mod screen;
mod sys;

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

DISCOVERY:
  dakun list [domain]    Compact machine-readable JSON catalog for agents
  dakun <domain> help    Show commands and flags for one domain",
        env!("CARGO_PKG_VERSION")
    );
}

fn cmd_schema(args: &Args) -> Result<(), String> {
    let filter = args.pos(0);
    let domains = vec![
        ("bench", "Built-in Command Benchmarker (min/p50/p95/p99/mean/stddev)", vec!["bench"]),
        ("run", "Managed Start-Wait-Test-Teardown & Hard Timeout Runner", vec!["run"]),
        ("log", "Smart Log Error Extractor & Deduplicator", vec!["log"]),
        ("img", "Visual QA & Image Toolkit (+ SVG/Icon Rasterizer)", vec!["info", "resize", "crop", "diff", "blank", "grid", "annotate", "raster"]),
        ("media", "Media Probing, Frames & Test Fixtures", vec!["probe", "frames", "fixture", "analyze", "trim", "transcode"]),
        ("screen", "Desktop Displays, Windows, Capture & Recording", vec!["displays", "windows", "focus", "move", "capture", "record"]),
        ("data", "JSON/YAML/TOML/CSV/Plist, SQLite, UTF-8 & Math", vec!["json", "diff", "convert", "sqlite", "utf8", "calc"]),
        ("sys", "Processes, Ports, Disk Usage, Hardware & OS Diagnostics", vec!["ports", "free-port", "ps", "kill", "du", "info", "settings", "doctor"]),
        ("net", "HTTP Probing, HTML Extract, Range Server, Port Wait & CDP", vec!["fetch", "probe", "extract", "serve", "wait", "cdp"]),
        ("bin", "Archives (ZIP/TAR/ASAR/APK/7z) & Binary Forensics", vec!["list", "unpack", "pack", "info", "strings", "hash", "sign"]),
        ("env", "Portable Tool Cache (~/.dakun/tools), Dotenv Audit & Doctor", vec!["list", "which", "ensure", "dotenv", "path", "doctor"]),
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
