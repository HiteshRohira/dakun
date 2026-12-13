//! Domain 5: Cross-Platform Processes, Ports, System Hardware Info, OS Settings & Doctor.

#[cfg(not(target_os = "windows"))]
use crate::cli::run_cmd_capture;
use crate::cli::{Args, print_json};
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
  settings <domain> [key]      Read macOS defaults, Linux gsettings/dconf, or Windows Registry key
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
    #[cfg(target_os = "linux")]
    let rows = linux_listeners(filter_port);
    #[cfg(target_os = "macos")]
    let rows = mac_proc::listeners(filter_port);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let mut rows = Vec::new();
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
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
        for r in crate::winapi::list_tcp_listeners(filter_port)? {
            rows.push(Value::obj(vec![
                ("pid", Value::uint(r.pid)),
                ("process", r.process.map(Value::String).unwrap_or(Value::Null)),
                ("address", Value::str_val(r.address)),
                ("port", Value::uint(r.port as u64)),
            ]));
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
        let wanted: std::collections::HashSet<u64> = socks.iter().map(|(i, ..)| *i).collect();
        if let Ok(procs) = std::fs::read_dir("/proc") {
            'outer: for e in procs.flatten() {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<u64>() else { continue };
                let pdir = e.path();
                let Ok(fds) = std::fs::read_dir(pdir.join("fd")) else { continue };
                let mut comm_cache: Option<String> = None;
                for fd in fds.flatten() {
                    let Ok(target) = std::fs::read_link(fd.path()) else { continue };
                    let t = target.to_string_lossy();
                    let Some(ino) = t.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']')) else { continue };
                    let Ok(ino) = ino.parse::<u64>() else { continue };
                    if wanted.contains(&ino) && !owners.contains_key(&ino) {
                        let comm = comm_cache.get_or_insert_with(|| {
                            std::fs::read_to_string(pdir.join("comm")).unwrap_or_default().trim().to_string()
                        });
                        owners.insert(ino, (pid, comm.clone()));
                        if owners.len() == wanted.len() {
                            break 'outer;
                        }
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

    #[cfg(not(target_os = "windows"))]
    {
        #[cfg(target_os = "linux")]
        let rows = linux_procs();
        #[cfg(target_os = "macos")]
        let rows = mac_proc::procs(me, filter.as_deref(), in_args, limit);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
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
            let ProcRow { pid, ppid, rss_kb, cpu, name, mut cmd, .. } = row;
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
        for row in crate::winapi::list_processes(me, false, filter.as_deref(), in_args, limit) {
            let mut cmd = row.cmd;
            if !full && cmd.len() > 160 {
                let mut cut = 160;
                while !cmd.is_char_boundary(cut) {
                    cut -= 1;
                }
                cmd.truncate(cut);
                cmd.push_str("...");
            }
            procs.push(Value::obj(vec![
                ("pid", Value::uint(row.pid)),
                ("ppid", Value::uint(row.ppid)),
                ("rss_mb", Value::num(((row.rss_kb as f64 / 1024.0) * 10.0).round() / 10.0)),
                ("cpu_pct", Value::num(row.cpu_pct)),
                ("name", Value::str_val(row.name)),
                ("command", Value::str_val(cmd)),
            ]));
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

/// Windows: try WM_CLOSE on top-level windows when `!force`, then TerminateProcess natively.
#[cfg(target_os = "windows")]
fn windows_kill(pid: u64, force: bool) -> bool {
    crate::winapi::kill_pid(pid as u32, force)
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            // Same semantics as `pgrep -f`: match anywhere in the full command line,
            // excluding dakun itself, its children, and its ancestor chain.
            let me = crate::cli::get_pid() as u64;
            #[cfg(target_os = "linux")]
            let procs = linux_procs();
            #[cfg(target_os = "macos")]
            let procs = mac_proc::procs_for_kill();
            let mut excluded = vec![me];
            if let Some(mut cur) = procs.iter().find(|p| p.pid == me) {
                for p in &procs {
                    if p.ppid == me && p.starttime >= cur.starttime && !excluded.contains(&p.pid) {
                        excluded.push(p.pid);
                    }
                }
                while cur.ppid != 0 && !excluded.contains(&cur.ppid) {
                    let Some(parent) = procs.iter().find(|p| p.pid == cur.ppid) else {
                        break;
                    };
                    if cur.starttime < parent.starttime {
                        break;
                    }
                    excluded.push(parent.pid);
                    cur = parent;
                }
            }
            for p in &procs {
                if !excluded.contains(&p.pid) && (p.cmd.contains(target) || p.name.contains(target)) {
                    pids.push(p.pid);
                }
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            let me = crate::cli::get_pid() as u64;
            let mut excluded = vec![me];
            if let Ok((_, ps_out, _)) = run_cmd_capture("ps", &["-axo", "pid=,ppid="]) {
                let pairs: Vec<(u64, u64)> = ps_out
                    .lines()
                    .filter_map(|l| {
                        let mut it = l.split_whitespace();
                        Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
                    })
                    .collect();
                let mut cur = me;
                while let Some(&(_, ppid)) = pairs.iter().find(|&&(p, _)| p == cur) {
                    if ppid == 0 || excluded.contains(&ppid) {
                        break;
                    }
                    excluded.push(ppid);
                    cur = ppid;
                }
            }
            let (_, stdout, _) = run_cmd_capture("pgrep", &["-f", target])?;
            for l in stdout.lines() {
                if let Ok(pid) = l.trim().parse::<u64>()
                    && !excluded.contains(&pid) {
                        pids.push(pid);
                    }
            }
        }
        #[cfg(target_os = "windows")]
        {
            // Match by process name or full command line (like `pgrep -f`), skipping self,
            // descendants, and the validated ancestor chain so we never kill the caller's shell.
            let me = crate::cli::get_pid() as u64;
            let needle = target.to_ascii_lowercase();
            for p in crate::winapi::list_processes(me, true, Some(&needle), true, usize::MAX) {
                if p.pid > 0 && !pids.contains(&p.pid) {
                    pids.push(p.pid);
                }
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
        if let Some(host) = crate::cli::env_var("COMPUTERNAME")
            .filter(|s| !s.is_empty())
            .or_else(crate::winapi::computer_name)
        {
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
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let val = crate::winapi::reg_query(domain, key)?;
        print_json(
            &Value::obj(vec![
                ("domain", Value::str_val(domain)),
                ("key", key.map(Value::str_val).unwrap_or(Value::Null)),
                ("value", val),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        if domain.starts_with('/') {
            let dconf = crate::envmgr::resolve_tool("dconf")
                .ok_or_else(|| "dconf not found on PATH (install dconf-cli)".to_string())?;
            let full = match key {
                Some(k) => format!("{}/{}", domain.trim_end_matches('/'), k.trim_start_matches('/')),
                None => domain.to_string(),
            };
            let sub = if key.is_none() && full.ends_with('/') { "dump" } else { "read" };
            let (code, stdout, stderr) = run_cmd_capture(&dconf, &[sub, &full])?;
            if code != 0 {
                return Err(format!("dconf {sub} failed: {}", stderr.trim()));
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
        let gsettings = crate::envmgr::resolve_tool("gsettings").ok_or_else(|| {
            "gsettings not found on PATH (install libglib2.0-bin on Debian/Ubuntu or glib2 on Fedora/Arch/Alpine)".to_string()
        })?;
        if let Some(k) = key {
            let (code, stdout, stderr) = run_cmd_capture(&gsettings, &["get", domain, k])?;
            if code != 0 {
                return Err(format!("gsettings get failed: {}", stderr.trim()));
            }
            print_json(
                &Value::obj(vec![
                    ("domain", Value::str_val(domain)),
                    ("key", Value::str_val(k)),
                    ("value", Value::str_val(stdout.trim())),
                ]),
                !args.has("minify"),
            );
            return Ok(());
        }
        let (code, stdout, stderr) = run_cmd_capture(&gsettings, &["list-recursively", domain])?;
        if code != 0 {
            return Err(format!("gsettings list-recursively failed: {}", stderr.trim()));
        }
        let mut entries = Vec::new();
        for line in stdout.lines() {
            let mut parts = line.splitn(3, ' ');
            let _schema = parts.next();
            if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                entries.push((k.to_string(), Value::str_val(v.trim())));
            }
        }
        print_json(
            &Value::obj(vec![
                ("domain", Value::str_val(domain)),
                ("key", Value::Null),
                ("value", Value::str_val(stdout.trim())),
                ("entries", Value::Object(entries)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("settings reader is not supported on this OS".to_string())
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    starttime: u64,
    rss_kb: u64,
    cpu: f64,
    name: String,
    cmd: String,
}

/// Native macOS `libproc` + `sysctl` implementation for `sys ports`, `sys ps`, and `sys kill` (zero subprocesses).
#[cfg(target_os = "macos")]
mod mac_proc {
    use super::ProcRow;
    use crate::json::Value;
    use std::ffi::{c_int, c_void};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::time::{SystemTime, UNIX_EPOCH};

    const PROC_PIDLISTFDS: c_int = 1;
    const PROC_PIDTASKINFO: c_int = 4;
    const PROC_PIDFDSOCKETINFO: c_int = 3;
    const PROX_FDTYPE_SOCKET: u32 = 2;
    const SOCKINFO_TCP: c_int = 2;
    const TSI_S_LISTEN: c_int = 1;
    const AF_INET: c_int = 2;
    const AF_INET6: c_int = 30;
    const CTL_KERN: c_int = 1;
    const KERN_PROC: c_int = 14;
    const KERN_PROC_ALL: c_int = 0;
    const KERN_PROCARGS2: c_int = 49;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcFdInfo {
        proc_fd: i32,
        proc_fdtype: u32,
    }

    #[repr(C)]
    struct InSockInfo {
        insi_fport: i32,
        insi_lport: i32,
        insi_gencnt: u64,
        insi_flags: u32,
        insi_flow: u32,
        insi_vflag: u8,
        insi_ip_ttl: u8,
        _pad0: u16,
        rfu_1: u32,
        insi_faddr: [u8; 16],
        insi_laddr: [u8; 16],
        insi_v4_tos: u8,
        _pad1: [u8; 3],
        insi_v6_hlim: u8,
        _pad2: [u8; 3],
        insi_v6_cksum: i32,
        insi_v6_ifindex: u16,
        insi_v6_hops: i16,
    }

    #[repr(C)]
    struct TcpSockInfo {
        tcpsi_ini: InSockInfo,
        tcpsi_state: i32,
        tcpsi_timer: [i32; 4],
        tcpsi_mss: i32,
        tcpsi_flags: u32,
        rfu_1: u32,
        tcpsi_tp: u64,
    }

    #[repr(C)]
    struct SocketFdInfo {
        _pfi: [u8; 24],
        _soi_stat: [u8; 136],
        soi_so: u64,
        soi_pcb: u64,
        soi_type: i32,
        soi_protocol: i32,
        soi_family: i32,
        _soi_misc: [u8; 20],
        _soi_rcv: [u8; 24],
        _soi_snd: [u8; 24],
        soi_kind: i32,
        rfu_1: u32,
        pri_tcp: TcpSockInfo,
        _proto_tail: [u8; 408],
    }

    #[repr(C)]
    struct ProcTaskInfo {
        pti_virtual_size: u64,
        pti_resident_size: u64,
        pti_total_user: u64,
        pti_total_system: u64,
        pti_threads_user: u64,
        pti_threads_system: u64,
        pti_policy: i32,
        pti_faults: i32,
        pti_pageins: i32,
        pti_cow_faults: i32,
        pti_messages_sent: i32,
        pti_messages_received: i32,
        pti_syscalls_mach: i32,
        pti_syscalls_unix: i32,
        pti_csw: i32,
        pti_threadnum: i32,
        pti_numrunning: i32,
        pti_priority: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KinfoProc {
        start_tv_sec: i64,
        start_tv_usec: i32,
        _pad_tv: i32,
        _pad1: [u8; 24],
        p_pid: i32,
        _pad2: [u8; 199],
        p_comm: [u8; 17],
        _pad3: [u8; 300],
        e_ppid: i32,
        _pad4: [u8; 84],
    }

    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_pidfdinfo(pid: c_int, fd: c_int, flavor: c_int, buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_name(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
        fn sysctl(
            name: *const c_int,
            namelen: u32,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> c_int;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> c_int;
    }

    fn cstr_lossy(buf: &[u8]) -> String {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }

    fn get_proc_name(pid: i32) -> String {
        let mut buf = [0u8; 256];
        let n = unsafe { proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if n > 0 {
            let s = cstr_lossy(&buf);
            if !s.is_empty() {
                return s;
            }
        }
        let mut pbuf = [0u8; 4096];
        let pn = unsafe { proc_pidpath(pid, pbuf.as_mut_ptr().cast(), pbuf.len() as u32) };
        if pn > 0 {
            let p = cstr_lossy(&pbuf);
            return p.rsplit('/').next().unwrap_or(&p).to_string();
        }
        String::new()
    }

    /// List listening TCP sockets natively via `libproc` (matches `lsof -nP -iTCP -sTCP:LISTEN`).
    pub fn listeners(filter_port: Option<u16>) -> Vec<Value> {
        let est = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if est <= 0 {
            return Vec::new();
        }
        let mut pids = vec![0i32; (est as usize) + 128];
        let npids = unsafe {
            proc_listallpids(
                pids.as_mut_ptr().cast(),
                (pids.len() * std::mem::size_of::<i32>()) as c_int,
            )
        };
        if npids <= 0 {
            return Vec::new();
        }
        pids.truncate((npids as usize).min(pids.len()));
        pids.sort_unstable();

        let fd_sz = std::mem::size_of::<ProcFdInfo>();
        let sock_sz = std::mem::size_of::<SocketFdInfo>() as c_int;
        let mut fds = vec![ProcFdInfo { proc_fd: 0, proc_fdtype: 0 }; 256];
        let mut out = Vec::new();

        for pid in pids {
            if pid <= 0 {
                continue;
            }
            let cap_bytes = (fds.len() * fd_sz) as c_int;
            let mut got = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), cap_bytes) };
            if got <= 0 {
                continue;
            }
            if got >= cap_bytes {
                let need = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
                if need > cap_bytes {
                    let count = (need as usize / fd_sz) + 64;
                    fds.resize(count, ProcFdInfo { proc_fd: 0, proc_fdtype: 0 });
                    got = unsafe {
                        proc_pidinfo(
                            pid,
                            PROC_PIDLISTFDS,
                            0,
                            fds.as_mut_ptr().cast(),
                            (fds.len() * fd_sz) as c_int,
                        )
                    };
                    if got <= 0 {
                        continue;
                    }
                }
            }
            let nfds = (got as usize / fd_sz).min(fds.len());
            let mut pname: Option<String> = None;

            for fd in &fds[..nfds] {
                if fd.proc_fdtype != PROX_FDTYPE_SOCKET {
                    continue;
                }
                let mut si: SocketFdInfo = unsafe { std::mem::zeroed() };
                let r = unsafe {
                    proc_pidfdinfo(pid, fd.proc_fd, PROC_PIDFDSOCKETINFO, (&mut si as *mut SocketFdInfo).cast(), sock_sz)
                };
                if r != sock_sz || si.soi_kind != SOCKINFO_TCP || si.pri_tcp.tcpsi_state != TSI_S_LISTEN {
                    continue;
                }
                let port = u16::from_be(si.pri_tcp.tcpsi_ini.insi_lport as u16);
                if filter_port.is_some_and(|fp| fp != port) {
                    continue;
                }
                let addr = match si.soi_family {
                    AF_INET => {
                        let b = &si.pri_tcp.tcpsi_ini.insi_laddr[12..16];
                        let ip = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
                        if ip.is_unspecified() { format!("*:{port}") } else { format!("{ip}:{port}") }
                    }
                    AF_INET6 => {
                        let ip = Ipv6Addr::from(si.pri_tcp.tcpsi_ini.insi_laddr);
                        if ip.is_unspecified() { format!("*:{port}") } else { format!("[{ip}]:{port}") }
                    }
                    _ => continue,
                };
                let proc_str = pname.get_or_insert_with(|| get_proc_name(pid));
                out.push(Value::obj(vec![
                    ("pid", Value::uint(pid as u64)),
                    ("process", Value::str_val(proc_str.as_str())),
                    ("address", Value::str_val(addr)),
                    ("port", Value::uint(port as u64)),
                ]));
            }
        }
        out
    }

    fn all_kinfo_procs() -> Vec<KinfoProc> {
        let mib = [CTL_KERN, KERN_PROC, KERN_PROC_ALL];
        let elem_sz = std::mem::size_of::<KinfoProc>();
        for _ in 0..3 {
            let mut sz: usize = 0;
            if unsafe { sysctl(mib.as_ptr(), 3, std::ptr::null_mut(), &mut sz, std::ptr::null(), 0) } != 0 || sz == 0 {
                return Vec::new();
            }
            let cap = (sz / elem_sz) + 64;
            let mut buf: Vec<KinfoProc> = vec![unsafe { std::mem::zeroed() }; cap];
            let mut actual = cap * elem_sz;
            if unsafe { sysctl(mib.as_ptr(), 3, buf.as_mut_ptr().cast(), &mut actual, std::ptr::null(), 0) } == 0 {
                buf.truncate((actual / elem_sz).min(buf.len()));
                buf.sort_unstable_by_key(|k| k.p_pid);
                return buf;
            }
        }
        Vec::new()
    }

    /// Parse macOS `KERN_PROCARGS2` buffer into `(exec_path, joined_argv)`.
    fn parse_procargs2(buf: &[u8]) -> Option<(String, String)> {
        if buf.len() < 4 {
            return None;
        }
        let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if argc <= 0 {
            return None;
        }
        let rest = &buf[4..];
        let exec_end = rest.iter().position(|&b| b == 0)?;
        let exec_path = String::from_utf8_lossy(&rest[..exec_end]).into_owned();
        let mut pos = exec_end;
        while pos < rest.len() && rest[pos] == 0 {
            pos += 1;
        }
        let mut args = Vec::with_capacity((argc as usize).min(32));
        for _ in 0..argc {
            if pos >= rest.len() {
                break;
            }
            let end = rest[pos..].iter().position(|&b| b == 0).map(|i| pos + i).unwrap_or(rest.len());
            if end > pos {
                args.push(String::from_utf8_lossy(&rest[pos..end]).into_owned());
            }
            pos = end + 1;
        }
        let cmd = if args.is_empty() { exec_path.clone() } else { args.join(" ") };
        Some((exec_path, cmd))
    }

    fn fetch_cmd(pid: i32, comm: &str, args_buf: &mut [u8], path_buf: &mut [u8]) -> (Option<String>, String) {
        let mib = [CTL_KERN, KERN_PROCARGS2, pid];
        let mut len = args_buf.len();
        if unsafe { sysctl(mib.as_ptr(), 3, args_buf.as_mut_ptr().cast(), &mut len, std::ptr::null(), 0) } == 0
            && let Some((exec_path, cmd)) = parse_procargs2(&args_buf[..len])
        {
            return (Some(exec_path), cmd);
        }
        let pn = unsafe { proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32) };
        if pn > 0 {
            let p = cstr_lossy(path_buf);
            if !p.is_empty() {
                return (Some(p.clone()), p);
            }
        }
        (None, comm.to_string())
    }

    fn resolve_full_name(pid: i32, comm: &str, exec_path: Option<&str>) -> String {
        if comm.len() < 15 {
            return comm.to_string();
        }
        if let Some(p) = exec_path
            && let Some(base) = p.rsplit('/').next()
            && !base.is_empty()
            && base.starts_with(comm)
        {
            return base.to_string();
        }
        let pn = get_proc_name(pid);
        if pn.len() > comm.len() { pn } else { comm.to_string() }
    }

    pub fn procs(me: u64, filter: Option<&str>, in_args: bool, limit: usize) -> Vec<ProcRow> {
        let kinfos = all_kinfo_procs();
        let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
        unsafe { mach_timebase_info(&mut tb) };
        let ns_per_tick = tb.numer as f64 / tb.denom.max(1) as f64;
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        let task_sz = std::mem::size_of::<ProcTaskInfo>() as c_int;
        let mut args_buf = vec![0u8; 8192];
        let mut path_buf = [0u8; 4096];
        let mut out = Vec::with_capacity(limit.min(kinfos.len()));

        for kp in &kinfos {
            if kp.p_pid <= 0 {
                continue;
            }
            let pid = kp.p_pid as u64;
            let ppid = kp.e_ppid.max(0) as u64;
            if me != 0 && (pid == me || ppid == me) {
                continue;
            }
            let comm = cstr_lossy(&kp.p_comm);

            // Fast pre-filter by process name before expensive per-PID syscalls when `--args` is off.
            if let Some(f) = filter
                && !in_args
                && !comm.to_ascii_lowercase().contains(f)
            {
                if comm.len() < 15 {
                    continue;
                }
                let full = get_proc_name(kp.p_pid);
                if !full.to_ascii_lowercase().contains(f) {
                    continue;
                }
            }

            let (exec_path, cmd) = fetch_cmd(kp.p_pid, &comm, &mut args_buf, &mut path_buf);
            let name = resolve_full_name(kp.p_pid, &comm, exec_path.as_deref());

            if let Some(f) = filter {
                let hit = name.to_ascii_lowercase().contains(f)
                    || (in_args && cmd.to_ascii_lowercase().contains(f));
                if !hit {
                    continue;
                }
            }

            let mut ti: ProcTaskInfo = unsafe { std::mem::zeroed() };
            let got = unsafe {
                proc_pidinfo(kp.p_pid, PROC_PIDTASKINFO, 0, (&mut ti as *mut ProcTaskInfo).cast(), task_sz)
            };
            let (rss_kb, cpu) = if got == task_sz {
                let rss = ti.pti_resident_size / 1024;
                let cpu_secs = ti.pti_total_user.saturating_add(ti.pti_total_system) as f64 * ns_per_tick / 1e9;
                let start_secs = kp.start_tv_sec as f64 + kp.start_tv_usec as f64 / 1e6;
                let elapsed = now_secs - start_secs;
                let pct = if elapsed > 0.0 { (cpu_secs / elapsed * 1000.0).round() / 10.0 } else { 0.0 };
                (rss, pct)
            } else {
                (0, 0.0)
            };

            out.push(ProcRow {
                pid,
                ppid,
                starttime: kp.start_tv_sec.max(0) as u64,
                rss_kb,
                cpu,
                name,
                cmd,
            });
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    pub fn procs_for_kill() -> Vec<ProcRow> {
        let kinfos = all_kinfo_procs();
        let mut args_buf = vec![0u8; 8192];
        let mut path_buf = [0u8; 4096];
        let mut out = Vec::with_capacity(kinfos.len());
        for kp in &kinfos {
            if kp.p_pid <= 0 {
                continue;
            }
            let comm = cstr_lossy(&kp.p_comm);
            let (exec_path, cmd) = fetch_cmd(kp.p_pid, &comm, &mut args_buf, &mut path_buf);
            let name = resolve_full_name(kp.p_pid, &comm, exec_path.as_deref());
            out.push(ProcRow {
                pid: kp.p_pid as u64,
                ppid: kp.e_ppid.max(0) as u64,
                starttime: kp.start_tv_sec.max(0) as u64,
                rss_kb: 0,
                cpu: 0.0,
                name,
                cmd,
            });
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::mem::{offset_of, size_of};

        #[test]
        fn mac_proc_struct_layouts_match_sdk() {
            assert_eq!(size_of::<ProcFdInfo>(), 8);
            assert_eq!(size_of::<InSockInfo>(), 80);
            assert_eq!(offset_of!(InSockInfo, insi_lport), 4);
            assert_eq!(offset_of!(InSockInfo, insi_vflag), 24);
            assert_eq!(offset_of!(InSockInfo, insi_faddr), 32);
            assert_eq!(offset_of!(InSockInfo, insi_laddr), 48);
            assert_eq!(size_of::<TcpSockInfo>(), 120);
            assert_eq!(offset_of!(TcpSockInfo, tcpsi_state), 80);
            assert_eq!(size_of::<SocketFdInfo>(), 792);
            assert_eq!(offset_of!(SocketFdInfo, soi_family), 184);
            assert_eq!(offset_of!(SocketFdInfo, soi_kind), 256);
            assert_eq!(offset_of!(SocketFdInfo, pri_tcp), 264);
            assert_eq!(size_of::<ProcTaskInfo>(), 96);
            assert_eq!(offset_of!(ProcTaskInfo, pti_resident_size), 8);
            assert_eq!(offset_of!(ProcTaskInfo, pti_total_user), 16);
            assert_eq!(offset_of!(ProcTaskInfo, pti_total_system), 24);
            assert_eq!(size_of::<KinfoProc>(), 648);
            assert_eq!(offset_of!(KinfoProc, start_tv_sec), 0);
            assert_eq!(offset_of!(KinfoProc, start_tv_usec), 8);
            assert_eq!(offset_of!(KinfoProc, p_pid), 40);
            assert_eq!(offset_of!(KinfoProc, p_comm), 243);
            assert_eq!(offset_of!(KinfoProc, e_ppid), 560);
        }

        #[test]
        fn mac_listeners_finds_bound_tcp_port() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
            let port = listener.local_addr().unwrap().port();
            let rows = listeners(Some(port));
            assert!(
                rows.iter().any(|r| {
                    r.get("port").and_then(|v| v.as_f64()) == Some(port as f64)
                        && r.get("address").and_then(|v| v.as_str()) == Some(&format!("127.0.0.1:{port}"))
                }),
                "expected listener on 127.0.0.1:{port}, got {rows:?}"
            );
            drop(listener);
        }

        #[test]
        fn mac_procs_finds_launchd_and_self_when_unfiltered() {
            let rows = procs(0, None, false, 200);
            assert!(!rows.is_empty());
            assert!(rows.iter().any(|r| r.pid == 1 && r.name == "launchd"));
            let me = crate::cli::get_pid() as u64;
            let me_rows = procs(0, None, false, usize::MAX);
            let cur = me_rows.iter().find(|r| r.pid == me).expect("current process in proc list");
            assert!(cur.rss_kb > 0);
            assert!(!cur.cmd.is_empty());
        }
    }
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
        out.push(ProcRow { pid, ppid: num(1), starttime: num(19), rss_kb: num(21) * page_kb, cpu, name, cmd });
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

    /// (os_version, cpu, total_ram_bytes)
    pub fn query() -> (Option<String>, Option<String>, Option<u64>) {
        let mut v = OsVersionInfoW { size: std::mem::size_of::<OsVersionInfoW>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
        let ver = (unsafe { RtlGetVersion(&mut v) } == 0).then(|| format!("{}.{}.{}", v.major, v.minor, v.build));

        let cpu = crate::winapi::reg_query(
            "HKLM\\HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
            Some("ProcessorNameString"),
        )
        .ok()
        .and_then(|v| v.as_str().map(|s| s.trim().to_string()));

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
