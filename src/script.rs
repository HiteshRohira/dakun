//! Domain 9: Saved Scripts (~/.dakun/scripts & ./.dakun/scripts).
//! Lets an AI agent save a reusable script once and run it by name with declared args,
//! hard timeouts, and automatic JSON stdout parsing.

use crate::cli::{Args, env_var_nonempty, print_help, print_json, read_input_string};
use crate::crypto::{sha256, to_hex};
use crate::envmgr::resolve_tool;
use crate::json::{self, Value};
use crate::ops::{print_run_outcome, run_with_timeout};
use std::path::{Path, PathBuf};

const SCRIPT_HELP: &str = "dakun script <subcommand>
  save <name> [--file path|--body \"...\"|-] [--lang sh|bash|python|node|pwsh|cmd] [--desc text] [--arg name[=default]] [--timeout N] [--local] [--force]
    Save script to ~/.dakun/scripts (or ./.dakun/scripts with --local)
  run <name> [--timeout N] [--cwd dir] [--arg k=v] [k=v ...] [-- args...]
    Run saved script (local overrides global) with timeout & JSON parsing
  list [--local|--global]
    List saved scripts with scope, metadata, run counts & shadowing
  show <name>
    Show metadata and source of a saved script
  rm <name> [--local]
    Delete a saved script";

const LANG_EXTS: &str = "sh=sh bash=bash python=py node=js pwsh=ps1 cmd=cmd";
const EXT_LANGS: &str =
    "sh=sh bash=bash py=python pyw=python js=node mjs=node cjs=node ps1=pwsh cmd=cmd bat=cmd";
const INTERP_LANGS: &str =
    "sh=sh dash=sh ash=sh bash=bash python=python python3=python node=node nodejs=node pwsh=pwsh powershell=pwsh";

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "save" => cmd_save(args),
        "run" => cmd_run(args),
        "list" => cmd_list(args),
        "show" => cmd_show(args),
        "rm" => cmd_rm(args),
        "help" | "--help" | "-h" => {
            print_help(SCRIPT_HELP);
            Ok(())
        }
        _ => Err("unknown script subcommand (try 'dakun script help')".to_string()),
    }
}

struct Obj(Vec<(String, Value)>);

impl Obj {
    fn new() -> Self {
        Self(Vec::new())
    }
    #[inline(never)]
    fn val(&mut self, k: &str, v: Value) {
        self.0.push((k.to_string(), v));
    }
    #[inline(never)]
    fn s(&mut self, k: &str, v: &str) {
        self.val(k, Value::String(v.to_string()));
    }
    #[inline(never)]
    fn path(&mut self, k: &str, p: &Path) {
        self.val(k, Value::String(path_str(p)));
    }
    #[inline(never)]
    fn take(&mut self, src: &mut Option<Value>, k: &str, fallback: Value) {
        let mut taken = fallback;
        if let Some(Value::Object(entries)) = src {
            for (ek, ev) in entries.iter_mut() {
                if ek == k {
                    taken = std::mem::replace(ev, Value::Null);
                    break;
                }
            }
        }
        self.val(k, taken);
    }
    #[inline(never)]
    fn extend_obj(&mut self, v: Value) {
        if let Value::Object(entries) = v {
            self.0.extend(entries);
        }
    }
    #[inline(never)]
    fn print(self, args: &Args) {
        print_json(&Value::Object(self.0), !args.has("minify"));
    }
}

#[inline(never)]
fn err_q(label: &str, item: &str) -> String {
    let mut s = String::with_capacity(label.len() + item.len() + 3);
    s.push_str(label);
    s.push_str(" '");
    s.push_str(item);
    s.push('\'');
    s
}

#[inline(never)]
fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[inline(never)]
fn meta_str<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

#[inline(never)]
fn script_file(dir: &Path, ext: &str) -> PathBuf {
    let mut f = String::with_capacity(7 + ext.len());
    f.push_str("script.");
    f.push_str(ext);
    dir.join(f)
}

