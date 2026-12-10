//! Domain 5: Cross-Platform Processes, Ports, System Hardware Info, OS Settings & Doctor.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr;
use crate::json::Value;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "ports" => cmd_ports(args),
        "free-port" => cmd_free_port(args),
        "ps" => cmd_ps(args),
        "kill" => cmd_kill(args),
        "du" => cmd_du(args),
        "info" => cmd_info(args),
        "settings" => cmd_settings(args),
        "doctor" => envmgr::cmd_doctor(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun sys <subcommand>
  ports [--port N]             List listening TCP/UDP ports with PID and process name
  free-port                    Find and print an available ephemeral localhost TCP port
  ps [--match name] [--args] [--full] [--limit 100]
                               Processes with PID, PPID, memory, CPU, command line. --match compares the
                               process name; --args also searches command lines; --full disables the 160-char cut
  kill <pid|:port|name>        Cleanly terminate process(es) by PID, port, or name (--force)
  du [dir] [--top 20]          Fast cross-OS disk & build-artifact size breakdown as JSON
  info                         Hardware, OS, CPU, memory, and host summary as JSON
  settings <domain> [key]      Read macOS defaults/plist or Windows Registry key
  doctor                       Check PATH, runtimes, Windows policy traps, and managed tools",
            );
            Ok(())
        }
        other => Err(format!("unknown sys subcommand '{other}' (try 'dakun sys help')")),
    }
}

fn cmd_free_port(args: &Args) -> Result<(), String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to bind ephemeral port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?
        .port();
    if args.has("raw") {
        crate::cli::write_stdout_line(&port.to_string());
    } else {
        print_json(&Value::obj(vec![("port", Value::uint(port as u64))]), !args.has("minify"));
    }
    Ok(())
}

