//! Domain 9: Unified Mobile, TV & VM Bridges (Android ADB, iOS Simulators, VirtualBox, Tart, Docker, APK inspect).

use crate::binutil;
use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::json::{self, Value};

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "list" => cmd_list(args),
        "apk" => cmd_apk(args),
        "adb-screen" => cmd_adb_screen(args),
        "adb-logs" => cmd_adb_logs(args),
        "vm" => cmd_vm(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun device <subcommand>
  list                         Unified JSON inventory of Android ADB devices, iOS Simulators, VirtualBox/Tart VMs, and Docker containers
  apk <app.apk>                Pure-Rust APK structure audit (DEX files, native ABIs, libs, assets, permissions hint)
  adb-screen -o <out.png>      Capture PNG screenshot from connected ADB device (--serial ID)
  adb-logs [--limit 200]       Dump recent Android logcat lines (--serial ID --match filter)
  vm <list|info|snap> [name]   Inspect VirtualBox / Tart VMs and snapshots"
            );
            Ok(())
        }
        other => Err(format!("unknown device subcommand '{other}' (try 'dakun device help')")),
    }
}

fn cmd_list(args: &Args) -> Result<(), String> {
    // Android ADB devices
    let mut adb_devices = Vec::new();
    if let Some(adb) = resolve_tool("adb") {
        if let Ok((0, out, _)) = run_cmd_capture(&adb, &["devices", "-l"]) {
            for line in out.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 2 {
                    adb_devices.push(Value::obj(vec![
                        ("serial", Value::str_val(parts[0])),
                        ("state", Value::str_val(parts[1])),
                        ("details", Value::str_val(parts[2..].join(" "))),
                    ]));
                }
            }
        }
    }

    // iOS Simulators (macOS only)
    let mut ios_sims = Vec::new();
    #[cfg(target_os = "macos")]
    if let Ok((0, out, _)) = run_cmd_capture("xcrun", &["simctl", "list", "devices", "available", "-j"]) {
        if let Ok(parsed) = json::parse(&out) {
            if let Some(devs) = parsed.get("devices").and_then(|v| v.as_object()) {
                for (runtime, arr) in devs {
                    if let Some(list) = arr.as_array() {
                        for d in list {
                            let state = d.get("state").and_then(|v| v.as_str()).unwrap_or("");
                            if state == "Booted" || args.has("all") {
                                ios_sims.push(Value::obj(vec![
                                    ("udid", d.get("udid").cloned().unwrap_or(Value::Null)),
                                    ("name", d.get("name").cloned().unwrap_or(Value::Null)),
                                    ("state", Value::str_val(state)),
                                    ("runtime", Value::str_val(runtime)),
                                ]));
                            }
                        }
                    }
                }
            }
        }
    }

    // Local VMs (VirtualBox + Tart)
    let mut vms = Vec::new();
    if let Some(vb) = resolve_tool("VBoxManage") {
        if let Ok((0, out, _)) = run_cmd_capture(&vb, &["list", "vms"]) {
            for l in out.lines() {
                if !l.trim().is_empty() {
                    vms.push(Value::obj(vec![
                        ("provider", Value::str_val("virtualbox")),
                        ("entry", Value::str_val(l.trim())),
                    ]));
                }
            }
        }
    }
    if let Some(tart) = resolve_tool("tart") {
        if let Ok((0, out, _)) = run_cmd_capture(&tart, &["list"]) {
            for l in out.lines().skip(1) {
                if !l.trim().is_empty() {
                    vms.push(Value::obj(vec![
                        ("provider", Value::str_val("tart")),
                        ("entry", Value::str_val(l.trim())),
                    ]));
                }
            }
        }
    }

    // Running Docker containers
    let mut containers = Vec::new();
    if let Some(docker) = resolve_tool("docker") {
        if let Ok((0, out, _)) = run_cmd_capture(&docker, &["ps", "--format", "{{.ID}}\t{{.Image}}\t{{.Status}}\t{{.Names}}"]) {
            for l in out.lines() {
                let p: Vec<&str> = l.split('\t').collect();
                if p.len() >= 4 {
                    containers.push(Value::obj(vec![
                        ("id", Value::str_val(p[0])),
                        ("image", Value::str_val(p[1])),
                        ("status", Value::str_val(p[2])),
                        ("name", Value::str_val(p[3])),
                    ]));
                }
            }
        }
    }

    print_json(
        &Value::obj(vec![
            ("android_adb", Value::Array(adb_devices)),
            ("ios_simulators", Value::Array(ios_sims)),
            ("vms", Value::Array(vms)),
            ("docker_containers", Value::Array(containers)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_apk(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "app.apk")?;
    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;
    let entries = binutil::zip_list_entries(&data)?;

    let mut dex_files = Vec::new();
    let mut abis = Vec::new();
    let mut native_libs = Vec::new();
    let mut has_manifest = false;
    let mut total_uncomp = 0u64;

    for e in &entries {
        total_uncomp += e.uncompressed_size as u64;
        if e.name == "AndroidManifest.xml" {
            has_manifest = true;
        } else if e.name.ends_with(".dex") {
            dex_files.push(Value::obj(vec![
                ("name", Value::str_val(&e.name)),
                ("size", Value::uint(e.uncompressed_size as u64)),
            ]));
        } else if let Some(rest) = e.name.strip_prefix("lib/") {
            if let Some((abi, lib)) = rest.split_once('/') {
                if !abis.iter().any(|v: &Value| v.as_str() == Some(abi)) {
                    abis.push(Value::str_val(abi));
                }
                if native_libs.len() < 80 {
                    native_libs.push(Value::str_val(format!("{abi}/{lib}")));
                }
            }
        }
    }

    print_json(
        &Value::obj(vec![
            ("path", Value::str_val(path)),
            ("apk_size_bytes", Value::uint(data.len() as u64)),
            ("uncompressed_bytes", Value::uint(total_uncomp)),
            ("entry_count", Value::uint(entries.len() as u64)),
            ("has_android_manifest", Value::Bool(has_manifest)),
            ("dex_files", Value::Array(dex_files)),
            ("native_abis", Value::Array(abis)),
            ("native_libs", Value::Array(native_libs)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_adb_screen(args: &Args) -> Result<(), String> {
    let out_path = args.opt("out").ok_or_else(|| "missing --out <screen.png>".to_string())?;
    let adb = resolve_tool("adb").ok_or_else(|| "adb not found (run 'dakun env ensure adb')".to_string())?;
    let mut cmd = std::process::Command::new(&adb);
    if let Some(s) = args.opt("serial") {
        cmd.args(["-s", s]);
    }
    let out = cmd
        .args(["exec-out", "screencap", "-p"])
        .output()
        .map_err(|e| format!("adb screencap failed: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!("adb screencap failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    std::fs::write(out_path, &out.stdout).map_err(|e| format!("write failed: {e}"))?;
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("size_bytes", Value::uint(out.stdout.len() as u64)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_adb_logs(args: &Args) -> Result<(), String> {
    let adb = resolve_tool("adb").ok_or_else(|| "adb not found (run 'dakun env ensure adb')".to_string())?;
    let limit = args.opt_usize("limit", 120)?;
    let filter = args.opt("match").map(|s| s.to_ascii_lowercase());
    let mut cmd_args = Vec::new();
    if let Some(s) = args.opt("serial") {
        cmd_args.push("-s");
        cmd_args.push(s);
    }
    let lim_s = limit.to_string();
    cmd_args.extend(["logcat", "-d", "-t", &lim_s]);
    let (code, stdout, stderr) = run_cmd_capture(&adb, &cmd_args)?;
    if code != 0 {
        return Err(format!("adb logcat failed: {}", stderr.trim()));
    }
    let lines: Vec<Value> = stdout
        .lines()
        .filter(|l| {
            if let Some(ref f) = filter {
                l.to_ascii_lowercase().contains(f)
            } else {
                true
            }
        })
        .map(Value::str_val)
        .collect();
    print_json(
        &Value::obj(vec![
            ("count", Value::uint(lines.len() as u64)),
            ("lines", Value::Array(lines)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_vm(args: &Args) -> Result<(), String> {
    let op = args.pos(0).unwrap_or("list");
    if op == "list" {
        return cmd_list(args);
    }
    let name = args.req_pos(1, "vm_name")?;
    if let Some(vb) = resolve_tool("VBoxManage") {
        let sub_args: Vec<&str> = match op {
            "info" => vec!["showvminfo", name, "--machinereadable"],
            "snap" | "snapshots" => vec!["snapshot", name, "list", "--machinereadable"],
            other => return Err(format!("unknown vm op '{other}' (use list, info, snapshots)")),
        };
        let (code, stdout, stderr) = run_cmd_capture(&vb, &sub_args)?;
        if code != 0 {
            return Err(format!("VBoxManage failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("provider", Value::str_val("virtualbox")),
                ("vm", Value::str_val(name)),
                ("output", Value::str_val(stdout.trim())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    Err("VBoxManage not found on this machine".to_string())
}