#[inline(never)]
fn scripts_sub(base: &Path) -> PathBuf {
    base.join(".dakun").join("scripts")
}

#[inline(never)]
fn read_text(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|_| "cannot read file".to_string())
}

#[inline(never)]
fn write_bytes(p: &Path, data: &[u8]) -> Result<(), String> {
    std::fs::write(p, data).map_err(|_| "cannot write file".to_string())
}

#[inline(never)]
fn rm_dir(p: &Path) -> Result<(), String> {
    std::fs::remove_dir_all(p).map_err(|_| "cannot remove directory".to_string())
}

#[inline(never)]
fn rename_dir(a: &Path, b: &Path) -> bool {
    std::fs::rename(a, b).is_ok()
}

#[inline(never)]
fn validate_name(name: &str) -> Result<(), String> {
    let b = name.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 64
        && matches!(b[0], b'a'..=b'z' | b'0'..=b'9')
        && b[1..]
            .iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
    let reserved = matches!(name, "con" | "prn" | "aux" | "nul")
        || (b.len() == 4
            && (b.starts_with(b"com") || b.starts_with(b"lpt"))
            && matches!(b[3], b'1'..=b'9'));
    if ok && !reserved {
        Ok(())
    } else {
        Err(err_q("invalid script name", name))
    }
}

#[inline(never)]
fn validate_arg_name(aname: &str) -> Result<(), String> {
    let b = aname.as_bytes();
    if !b.is_empty()
        && matches!(b[0], b'a'..=b'z' | b'A'..=b'Z' | b'_')
        && b[1..]
            .iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
    {
        Ok(())
    } else {
        Err(err_q("invalid arg name", aname))
    }
}

#[inline(never)]
fn lookup_pair(table: &'static str, key: &str) -> Option<(&'static str, &'static str)> {
    for pair in table.split(' ') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case(key) {
                return Some((k, v));
            }
        }
    }
    None
}

#[inline(never)]
fn lang_ext(lang: &str) -> Result<(&'static str, &'static str), String> {
    lookup_pair(LANG_EXTS, lang)
        .ok_or_else(|| "unsupported --lang (expected sh, bash, python, node, pwsh, or cmd)".to_string())
}

fn last_component(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

fn infer_lang(file_src: Option<&str>, body: &str) -> Option<&'static str> {
    if let Some(ext) = file_src.and_then(|p| Path::new(p).extension()?.to_str()) {
        if let Some((_, lang)) = lookup_pair(EXT_LANGS, ext) {
            return Some(lang);
        }
    }
    let rest = body.lines().next()?.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let base = last_component(parts.next()?);
    let interp = if base == "env" {
        last_component(parts.find(|p| !p.starts_with('-') && !p.contains('='))?)
    } else {
        base
    };
    if let Some((_, lang)) = lookup_pair(INTERP_LANGS, interp) {
        return Some(lang);
    }
    if interp.len() > 8 && interp[..8].eq_ignore_ascii_case("python3.") {
        return Some("python");
    }
    None
}

#[inline(never)]
fn abs_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p.to_path_buf()
    }
}

fn home_scripts_dir() -> Option<PathBuf> {
    let h = env_var_nonempty("HOME").or_else(|| env_var_nonempty("USERPROFILE"))?;
    Some(scripts_sub(Path::new(&h)))
}

#[inline(never)]
fn global_scripts_dir() -> PathBuf {
    let p = env_var_nonempty("DAKUN_SCRIPTS_DIR")
        .map(PathBuf::from)
        .or_else(home_scripts_dir)
        .unwrap_or_else(|| scripts_sub(Path::new(".")));
    abs_path(&p)
}