pub fn list_ports(filter_port: Option<u16>) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    #[cfg(target_os = "linux")]
    {
        rows = linux_listeners(filter_port);
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let (code, stdout, _) = run_cmd_capture("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])?;
        if code == 0 || !stdout.is_empty() {
            let mut cur_pid = 0u64;
            let mut cur_cmd = String::new();
            for line in stdout.lines() {
                if let Some(p) = line.strip_prefix('p') {
                    cur_pid = p.parse().unwrap_or(0);
                } else if let Some(c) = line.strip_prefix('c') {
                    cur_cmd = c.to_string();
                } else if let Some(addr) = line.strip_prefix('n') {
                    let port = addr
                        .rsplit(':')
                        .next()
                        .and_then(|s| s.parse::<u16>().ok());
                    if let (Some(fp), Some(p)) = (filter_port, port) {
                        if fp != p {
                            continue;
                        }
                    } else if filter_port.is_some() && port.is_none() {
                        continue;
                    }
                    rows.push(Value::obj(vec![
                        ("pid", Value::uint(cur_pid)),
                        ("process", Value::str_val(&cur_cmd)),
                        ("address", Value::str_val(addr)),
                        ("port", port.map(|p| Value::uint(p as u64)).unwrap_or(Value::Null)),
                    ]));
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (_, stdout, _) = run_cmd_capture("netstat", &["-ano", "-p", "TCP"])?;
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 5 && parts[3].eq_ignore_ascii_case("LISTENING") {
                let addr = parts[1];
                let port = addr.rsplit(':').next().and_then(|s| s.parse::<u16>().ok());
                let pid = parts[4].parse::<u64>().unwrap_or(0);
                if let (Some(fp), Some(p)) = (filter_port, port) {
                    if fp != p {
                        continue;
                    }
                } else if filter_port.is_some() {
                    continue;
                }
                rows.push(Value::obj(vec![
                    ("pid", Value::uint(pid)),
                    ("address", Value::str_val(addr)),
                    ("port", port.map(|p| Value::uint(p as u64)).unwrap_or(Value::Null)),
                ]));
            }
        }
    }
    Ok(rows)
}

/// Linux: read listening TCP sockets straight from /proc (no lsof/ss needed, works in minimal containers).
#[cfg(target_os = "linux")]
fn linux_listeners(filter_port: Option<u16>) -> Vec<Value> {
    use std::collections::HashMap;
    // inode -> (address, port)
    let mut socks: Vec<(u64, String, u16)> = Vec::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[3] != "0A" {
                continue; // 0A = TCP_LISTEN
            }
            let Some((ip_hex, port_hex)) = f[1].split_once(':') else { continue };
            let Ok(port) = u16::from_str_radix(port_hex, 16) else { continue };
            if filter_port.is_some_and(|fp| fp != port) {
                continue;
            }
            let Ok(inode) = f[9].parse::<u64>() else { continue };
            let mut bytes = Vec::with_capacity(16);
            for w in 0..ip_hex.len() / 8 {
                let Ok(word) = u32::from_str_radix(&ip_hex[w * 8..w * 8 + 8], 16) else { continue };
                bytes.extend_from_slice(&word.to_le_bytes()); // kernel prints host-order words
            }
            let host = if !v6 && bytes.len() == 4 {
                let ip = std::net::Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
                if ip.is_unspecified() { "*".to_string() } else { ip.to_string() }
            } else if v6 && bytes.len() == 16 {
                let arr: [u8; 16] = bytes.try_into().unwrap_or([0; 16]);
                let ip = std::net::Ipv6Addr::from(arr);
                if ip.is_unspecified() { "*".to_string() } else { format!("[{ip}]") }
            } else {
                continue;
            };
            if !socks.iter().any(|(i, ..)| *i == inode) {
                socks.push((inode, format!("{host}:{port}"), port));
            }
        }
    }
    let mut owners: HashMap<u64, (u64, String)> = HashMap::new();
    if !socks.is_empty() {
        if let Ok(procs) = std::fs::read_dir("/proc") {
            for e in procs.flatten() {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<u64>() else { continue };
                let Ok(fds) = std::fs::read_dir(e.path().join("fd")) else { continue };
                for fd in fds.flatten() {
                    let Ok(target) = std::fs::read_link(fd.path()) else { continue };
                    let t = target.to_string_lossy();
                    let Some(ino) = t.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']')) else { continue };
                    let Ok(ino) = ino.parse::<u64>() else { continue };
                    if socks.iter().any(|(i, ..)| *i == ino) && !owners.contains_key(&ino) {
                        let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
                        owners.insert(ino, (pid, comm.trim().to_string()));
                    }
                }
            }
        }
    }
    socks
        .into_iter()
        .map(|(ino, addr, port)| {
            // pid/process are null when the socket belongs to another user's process we cannot inspect.
            let owner = owners.get(&ino);
            Value::obj(vec![
                ("pid", owner.map(|o| Value::uint(o.0)).unwrap_or(Value::Null)),
                ("process", owner.map(|o| Value::str_val(&o.1)).unwrap_or(Value::Null)),
                ("address", Value::str_val(&addr)),
                ("port", Value::uint(port as u64)),
            ])
        })
        .collect()
}