#[cfg(unix)]
#[inline(never)]
fn dev_ino(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

#[inline(never)]
fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        let (mut a, mut b) = (a, b);
        while a != b {
            if let (Some(ia), Some(ib)) = (dev_ino(a), dev_ino(b)) {
                return ia == ib;
            }
            if a.file_name() != b.file_name() {
                return false;
            }
            let (Some(pa), Some(pb)) = (a.parent(), b.parent()) else {
                return false;
            };
            a = pa;
            b = pb;
        }
        true
    }
    #[cfg(not(unix))]
    {
        if a == b {
            return true;
        }
        let norm = |p: &Path| -> String {
            let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| abs_path(p));
            let s = path_str(&resolved).replace('/', "\\");
            s.strip_prefix(r"\\?\")
                .unwrap_or(&s)
                .trim_end_matches('\\')
                .to_lowercase()
        };
        norm(a) == norm(b)
    }
}

fn is_excluded_local_dir(cand: &Path, global: &Path) -> bool {
    same_dir(cand, global) || home_scripts_dir().is_some_and(|h| same_dir(cand, &h))
}

#[inline(never)]
fn find_local_dir(for_save: bool) -> Option<PathBuf> {
    let global = global_scripts_dir();
    let cwd = std::env::current_dir().ok()?;
    let mut dir = cwd.as_path();
    let chosen = loop {
        let cand = scripts_sub(dir);
        if cand.is_dir() && !is_excluded_local_dir(&cand, &global) {
            return Some(cand);
        }
        if dir.join(".git").exists() {
            break cand;
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break scripts_sub(&cwd),
        }
    };
    (for_save && !is_excluded_local_dir(&chosen, &global)).then_some(chosen)
}

#[inline(never)]
fn now_iso8601() -> String {
    #[cfg(unix)]
    let secs = {
        unsafe extern "C" {
            fn time(t: *mut i64) -> i64;
        }
        let t = unsafe { time(std::ptr::null_mut()) };
        if t > 0 { t as u64 } else { 0 }
    };
    #[cfg(target_os = "windows")]
    let secs = crate::winapi::unix_time_secs();
    #[cfg(not(any(unix, target_os = "windows")))]
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let days = (secs / 86400) as i64;
    let tod = secs % 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = (if m <= 2 { y + 1 } else { y }).max(0) as u64;

    let mut b = *b"0000-00-00T00:00:00Z";
    let vals = [
        (y / 100) as u8,
        (y % 100) as u8,
        m as u8,
        d as u8,
        (tod / 3600) as u8,
        ((tod % 3600) / 60) as u8,
        (tod % 60) as u8,
    ];
    for (idx, off) in [0usize, 2, 5, 8, 11, 14, 17].iter().enumerate() {
        let v = vals[idx];
        b[*off] = b'0' + (v / 10) % 10;
        b[*off + 1] = b'0' + v % 10;
    }
    unsafe { String::from_utf8_unchecked(b.to_vec()) }
}

#[inline(never)]
fn read_meta(entry_dir: &Path) -> Result<Value, String> {
    json::parse(&read_text(&entry_dir.join("meta.json"))?)
}

#[inline(never)]
fn write_meta(entry_dir: &Path, meta: &Value) -> Result<(), String> {
    let mut content = meta.to_pretty_string();
    content.push('\n');
    write_bytes(&entry_dir.join("meta.json"), content.as_bytes())
}

#[inline(never)]
fn set_obj_field(val: &mut Value, key: &str, new_val: Value) {
    if let Value::Object(entries) = val {
        for (k, v) in entries.iter_mut() {
            if k == key {
                *v = new_val;
                return;
            }
        }
        entries.push((key.to_string(), new_val));
    }
}

#[inline(never)]
fn load_from_root(
    root: &Path,
    name: &str,
    scope: &'static str,
) -> Result<Option<(&'static str, PathBuf, PathBuf, Value)>, String> {
    let entry_dir = abs_path(&root.join(name));
    if !entry_dir.join("meta.json").is_file() {
        return Ok(None);
    }
    let meta = read_meta(&entry_dir)?;
    let lang = meta_str(&meta, "lang").ok_or_else(|| "corrupt meta.json".to_string())?;
    let (_, ext) = lang_ext(lang)?;
    let sp = script_file(&entry_dir, ext);
    if !sp.is_file() {
        return Err(err_q("script body missing for", name));
    }
    Ok(Some((scope, entry_dir, sp, meta)))
}

#[inline(never)]
fn resolve_script(name: &str) -> Result<(&'static str, PathBuf, PathBuf, Value), String> {
    if let Some(local_root) = find_local_dir(false) {
        if let Some(found) = load_from_root(&local_root, name, "local")? {
            return Ok(found);
        }
    }
    if let Some(found) = load_from_root(&global_scripts_dir(), name, "global")? {
        return Ok(found);
    }
    Err(err_q("script not found:", name))
}

fn parse_timeout(args: &Args) -> Result<Option<u64>, String> {
    let Some(v) = args.opt("timeout") else {
        return Ok(None);
    };
    let n = v
        .parse::<u64>()
        .map_err(|_| "invalid integer for --timeout".to_string())?;
    if n == 0 {
        return Err("--timeout must be at least 1 second".to_string());
    }
    Ok(Some(n))
}

#[inline(never)]
fn arg_env_name(aname: &str) -> String {
    let mut ek = String::with_capacity(10 + aname.len());
    ek.push_str("DAKUN_ARG_");
    for ch in aname.chars() {
        ek.push(if ch == '-' {
            '_'
        } else {
            ch.to_ascii_uppercase()
        });
    }
    ek
}

fn dot_sibling(base: &Path, name: &str, tag: &str, pid: &str) -> PathBuf {
    let mut s = String::with_capacity(name.len() + tag.len() + pid.len() + 1);
    s.push('.');
    s.push_str(name);
    s.push_str(tag);
    s.push_str(pid);
    base.join(s)
}

fn stage_and_swap(
    base_dir: &Path,
    name: &str,
    ext: &str,
    body: &[u8],
    meta: &Value,
    exists: bool,
) -> Result<(), String> {
    std::fs::create_dir_all(base_dir).map_err(|_| "cannot create scripts directory".to_string())?;
    let pid = crate::cli::get_pid().to_string();
    let tmp_dir = dot_sibling(base_dir, name, ".tmp.", &pid);
    let _ = rm_dir(&tmp_dir);
    std::fs::create_dir(&tmp_dir).map_err(|_| "cannot create temp directory".to_string())?;

    let ok = write_bytes(&script_file(&tmp_dir, ext), body).is_ok()
        && write_meta(&tmp_dir, meta).is_ok()
        && {
            let entry_dir = base_dir.join(name);
            if exists {
                let bak = dot_sibling(base_dir, name, ".bak.", &pid);
                let _ = rm_dir(&bak);
                if rename_dir(&entry_dir, &bak) {
                    if rename_dir(&tmp_dir, &entry_dir) {
                        let _ = rm_dir(&bak);
                        true
                    } else {
                        let _ = rename_dir(&bak, &entry_dir);
                        false
                    }
                } else {
                    false
                }
            } else {
                rename_dir(&tmp_dir, &entry_dir)
            }
        };
    if !ok {
        let _ = rm_dir(&tmp_dir);
        return Err("cannot write or replace script".to_string());
    }
    Ok(())
}

// --- save ---