fn cmd_ports(args: &Args) -> Result<(), String> {
    let filter_port = match args.opt("port").or_else(|| args.pos(0)) {
        Some(s) => Some(
            s.trim_start_matches(':')
                .parse::<u16>()
                .map_err(|_| format!("invalid port '{s}'"))?,
        ),
        None => None,
    };
    let rows = list_ports(filter_port)?;
    print_json(
        &Value::obj(vec![
            ("count", Value::uint(rows.len() as u64)),
            ("listeners", Value::Array(rows)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_ps(args: &Args) -> Result<(), String> {
    let filter = args
        .opt("match")
        .or_else(|| args.pos(0))
        .map(|s| s.to_ascii_lowercase());
    let limit = args.opt_usize("limit", 100)?;
    // --match compares the process name; --args also searches full command lines.
    let in_args = args.has("args");
    let full = args.has("full");
    let me = crate::cli::get_pid() as u64;
    let mut procs = Vec::new();
    #[cfg(target_os = "windows")]
    let _ = (me, full);

    #[cfg(not(target_os = "windows"))]
    {
        #[cfg(target_os = "linux")]
        let rows = linux_procs();
        #[cfg(not(target_os = "linux"))]
        let rows: Vec<ProcRow> = {
            let (_, stdout, _) = run_cmd_capture("ps", &["-axo", "pid=,ppid=,rss=,%cpu=,comm=,args="])?;
            stdout
                .lines()
                .filter_map(|line| {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() < 5 {
                        return None;
                    }
                    Some(ProcRow {
                        pid: parts[0].parse().unwrap_or(0),
                        ppid: parts[1].parse().unwrap_or(0),
                        rss_kb: parts[2].parse().unwrap_or(0),
                        cpu: parts[3].parse().unwrap_or(0.0),
                        name: parts[4].rsplit('/').next().unwrap_or(parts[4]).to_string(),
                        cmd: parts[5..].join(" "),
                    })
                })
                .collect()
        };
        for row in rows {
            let ProcRow { pid, ppid, rss_kb, cpu, name, mut cmd } = row;
            if pid == me || ppid == me {
                continue; // dakun itself and its own `ps` child
            }
            if let Some(ref f) = filter {
                let hit = name.to_ascii_lowercase().contains(f)
                    || (in_args && cmd.to_ascii_lowercase().contains(f));
                if !hit {
                    continue;
                }
            }
            if !full && cmd.len() > 160 {
                let mut cut = 160;
                while !cmd.is_char_boundary(cut) {
                    cut -= 1;
                }
                cmd.truncate(cut);
                cmd.push_str("...");
            }
            procs.push(Value::obj(vec![
                ("pid", Value::uint(pid)),
                ("ppid", Value::uint(ppid)),
                ("rss_mb", Value::num(((rss_kb as f64 / 1024.0) * 10.0).round() / 10.0)),
                ("cpu_pct", Value::num(cpu)),
                ("name", Value::str_val(name)),
                ("command", Value::str_val(cmd)),
            ]));
            if procs.len() >= limit {
                break;
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let ps_cmd = "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,WorkingSetSize,CommandLine | ConvertTo-Json -Compress";
        let (_, stdout, _) = run_cmd_capture(
            "powershell.exe",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps_cmd],
        )?;
        if let Ok(parsed) = crate::json::parse(stdout.trim()) {
            let items = match parsed {
                Value::Array(a) => a,
                other => vec![other],
            };
            for item in items {
                let name = item.get("Name").and_then(|v| v.as_str()).unwrap_or("");
                let cmd = item.get("CommandLine").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(ref f) = filter {
                    let hit = name.to_ascii_lowercase().contains(f)
                        || (in_args && cmd.to_ascii_lowercase().contains(f));
                    if !hit {
                        continue;
                    }
                }
                procs.push(item);
                if procs.len() >= limit {
                    break;
                }
            }
        }
    }

    print_json(
        &Value::obj(vec![
            ("count", Value::uint(procs.len() as u64)),
            ("processes", Value::Array(procs)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

/// Windows: `taskkill` without /F only posts WM_CLOSE, which console processes (dev servers,
/// node, python) ignore. Try the graceful close first, then terminate if the process survived.
#[cfg(target_os = "windows")]
fn windows_kill(pid: u64, force: bool) -> bool {
    let p_str = pid.to_string();
    let run = |args: &[&str]| run_cmd_capture("taskkill", args).map(|(c, _, _)| c == 0).unwrap_or(false);
    if force {
        return run(&["/PID", &p_str, "/F"]);
    }
    run(&["/PID", &p_str]) || run(&["/PID", &p_str, "/F"])
}

#[cfg(unix)]
fn unix_kill(pid: u64, force: bool) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let sig = if force { 9 } else { 15 };
    unsafe { kill(pid as i32, sig) == 0 }
}

pub fn kill_by_port(port: u16, force: bool) -> Result<Vec<u64>, String> {
    let mut pids = Vec::new();
    for row in list_ports(Some(port))? {
        if let Some(p) = row.get("pid").and_then(|v| v.as_f64()) {
            let pid = p as u64;
            if pid > 0 && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    let mut killed = Vec::new();
    for pid in &pids {
        #[cfg(unix)]
        let ok = unix_kill(*pid, force);
        #[cfg(target_os = "windows")]
        let ok = windows_kill(*pid, force);
        if ok {
            killed.push(*pid);
        }
    }
    Ok(killed)
}

/// "3 B", "4.2 KB", "1.5 GB" (binary units), so small directories don't read as 0.
fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{:.1} {}", v, UNITS[i]) }
}

fn cmd_du(args: &Args) -> Result<(), String> {
    let root = std::path::Path::new(args.pos(0).unwrap_or("."));
    let top = args.opt_usize("top", 20)?;
    let rd = std::fs::read_dir(root)
        .map_err(|e| format!("cannot read directory '{}': {e}", root.display()))?;

    let mut entries: Vec<(String, u64, u64, bool)> = Vec::new();
    let mut grand_total = 0u64;
    let mut grand_files = 0u64;

    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let (bytes, files, is_dir) = if ft.is_dir() {
            let (b, f) = dir_size(&p);
            (b, f, true)
        } else {
            let len = ent.metadata().map(|m| m.len()).unwrap_or(0);
            (len, 1, false)
        };
        grand_total += bytes;
        grand_files += files;
        entries.push((name, bytes, files, is_dir));
    }

    crate::cli::sort_by(&mut entries, |a, b| b.1.cmp(&a.1));
    entries.truncate(top);

    let items: Vec<Value> = entries
        .into_iter()
        .map(|(name, bytes, files, is_dir)| {
            Value::obj(vec![
                ("name", Value::str_val(name)),
                ("kind", Value::str_val(if is_dir { "dir" } else { "file" })),
                ("bytes", Value::uint(bytes)),
                ("size", Value::str_val(human_bytes(bytes))),
                ("files", Value::uint(files)),
            ])
        })
        .collect();

    print_json(
        &Value::obj(vec![
            ("path", Value::str_val(root.to_string_lossy())),
            ("total_bytes", Value::uint(grand_total)),
            ("total_size", Value::str_val(human_bytes(grand_total))),
            ("total_files", Value::uint(grand_files)),
            ("entries", Value::Array(items)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn dir_size(dir: &std::path::Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            let (b, f) = dir_size(&ent.path());
            bytes += b;
            files += f;
        } else {
            bytes += ent.metadata().map(|m| m.len()).unwrap_or(0);
            files += 1;
        }
    }
    (bytes, files)
}

fn cmd_kill(args: &Args) -> Result<(), String> {
    let target = args.req_pos(0, "pid|:port|name")?;
    let force = args.has("force");
    let mut pids: Vec<u64> = Vec::new();

    if let Some(port_s) = target.strip_prefix(':') {
        let port: u16 = port_s.parse().map_err(|_| format!("invalid port '{target}'"))?;
        for row in list_ports(Some(port))? {
            if let Some(p) = row.get("pid").and_then(|v| v.as_f64()) {
                let pid = p as u64;
                if pid > 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
    } else if let Ok(pid) = target.parse::<u64>() {
        pids.push(pid);
    } else {
        #[cfg(target_os = "linux")]
        {
            // Same semantics as `pgrep -f`: match anywhere in the full command line.
            let me = crate::cli::get_pid() as u64;
            for p in linux_procs() {
                if p.pid != me && (p.cmd.contains(target) || p.name.contains(target)) {
                    pids.push(p.pid);
                }
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let (_, stdout, _) = run_cmd_capture("pgrep", &["-f", target])?;
            let me = crate::cli::get_pid() as u64;
            for l in stdout.lines() {
                if let Ok(pid) = l.trim().parse::<u64>() {
                    if pid != me {
                        pids.push(pid);
                    }
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            let (_, _, _) = run_cmd_capture("taskkill", &["/IM", target, "/F"])?;
            print_json(
                &Value::obj(vec![("ok", Value::Bool(true)), ("target", Value::str_val(target))]),
                !args.has("minify"),
            );
            return Ok(());
        }
    }

    let mut killed = Vec::new();
    for pid in &pids {
        #[cfg(unix)]
        let ok = unix_kill(*pid, force);
        #[cfg(target_os = "windows")]
        let ok = windows_kill(*pid, force);
        if ok {
            killed.push(Value::uint(*pid));
        }
    }

    print_json(
        &Value::obj(vec![
            ("target", Value::str_val(target)),
            ("killed_pids", Value::Array(killed)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_info(args: &Args) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let cores = mac_sysctl_u64(b"hw.logicalcpu\0").unwrap_or(1);
    #[cfg(target_os = "windows")]
    let cores = crate::winapi::cpu_count() as u64;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as u64)
        .unwrap_or(1);
    let mut pairs = vec![
        ("os", Value::str_val(std::env::consts::OS)),
        ("arch", Value::str_val(std::env::consts::ARCH)),
        ("logical_cores", Value::uint(cores)),
    ];

    #[cfg(target_os = "macos")]
    {
        if let Some(ver) = mac_sysctl_str(b"kern.osproductversion\0") {
            pairs.push(("os_version", Value::str_val(ver)));
        }
        if let Some(cpu) = mac_sysctl_str(b"machdep.cpu.brand_string\0") {
            pairs.push(("cpu", Value::str_val(cpu)));
        }
        if let Some(bytes) = mac_sysctl_u64(b"hw.memsize\0") {
            pairs.push(("ram_gb", Value::num((bytes as f64 / 1073741824.0 * 10.0).round() / 10.0)));
        }
        if let Some(host) = unix_hostname() {
            pairs.push(("hostname", Value::str_val(host)));
        }
    }

    #[cfg(target_os = "linux")]
    {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let os_release = read("/etc/os-release");
        if let Some(v) = os_release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")) {
            pairs.push(("os_version", Value::str_val(v.trim_matches('"'))));
        }
        let cpuinfo = read("/proc/cpuinfo");
        let cpu = cpuinfo
            .lines()
            .find(|l| l.starts_with("model name") || l.starts_with("Model") || l.starts_with("Hardware"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_string());
        if let Some(cpu) = cpu {
            pairs.push(("cpu", Value::str_val(cpu)));
        }
        let kb = read("/proc/meminfo")
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok());
        if let Some(kb) = kb {
            pairs.push(("ram_gb", Value::num((kb as f64 / 1048576.0 * 10.0).round() / 10.0)));
        }
        let host = read("/proc/sys/kernel/hostname");
        if !host.trim().is_empty() {
            pairs.push(("hostname", Value::str_val(host.trim())));
        }
    }

    #[cfg(target_os = "windows")]
    {
        let (ver, cpu, ram) = win_info::query();
        if let Some(v) = ver {
            pairs.push(("os_version", Value::str_val(v)));
        }
        if let Some(c) = cpu {
            pairs.push(("cpu", Value::str_val(c)));
        }
        if let Some(bytes) = ram {
            pairs.push(("ram_gb", Value::num((bytes as f64 / 1073741824.0 * 10.0).round() / 10.0)));
        }
        if let Some(host) = crate::cli::env_var("COMPUTERNAME") {
            pairs.push(("hostname", Value::str_val(host)));
        }
    }

    print_json(&Value::obj(pairs), !args.has("minify"));
    Ok(())
}

fn cmd_settings(args: &Args) -> Result<(), String> {
    let domain = args.req_pos(0, "domain_or_regkey")?;
    let key = args.pos(1);
    #[cfg(target_os = "macos")]
    {
        let mut cmd_args = vec!["read", domain];
        if let Some(k) = key {
            cmd_args.push(k);
        }
        let (code, stdout, stderr) = run_cmd_capture("defaults", &cmd_args)?;
        if code != 0 {
            return Err(format!("defaults read failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("domain", Value::str_val(domain)),
                ("key", key.map(Value::str_val).unwrap_or(Value::Null)),
                ("value", Value::str_val(stdout.trim())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd_args = vec!["query", domain];
        if let Some(k) = key {
            cmd_args.push("/v");
            cmd_args.push(k);
        }
        let (code, stdout, stderr) = run_cmd_capture("reg", &cmd_args)?;
        if code != 0 {
            return Err(format!("reg query failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("key", Value::str_val(domain)),
                ("value_name", key.map(Value::str_val).unwrap_or(Value::Null)),
                ("output", Value::str_val(stdout.trim())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("settings reader is supported on macOS (defaults) and Windows (Registry)".to_string())
    }
}

#[cfg(target_os = "macos")]
fn mac_sysctl_str(name: &[u8]) -> Option<String> {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *const std::ffi::c_void,
            newlen: usize,
        ) -> i32;
    }
    let mut buf = [0u8; 256];
    let mut len = buf.len();
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr() as *const std::ffi::c_char,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
    Some(String::from_utf8_lossy(&buf[..end]).trim().to_string())
}

#[cfg(target_os = "macos")]
fn mac_sysctl_u64(name: &[u8]) -> Option<u64> {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *const std::ffi::c_void,
            newlen: usize,
        ) -> i32;
    }
    let mut val = 0u64;
    let mut len = std::mem::size_of::<u64>();
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr() as *const std::ffi::c_char,
            (&mut val as *mut u64) as *mut std::ffi::c_void,
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    if rc == 0 { Some(val) } else { None }
}

#[cfg(not(target_os = "windows"))]
struct ProcRow {
    pid: u64,
    ppid: u64,
    rss_kb: u64,
    cpu: f64,
    name: String,
    cmd: String,
}

/// Linux: process table from /proc (no procps needed). CPU% is lifetime average, like `ps`.
#[cfg(target_os = "linux")]
fn linux_procs() -> Vec<ProcRow> {
    unsafe extern "C" {
        fn sysconf(name: i32) -> i64;
    }
    // _SC_CLK_TCK = 2, _SC_PAGESIZE = 30 on Linux (glibc and musl).
    let hz = unsafe { sysconf(2) }.max(1) as f64;
    let page_kb = (unsafe { sysconf(30) }.max(4096) / 1024) as u64;
    let uptime = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(0.0);
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else { return out };
    for entry in dir.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u64>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
        let name = stat[open + 1..close].to_string();
        let f: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        if f.len() < 22 {
            continue;
        }
        let num = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        let cpu_secs = (num(11) + num(12)) as f64 / hz;
        let elapsed = uptime - num(19) as f64 / hz;
        let cpu = if elapsed > 0.0 { (cpu_secs / elapsed * 1000.0).round() / 10.0 } else { 0.0 };
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let cmd = raw
            .split(|&b| b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let cmd = if cmd.is_empty() { format!("[{name}]") } else { cmd };
        out.push(ProcRow { pid, ppid: num(1), rss_kb: num(21) * page_kb, cpu, name, cmd });
    }
    out.sort_by_key(|p| p.pid);
    out
}

#[cfg(target_os = "windows")]
mod win_info {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut u16,
            len: *mut u32,
        ) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// (os_version, cpu, total_ram_bytes)
    pub fn query() -> (Option<String>, Option<String>, Option<u64>) {
        let mut v = OsVersionInfoW { size: std::mem::size_of::<OsVersionInfoW>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
        let ver = (unsafe { RtlGetVersion(&mut v) } == 0).then(|| format!("{}.{}.{}", v.major, v.minor, v.build));

        // HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ
        let key = wide("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
        let name = wide("ProcessorNameString");
        let mut buf = [0u16; 256];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(0x8000_0002u32 as i32 as isize, key.as_ptr(), name.as_ptr(), 0x2, std::ptr::null_mut(), buf.as_mut_ptr(), &mut len)
        };
        let cpu = (rc == 0).then(|| {
            let n = (len as usize / 2).min(buf.len());
            String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').trim().to_string()
        });

        let mut m = MemoryStatusEx { length: std::mem::size_of::<MemoryStatusEx>() as u32, memory_load: 0, total_phys: 0, avail_phys: 0, total_page_file: 0, avail_page_file: 0, total_virtual: 0, avail_virtual: 0, avail_extended_virtual: 0 };
        let ram = (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.total_phys);
        (ver, cpu, ram)
    }
}

#[cfg(target_os = "macos")]
fn unix_hostname() -> Option<String> {
    unsafe extern "C" {
        fn gethostname(name: *mut std::ffi::c_char, len: usize) -> i32;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { gethostname(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}