fn cmd_save(args: &Args) -> Result<(), String> {
    let mut name: Option<&str> = None;
    let mut stdin_src = false;
    for p in &args.positionals {
        if p == "-" {
            stdin_src = true;
        } else if name.is_none() {
            name = Some(p.as_str());
        } else {
            return Err(err_q("unexpected argument", p));
        }
    }
    let name = name.ok_or_else(|| "missing required argument <name>".to_string())?;
    validate_name(name)?;

    let file_src = args.opt("file");
    let body = match (file_src, args.opt("body"), stdin_src) {
        (Some(p), None, false) => read_input_string(Some(p))?,
        (None, Some(b), false) => b.to_string(),
        (None, None, true) => read_input_string(None)?,
        _ => return Err("provide one of --file <path>, --body \"...\", or -".to_string()),
    };
    if body.is_empty() {
        return Err("script body is empty".to_string());
    }
    let timeout = parse_timeout(args)?;

    let mut arg_vals: Vec<Value> = Vec::new();
    for (k, v) in &args.flags {
        if k != "arg" {
            continue;
        }
        let (aname, def) = match v.split_once('=') {
            Some((a, d)) => (a, Some(d)),
            None => (v.as_str(), None),
        };
        validate_arg_name(aname)?;
        let env_name = arg_env_name(aname);
        if arg_vals
            .iter()
            .any(|x| meta_str(x, "name").is_some_and(|n| arg_env_name(n) == env_name))
        {
            return Err(err_q("duplicate --arg", aname));
        }
        let mut ao = Obj::new();
        ao.s("name", aname);
        ao.val("default", def.map(Value::str_val).unwrap_or(Value::Null));
        ao.val("required", Value::Bool(def.is_none()));
        arg_vals.push(Value::Object(ao.0));
    }

    let raw_lang = args
        .opt("lang")
        .or_else(|| infer_lang(file_src, &body))
        .ok_or_else(|| "cannot infer --lang; pass --lang".to_string())?;
    let (lang, ext) = lang_ext(raw_lang)?;

    let local = args.has("local");
    let base_dir = if local {
        find_local_dir(true).ok_or_else(|| "cannot determine local scripts dir".to_string())?
    } else {
        global_scripts_dir()
    };
    let entry_dir = base_dir.join(name);
    let exists = entry_dir.exists();
    let mut prev = if exists {
        if !args.has("force") {
            return Err(err_q("script already exists (use --force):", name));
        }
        read_meta(&entry_dir).ok()
    } else {
        None
    };

    let now = now_iso8601();
    let mut m = Obj::new();
    m.s("name", name);
    m.s("lang", lang);
    m.s("desc", args.opt("desc").unwrap_or(""));
    m.val("args", Value::Array(arg_vals));
    m.val("timeout", timeout.map(Value::uint).unwrap_or(Value::Null));
    m.take(&mut prev, "created", Value::String(now.clone()));
    m.val("updated", Value::String(now));
    m.val("sha256", Value::String(to_hex(&sha256(body.as_bytes()))));
    m.take(&mut prev, "runs", Value::uint(0));
    m.take(&mut prev, "last_run", Value::Null);
    m.take(&mut prev, "last_exit_code", Value::Null);
    let meta = Value::Object(m.0);

    stage_and_swap(&base_dir, name, ext, body.as_bytes(), &meta, exists)?;

    let mut out = Obj::new();
    out.val("ok", Value::Bool(true));
    out.s("scope", if local { "local" } else { "global" });
    out.path("path", &script_file(&entry_dir, ext));
    out.extend_obj(meta);
    out.print(args);
    Ok(())
}

// --- run ---

fn cmd_run(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "name")?;
    validate_name(name)?;
    let timeout_override = parse_timeout(args)?;

    let (_, entry_dir, script_path, mut meta) = resolve_script(name)?;
    let lang = meta_str(&meta, "lang").unwrap_or("sh");
    let mut cmd_slice = Vec::new();
    if lang == "cmd" {
        #[cfg(target_os = "windows")]
        cmd_slice.push(path_str(&script_path));
        #[cfg(not(target_os = "windows"))]
        return Err("cmd scripts are only supported on Windows".to_string());
    } else {
        let (interp, interp_args) = resolve_interpreter(lang)?;
        cmd_slice.push(path_str(&abs_path(Path::new(&interp))));
        for &a in interp_args {
            cmd_slice.push(a.to_string());
        }
        cmd_slice.push(path_str(&script_path));
    }

    let declared = meta.get("args").and_then(|v| v.as_array()).unwrap_or(&[]);
    let mut kv: Vec<(&str, &str)> = Vec::new();
    let mut extra: Vec<&str> = Vec::new();
    for (fk, fv) in &args.flags {
        if fk == "arg" {
            let (k, v) = fv
                .split_once('=')
                .ok_or_else(|| "invalid --arg (expected key=value)".to_string())?;
            kv.push((k, v));
        }
    }
    for (idx, p) in args.positionals.iter().enumerate().skip(1) {
        if !declared.is_empty() && idx < args.literal_start {
            if let Some((k, v)) = p.split_once('=') {
                kv.push((k, v));
                continue;
            }
        }
        extra.push(p.as_str());
    }

    let mut env_pairs: Vec<(String, String)> = Vec::new();
    if declared.is_empty() {
        for &(k, v) in &kv {
            validate_arg_name(k)?;
            env_pairs.push((arg_env_name(k), v.to_string()));
        }
    } else {
        for &(k, _) in &kv {
            if !declared.iter().any(|a| meta_str(a, "name") == Some(k)) {
                return Err(err_q("unknown arg", k));
            }
        }
        for spec in declared {
            let Some(aname) = meta_str(spec, "name") else {
                continue;
            };
            let val = kv
                .iter()
                .rfind(|&&(k, _)| k == aname)
                .map(|&(_, v)| v)
                .or_else(|| meta_str(spec, "default"))
                .ok_or_else(|| err_q("missing required arg", aname))?;
            env_pairs.push((arg_env_name(aname), val.to_string()));
            cmd_slice.push(val.to_string());
        }
    }
    for a in extra {
        cmd_slice.push(a.to_string());
    }

    let saved_timeout = meta
        .get("timeout")
        .and_then(|v| v.as_f64())
        .filter(|n| *n > 0.0)
        .map(|n| n as u64);
    let timeout_sec = timeout_override.or(saved_timeout).unwrap_or(60);

    let outcome = run_with_timeout(&cmd_slice, timeout_sec, args.opt("cwd"), &env_pairs)?;

    let runs = meta.get("runs").and_then(|v| v.as_f64()).unwrap_or(0.0) + 1.0;
    set_obj_field(&mut meta, "runs", Value::Number(runs));
    set_obj_field(&mut meta, "last_run", Value::String(now_iso8601()));
    set_obj_field(&mut meta, "last_exit_code", Value::int(outcome.exit_code as i64));
    let _ = write_meta(&entry_dir, &meta);

    let trimmed = outcome.stdout.trim();
    let parsed_result = (!trimmed.is_empty()).then(|| json::parse(trimmed).ok()).flatten();
    print_run_outcome(Some(name), &outcome, timeout_sec, parsed_result, !args.has("minify"))
}

fn resolve_interpreter(lang: &str) -> Result<(String, &'static [&'static str]), String> {
    let found: Option<(String, &'static [&'static str])> = match lang {
        "sh" => {
            #[cfg(unix)]
            {
                Path::new("/bin/sh")
                    .is_file()
                    .then(|| "/bin/sh".to_string())
                    .or_else(|| resolve_tool("sh"))
                    .map(|p| (p, &[][..]))
            }
            #[cfg(not(unix))]
            find_git_bash_exe("sh.exe")
        }
        "bash" => {
            #[cfg(unix)]
            {
                resolve_tool("bash")
                    .or_else(|| Path::new("/bin/bash").is_file().then(|| "/bin/bash".to_string()))
                    .map(|p| (p, &[][..]))
            }
            #[cfg(not(unix))]
            find_git_bash_exe("bash.exe")
        }
        "python" => {
            let mut res = None;
            for cand in ["python3", "python"] {
                if let Some(p) = resolve_tool(cand) {
                    #[cfg(target_os = "windows")]
                    if is_windows_apps_stub(&p) {
                        continue;
                    }
                    res = Some((p, &[][..]));
                    break;
                }
            }
            res.or_else(|| resolve_tool("py").map(|p| (p, &["-3"][..])))
        }
        "node" => resolve_tool("node").map(|p| (p, &[][..])),
        "pwsh" => {
            let p = resolve_tool("pwsh").map(|p| (p, &["-NoProfile", "-File"][..]));
            #[cfg(target_os = "windows")]
            let p = p.or_else(|| {
                resolve_tool("powershell")
                    .map(|p| (p, &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"][..]))
            });
            p
        }
        "cmd" => return Err("cmd scripts are only supported on Windows".to_string()),
        _ => return Err("unsupported script language".to_string()),
    };
    found.ok_or_else(|| err_q("cannot find interpreter for", lang))
}

#[cfg(target_os = "windows")]
fn is_windows_apps_stub(path: &str) -> bool {
    path.replace('/', "\\")
        .to_ascii_lowercase()
        .contains("\\windowsapps\\")
}

#[cfg(not(unix))]
fn find_git_bash_exe(exe_name: &str) -> Option<(String, &'static [&'static str])> {
    if let Some(path_var) = env_var_nonempty("PATH") {
        for dir in path_var.split(';') {
            if dir.is_empty() || dir.to_ascii_lowercase().contains("\\system32") {
                continue;
            }
            let cand = Path::new(dir).join(exe_name);
            if cand.is_file() {
                return Some((path_str(&cand), &[]));
            }
        }
    }
    if let Some(git_path) = resolve_tool("git") {
        if let Some(git_root) = Path::new(&git_path).parent().and_then(|p| p.parent()) {
            for sub in ["bin", "usr\\bin"] {
                let cand = git_root.join(sub).join(exe_name);
                if cand.is_file() {
                    return Some((path_str(&cand), &[]));
                }
            }
        }
    }
    let mut dirs = vec![
        PathBuf::from(r"C:\Program Files\Git\bin"),
        PathBuf::from(r"C:\Program Files\Git\usr\bin"),
        PathBuf::from(r"C:\Program Files (x86)\Git\bin"),
        PathBuf::from(r"C:\Program Files (x86)\Git\usr\bin"),
    ];
    if let Some(local_app) = env_var_nonempty("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&local_app).join(r"Programs\Git\bin"));
        dirs.push(PathBuf::from(&local_app).join(r"Programs\Git\usr\bin"));
    }
    for d in dirs {
        let cand = d.join(exe_name);
        if cand.is_file() {
            return Some((path_str(&cand), &[]));
        }
    }
    None
}

// --- list ---

#[inline(never)]
fn scan_dir(dir: &Path, scope: &'static str, rows: &mut Vec<Value>, skip_existing: bool) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd {
        let Ok(entry) = entry else { continue };
        if entry.file_name().to_str().is_none_or(|n| n.starts_with('.')) {
            continue;
        }
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Ok(mut meta) = read_meta(&p) else { continue };
        let Some(name) = meta_str(&meta, "name") else {
            continue;
        };
        if skip_existing {
            if let Some(existing) = rows.iter_mut().find(|v| meta_str(v, "name") == Some(name)) {
                set_obj_field(existing, "shadows_global", Value::Bool(true));
                continue;
            }
        }
        let Some((_, ext)) = meta_str(&meta, "lang").and_then(|l| lang_ext(l).ok()) else {
            continue;
        };
        if let Value::Object(ref mut entries) = meta {
            entries.retain(|(k, _)| {
                matches!(k.as_str(), "name" | "lang" | "desc" | "args" | "updated" | "runs")
            });
            entries.push(("scope".to_string(), Value::str_val(scope)));
            entries.push((
                "path".to_string(),
                Value::String(path_str(&abs_path(&script_file(&p, ext)))),
            ));
        }
        rows.push(meta);
    }
}

fn cmd_list(args: &Args) -> Result<(), String> {
    let only_local = args.has("local");
    let only_global = args.has("global");
    if only_local && only_global {
        return Err("cannot specify both --local and --global".to_string());
    }

    let local_dir = find_local_dir(false);
    let global_dir = global_scripts_dir();

    let mut rows: Vec<Value> = Vec::new();
    if !only_global {
        if let Some(ref ld) = local_dir {
            scan_dir(ld, "local", &mut rows, false);
        }
    }
    if only_local {
        for v in &mut rows {
            if let Some(n) = meta_str(v, "name") {
                if global_dir.join(n).join("meta.json").is_file() {
                    set_obj_field(v, "shadows_global", Value::Bool(true));
                }
            }
        }
    } else {
        scan_dir(&global_dir, "global", &mut rows, !only_global);
    }

    for i in 1..rows.len() {
        let mut j = i;
        while j > 0 && meta_str(&rows[j - 1], "name") > meta_str(&rows[j], "name") {
            rows.swap(j - 1, j);
            j -= 1;
        }
    }

    let mut shadowed = Vec::new();
    for v in &rows {
        if matches!(v.get("shadows_global"), Some(Value::Bool(true))) {
            if let Some(n) = meta_str(v, "name") {
                shadowed.push(Value::str_val(n));
            }
        }
    }

    let mut top = Obj::new();
    top.val(
        "local_dir",
        local_dir
            .as_ref()
            .map(|p| Value::String(path_str(p)))
            .unwrap_or(Value::Null),
    );
    top.path("global_dir", &global_dir);
    top.val("count", Value::uint(rows.len() as u64));
    if !shadowed.is_empty() {
        top.val("shadowed", Value::Array(shadowed));
    }
    top.val("scripts", Value::Array(rows));
    top.print(args);
    Ok(())
}

// --- show & rm ---

fn cmd_show(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "name")?;
    validate_name(name)?;
    let (scope, _, sp, meta) = resolve_script(name)?;
    let body = read_text(&sp)?;

    let mut out = Obj::new();
    out.s("scope", scope);
    out.path("path", &sp);
    out.extend_obj(meta);
    out.val("body", Value::String(body));
    out.print(args);
    Ok(())
}

fn cmd_rm(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "name")?;
    validate_name(name)?;
    let local = args.has("local");
    let local_dir = find_local_dir(false).map(|r| r.join(name)).filter(|d| d.is_dir());
    let (scope, target_dir) = if local {
        ("local", local_dir.ok_or_else(|| err_q("local script not found:", name))?)
    } else {
        let d = global_scripts_dir().join(name);
        if d.is_dir() {
            ("global", d)
        } else if local_dir.is_some() {
            return Err(err_q("global script not found (use --local):", name));
        } else {
            return Err(err_q("script not found:", name));
        }
    };

    rm_dir(&target_dir)?;
    let mut out = Obj::new();
    out.val("ok", Value::Bool(true));
    out.s("removed", name);
    out.s("scope", scope);
    out.path("path", &target_dir);
    out.print(args);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_name_rejects_traversal_and_windows_reserved() {
        for ok in ["a", "greet", "my_script-1", "com0", "con1", "null"] {
            assert!(validate_name(ok).is_ok(), "expected valid: {ok}");
        }
        for bad in [
            "",
            ".hidden",
            "-dash",
            "Upper",
            "../evil",
            "a/b",
            "a\\b",
            "con",
            "prn",
            "aux",
            "nul",
            "com1",
            "com9",
            "lpt1",
            "lpt9",
        ] {
            assert!(validate_name(bad).is_err(), "expected invalid: {bad}");
        }
        assert!(validate_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn infer_lang_from_extension_and_shebang() {
        assert_eq!(infer_lang(Some("foo.py"), ""), Some("python"));
        assert_eq!(infer_lang(Some("foo.CMD"), ""), Some("cmd"));
        assert_eq!(infer_lang(None, "#!/usr/bin/env python3.12\nprint(1)\n"), Some("python"));
        assert_eq!(infer_lang(None, "#!/bin/bash\necho hi\n"), Some("bash"));
        assert_eq!(infer_lang(None, "echo hi\n"), None);
    }

    #[test]
    fn arg_env_name_normalizes_case_and_hyphens() {
        assert_eq!(arg_env_name("foo-bar"), "DAKUN_ARG_FOO_BAR");
        assert_eq!(arg_env_name("foo-bar"), arg_env_name("foo_bar"));
        assert_eq!(arg_env_name("who"), arg_env_name("Who"));
    }
}
