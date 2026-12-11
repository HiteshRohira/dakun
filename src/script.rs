//! Domain 9: Saved Scripts (~/.dakun/scripts & ./.dakun/scripts).
//! Lets an AI agent save a reusable script once and run it by name with declared args,
//! hard timeouts, and automatic JSON stdout parsing.

use crate::cli::{Args, env_var_nonempty, print_help, print_json, read_input_string};
use crate::crypto::{sha256, to_hex};
use crate::envmgr::resolve_tool;
use crate::json::{self, Value};
use crate::ops::{print_run_outcome, run_with_timeout};
#[cfg(not(target_os = "windows"))]
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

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

const SEP: char = if cfg!(target_os = "windows") { '\\' } else { '/' };

static TMP_SEQ: AtomicU32 = AtomicU32::new(0);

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
        _ => Err(own("unknown script subcommand (try 'dakun script help')")),
    }
}

struct Obj(Vec<(String, Value)>);

impl Obj {
    fn new() -> Self {
        Self(Vec::new())
    }
    #[inline(never)]
    fn val(&mut self, k: &str, v: Value) {
        self.0.push((own(k), v));
    }
    #[inline(never)]
    fn s(&mut self, k: &str, v: &str) {
        self.val(k, Value::String(own(v)));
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
    fn push_stats(&mut self, st: (u64, Value, Value)) {
        self.val("runs", Value::uint(st.0));
        self.val("last_run", st.1);
        self.val("last_exit_code", st.2);
    }
    #[inline(never)]
    fn print(self, args: &Args) {
        print_json(&Value::Object(self.0), !args.has("minify"));
    }
}

#[inline(never)]
fn own(s: &str) -> String {
    s.to_string()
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
fn join2(dir: &str, sub: &str) -> String {
    let mut s = String::with_capacity(dir.len() + sub.len() + 1);
    s.push_str(dir);
    if !s.is_empty() && !s.ends_with(['/', '\\']) {
        s.push(SEP);
    }
    s.push_str(sub);
    s
}

fn trim_trailing_sep(p: &str) -> &str {
    let b = p.as_bytes();
    let mut end = b.len();
    while end > 1 && matches!(b[end - 1], b'/' | b'\\') {
        if cfg!(target_os = "windows") && end == 3 && b[1] == b':' {
            break;
        }
        end -= 1;
    }
    &p[..end]
}

#[inline(never)]
fn parent_of(p: &str) -> Option<&str> {
    let t = trim_trailing_sep(p);
    let pos = t.rfind(['/', '\\'])?;
    if pos == 0 {
        return (t.len() > 1).then_some(&t[..1]);
    }
    if cfg!(target_os = "windows") && pos == 2 && t.as_bytes()[1] == b':' {
        return (t.len() > 3).then_some(&t[..3]);
    }
    Some(&t[..pos])
}

fn last_component(s: &str) -> &str {
    let t = trim_trailing_sep(s);
    t.rsplit(['/', '\\']).next().unwrap_or(t)
}

fn is_abs(p: &str) -> bool {
    let b = p.as_bytes();
    if cfg!(target_os = "windows") {
        b.first().is_some_and(|&c| c == b'\\' || c == b'/')
            || (b.len() >= 3 && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
    } else {
        b.first() == Some(&b'/')
    }
}

#[inline(never)]
fn cur_dir() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

#[inline(never)]
fn abs_path(p: &str) -> String {
    if is_abs(p) {
        own(p)
    } else if let Some(cwd) = cur_dir() {
        join2(&cwd, p)
    } else {
        own(p)
    }
}

fn is_file_p(p: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::is_existing_file(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Path::new(p).is_file()
    }
}

fn is_dir_p(p: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::is_existing_dir(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Path::new(p).is_dir()
    }
}

fn exists_p(p: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::path_exists(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Path::new(p).exists()
    }
}

#[inline(never)]
fn has_meta(dir: &str) -> bool {
    is_file_p(&join2(dir, "meta.json"))
}

fn meta_str<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

#[inline(never)]
fn script_file(dir: &str, ext: &str) -> String {
    let mut s = String::with_capacity(dir.len() + ext.len() + 8);
    s.push_str(dir);
    if !s.ends_with(['/', '\\']) {
        s.push(SEP);
    }
    s.push_str("script.");
    s.push_str(ext);
    s
}

#[inline(never)]
fn scripts_sub(base: &str) -> String {
    join2(&join2(base, ".dakun"), "scripts")
}

#[inline(never)]
fn read_text(p: &str) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|_| own("cannot read file"))
}

fn write_raw(p: &str, data: &[u8]) -> bool {
    std::fs::write(p, data).is_ok()
}

fn rm_file(p: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = crate::winapi::delete_file(p);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::fs::remove_file(p);
    }
}

#[inline(never)]
fn rm_dir(p: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::remove_dir_all(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::remove_dir_all(p).is_ok()
    }
}

fn mk_dir(p: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::create_dir(p)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::create_dir(p).is_ok()
    }
}

#[inline(never)]
fn move_path(a: &str, b: &str, replace: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::winapi::move_file(a, b, replace)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = replace;
        std::fs::rename(a, b).is_ok()
    }
}

#[inline(never)]
fn write_json_atomic(dir: &str, file: &str, val: &Value) -> bool {
    let mut content = val.to_pretty_string();
    content.push('\n');
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = crate::cli::get_pid();
    let mut tmp_name = String::with_capacity(file.len() + 24);
    tmp_name.push('.');
    tmp_name.push_str(file);
    tmp_name.push_str(".tmp.");
    tmp_name.push_str(&pid.to_string());
    tmp_name.push('.');
    tmp_name.push_str(&seq.to_string());
    let tmp = join2(dir, &tmp_name);
    let dst = join2(dir, file);
    if !write_raw(&tmp, content.as_bytes()) || !move_path(&tmp, &dst, true) {
        rm_file(&tmp);
        return false;
    }
    true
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
        .ok_or_else(|| own("unsupported --lang (expected sh, bash, python, node, pwsh, or cmd)"))
}

fn infer_lang(file_src: Option<&str>, body: &str) -> Option<&'static str> {
    if let Some(ext) = file_src.and_then(|p| last_component(p).rsplit_once('.').map(|x| x.1)) {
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

fn home_scripts_dir() -> Option<String> {
    let h = env_var_nonempty("HOME").or_else(|| env_var_nonempty("USERPROFILE"))?;
    Some(scripts_sub(&h))
}

#[inline(never)]
fn global_scripts_dir() -> String {
    let p = env_var_nonempty("DAKUN_SCRIPTS_DIR")
        .or_else(home_scripts_dir)
        .unwrap_or_else(|| scripts_sub("."));
    abs_path(&p)
}

fn dir_id(p: &str) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::path_file_id(p)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = p;
        None
    }
}

#[inline(never)]
fn same_dir(mut a: &str, mut b: &str) -> bool {
    loop {
        a = trim_trailing_sep(a);
        b = trim_trailing_sep(b);
        let eq = if cfg!(target_os = "windows") {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        };
        if eq {
            return true;
        }
        if let (Some(ia), Some(ib)) = (dir_id(a), dir_id(b)) {
            return ia == ib;
        }
        let na = last_component(a);
        let nb = last_component(b);
        let name_eq = if cfg!(target_os = "windows") {
            na.eq_ignore_ascii_case(nb)
        } else {
            na == nb
        };
        if !name_eq {
            return false;
        }
        let (Some(pa), Some(pb)) = (parent_of(a), parent_of(b)) else {
            return false;
        };
        a = pa;
        b = pb;
    }
}

fn is_excluded_local_dir(cand: &str, global: &str) -> bool {
    same_dir(cand, global) || home_scripts_dir().is_some_and(|h| same_dir(cand, &h))
}

#[inline(never)]
fn find_local_dir(for_save: bool) -> Option<String> {
    let global = global_scripts_dir();
    let cwd = cur_dir()?;
    let mut dir = cwd.as_str();
    let chosen = loop {
        let cand = scripts_sub(dir);
        if is_dir_p(&cand) && !is_excluded_local_dir(&cand, &global) {
            return Some(cand);
        }
        if exists_p(&join2(dir, ".git")) {
            break cand;
        }
        match parent_of(dir) {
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
    let pairs: [(usize, u64); 7] = [
        (0, y / 100),
        (2, y % 100),
        (5, m),
        (8, d),
        (11, tod / 3600),
        (14, (tod % 3600) / 60),
        (17, tod % 60),
    ];
    for (off, v) in pairs {
        b[off] = b'0' + ((v / 10) % 10) as u8;
        b[off + 1] = b'0' + (v % 10) as u8;
    }
    unsafe { String::from_utf8_unchecked(b.to_vec()) }
}

#[inline(never)]
fn read_json_file(entry_dir: &str, file: &str) -> Result<Value, String> {
    json::parse(&read_text(&join2(entry_dir, file))?)
}

#[inline(never)]
fn read_stats(entry_dir: &str, meta: Option<&Value>) -> (u64, Value, Value) {
    let parsed = read_json_file(entry_dir, "stats.json").ok();
    let src = parsed.as_ref().or(meta);
    let runs = src
        .and_then(|v| v.get("runs"))
        .and_then(|v| v.as_f64())
        .filter(|n| *n >= 0.0)
        .map(|n| n as u64)
        .unwrap_or(0);
    let last_run = src
        .and_then(|v| v.get("last_run"))
        .cloned()
        .unwrap_or(Value::Null);
    let last_exit = src
        .and_then(|v| v.get("last_exit_code"))
        .cloned()
        .unwrap_or(Value::Null);
    (runs, last_run, last_exit)
}

fn build_stats_obj(st: (u64, Value, Value)) -> Value {
    let mut o = Obj::new();
    o.push_stats(st);
    Value::Object(o.0)
}

#[inline(never)]
fn update_stats_if_unchanged(
    entry_dir: &str,
    orig_sha: Option<&str>,
    orig_lang: &str,
    exit_code: i32,
) {
    let Ok(fresh) = read_json_file(entry_dir, "meta.json") else {
        return;
    };
    if meta_str(&fresh, "sha256") != orig_sha || meta_str(&fresh, "lang") != Some(orig_lang) {
        return;
    }
    let (runs, _, _) = read_stats(entry_dir, Some(&fresh));
    let stats = build_stats_obj((
        runs + 1,
        Value::String(now_iso8601()),
        Value::int(exit_code as i64),
    ));
    let _ = write_json_atomic(entry_dir, "stats.json", &stats);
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
        entries.push((own(key), new_val));
    }
}

#[inline(never)]
fn load_from_root(
    root: &str,
    name: &str,
    scope: &'static str,
) -> Result<Option<(&'static str, String, String, Value)>, String> {
    let entry_dir = abs_path(&join2(root, name));
    if !has_meta(&entry_dir) {
        return Ok(None);
    }
    let meta = read_json_file(&entry_dir, "meta.json")?;
    let lang = meta_str(&meta, "lang").ok_or_else(|| own("corrupt meta.json"))?;
    let (_, ext) = lang_ext(lang)?;
    let sp = script_file(&entry_dir, ext);
    if !is_file_p(&sp) {
        return Err(err_q("script body missing for", name));
    }
    Ok(Some((scope, entry_dir, sp, meta)))
}

#[inline(never)]
fn resolve_script(name: &str) -> Result<(&'static str, String, String, Value), String> {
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

#[inline(never)]
fn parse_timeout(args: &Args) -> Result<Option<u64>, String> {
    let Some(v) = args.opt("timeout") else {
        return Ok(None);
    };
    let n = v
        .parse::<u64>()
        .map_err(|_| own("invalid integer for --timeout"))?;
    if n == 0 {
        return Err(own("--timeout must be at least 1 second"));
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

#[inline(never)]
fn dot_sibling(base: &str, name: &str, tag: &str, pid: &str) -> String {
    let mut s = String::with_capacity(base.len() + name.len() + tag.len() + pid.len() + 2);
    s.push_str(base);
    if !s.ends_with(['/', '\\']) {
        s.push(SEP);
    }
    s.push('.');
    s.push_str(name);
    s.push_str(tag);
    s.push_str(pid);
    s
}

#[inline(never)]
fn stage_and_swap(
    base_dir: &str,
    name: &str,
    ext: &str,
    body: &[u8],
    meta: &Value,
    stats: Option<&Value>,
    exists: bool,
) -> Result<(), String> {
    if std::fs::create_dir_all(base_dir).is_err() {
        return Err(own("cannot create scripts directory"));
    }
    let pid = crate::cli::get_pid().to_string();
    let tmp_dir = dot_sibling(base_dir, name, ".tmp.", &pid);
    let _ = rm_dir(&tmp_dir);
    if !mk_dir(&tmp_dir) {
        return Err(own("cannot create temp directory"));
    }

    let mut ok = write_raw(&script_file(&tmp_dir, ext), body)
        && write_json_atomic(&tmp_dir, "meta.json", meta)
        && stats.is_none_or(|st| write_json_atomic(&tmp_dir, "stats.json", st));
    if ok {
        let entry_dir = join2(base_dir, name);
        if exists {
            let bak = dot_sibling(base_dir, name, ".bak.", &pid);
            let _ = rm_dir(&bak);
            ok = move_path(&entry_dir, &bak, false) && {
                if move_path(&tmp_dir, &entry_dir, false) {
                    let _ = rm_dir(&bak);
                    true
                } else {
                    let _ = move_path(&bak, &entry_dir, false);
                    false
                }
            };
        } else {
            ok = move_path(&tmp_dir, &entry_dir, false);
        }
    }
    if !ok {
        let _ = rm_dir(&tmp_dir);
        return Err(own("cannot write or replace script"));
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
    let name = name.ok_or_else(|| own("missing required argument <name>"))?;
    validate_name(name)?;
    let timeout = parse_timeout(args)?;

    let file_src = args.opt("file");
    let body = match (file_src, args.opt("body"), stdin_src) {
        (Some(p), None, false) => read_input_string(Some(p))?,
        (None, Some(b), false) => own(b),
        (None, None, true) => read_input_string(None)?,
        _ => return Err(own("provide one of --file <path>, --body \"...\", or -")),
    };
    if body.is_empty() {
        return Err(own("script body is empty"));
    }
    let raw_lang = args
        .opt("lang")
        .or_else(|| infer_lang(file_src, &body))
        .ok_or_else(|| own("cannot infer --lang; pass --lang"))?;
    let (lang, ext) = lang_ext(raw_lang)?;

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

    let local = args.has("local");
    let base_dir = if local {
        find_local_dir(true).ok_or_else(|| own("cannot determine local scripts dir"))?
    } else {
        global_scripts_dir()
    };
    let entry_dir = join2(&base_dir, name);
    let exists = exists_p(&entry_dir);
    let mut prev = if exists {
        if !args.has("force") {
            return Err(err_q("script already exists (use --force):", name));
        }
        read_json_file(&entry_dir, "meta.json").ok()
    } else {
        None
    };
    let prev_stats = if exists {
        read_stats(&entry_dir, prev.as_ref())
    } else {
        (0, Value::Null, Value::Null)
    };
    let keep_stats = exists && (prev_stats.0 > 0 || is_file_p(&join2(&entry_dir, "stats.json")));
    let stats_val = keep_stats.then(|| build_stats_obj(prev_stats.clone()));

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
    let meta = Value::Object(m.0);

    stage_and_swap(
        &base_dir,
        name,
        ext,
        body.as_bytes(),
        &meta,
        stats_val.as_ref(),
        exists,
    )?;

    let mut out = Obj::new();
    out.val("ok", Value::Bool(true));
    out.s("scope", if local { "local" } else { "global" });
    out.val("path", Value::String(script_file(&entry_dir, ext)));
    out.extend_obj(meta);
    out.push_stats(prev_stats);
    out.print(args);
    Ok(())
}

// --- run ---

fn cmd_run(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "name")?;
    validate_name(name)?;
    let timeout_override = parse_timeout(args)?;

    let (_, entry_dir, script_path, meta) = resolve_script(name)?;
    let lang = meta_str(&meta, "lang").unwrap_or("sh");
    let orig_sha = meta_str(&meta, "sha256");
    let mut cmd_slice = Vec::new();
    if lang == "cmd" {
        #[cfg(target_os = "windows")]
        cmd_slice.push(script_path);
        #[cfg(not(target_os = "windows"))]
        return Err(own("cmd scripts are only supported on Windows"));
    } else {
        let (interp, interp_args) = resolve_interpreter(lang)?;
        cmd_slice.push(abs_path(&interp));
        for &a in interp_args {
            cmd_slice.push(own(a));
        }
        cmd_slice.push(script_path);
    }

    let declared = meta.get("args").and_then(|v| v.as_array()).unwrap_or(&[]);
    let mut kv: Vec<(&str, &str)> = Vec::new();
    let mut extra: Vec<&str> = Vec::new();
    for (fk, fv) in &args.flags {
        if fk == "arg" {
            let (k, v) = fv
                .split_once('=')
                .ok_or_else(|| own("invalid --arg (expected key=value)"))?;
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
            env_pairs.push((arg_env_name(k), own(v)));
        }
    } else {
        for &(k, _) in &kv {
            let ek = arg_env_name(k);
            if !declared
                .iter()
                .any(|a| meta_str(a, "name").is_some_and(|n| arg_env_name(n) == ek))
            {
                return Err(err_q("unknown arg", k));
            }
        }
        for spec in declared {
            let Some(aname) = meta_str(spec, "name") else {
                continue;
            };
            let env_key = arg_env_name(aname);
            let val = kv
                .iter()
                .rfind(|&&(k, _)| arg_env_name(k) == env_key)
                .map(|&(_, v)| v)
                .or_else(|| meta_str(spec, "default"))
                .ok_or_else(|| err_q("missing required arg", aname))?;
            env_pairs.push((env_key, own(val)));
            cmd_slice.push(own(val));
        }
    }
    for a in extra {
        cmd_slice.push(own(a));
    }

    let saved_timeout = meta
        .get("timeout")
        .and_then(|v| v.as_f64())
        .filter(|n| *n > 0.0)
        .map(|n| n as u64);
    let timeout_sec = timeout_override.or(saved_timeout).unwrap_or(60);

    let outcome = run_with_timeout(&cmd_slice, timeout_sec, args.opt("cwd"), &env_pairs, false)?;
    update_stats_if_unchanged(&entry_dir, orig_sha, lang, outcome.exit_code);

    let trimmed = outcome.stdout.trim();
    let parsed_result = (!trimmed.is_empty()).then(|| json::parse(trimmed).ok()).flatten();
    print_run_outcome(Some(name), &outcome, timeout_sec, parsed_result, !args.has("minify"))
}

fn resolve_interpreter(lang: &str) -> Result<(String, &'static [&'static str]), String> {
    let found: Option<(String, &'static [&'static str])> = match lang {
        "sh" => {
            #[cfg(unix)]
            {
                is_file_p("/bin/sh")
                    .then(|| own("/bin/sh"))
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
                    .or_else(|| is_file_p("/bin/bash").then(|| own("/bin/bash")))
                    .map(|p| (p, &[][..]))
            }
            #[cfg(not(unix))]
            find_git_bash_exe("bash.exe")
        }
        "python" => resolve_tool("python3")
            .or_else(|| resolve_tool("python"))
            .map(|p| (p, &[][..]))
            .or_else(|| resolve_tool("py").map(|p| (p, &["-3"][..]))),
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
        "cmd" => return Err(own("cmd scripts are only supported on Windows")),
        _ => return Err(own("unsupported script language")),
    };
    found.ok_or_else(|| err_q("cannot find interpreter for", lang))
}

#[cfg(target_os = "windows")]
fn find_git_bash_exe(exe_name: &str) -> Option<(String, &'static [&'static str])> {
    if let Some(p) = crate::envmgr::find_in_path_filtered(exe_name, |d| {
        d.split(['\\', '/'])
            .any(|seg| seg.eq_ignore_ascii_case("system32"))
    }) {
        return Some((p, &[]));
    }
    let check_root = |root: &str| -> Option<String> {
        for sub in ["bin", "usr\\bin"] {
            let cand = join2(&join2(root, sub), exe_name);
            if is_file_p(&cand) {
                return Some(cand);
            }
        }
        None
    };
    if let Some(git_path) = resolve_tool("git") {
        if let Some(git_root) = parent_of(&git_path).and_then(parent_of) {
            if let Some(p) = check_root(git_root) {
                return Some((p, &[]));
            }
        }
    }
    for root in [r"C:\Program Files\Git", r"C:\Program Files (x86)\Git"] {
        if let Some(p) = check_root(root) {
            return Some((p, &[]));
        }
    }
    if let Some(local_app) = env_var_nonempty("LOCALAPPDATA") {
        if let Some(p) = check_root(&join2(&local_app, r"Programs\Git")) {
            return Some((p, &[]));
        }
    }
    None
}

// --- list ---

#[inline(never)]
fn scan_dir(dir: &str, scope: &'static str, rows: &mut Vec<Value>, skip_existing: bool) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd {
        let Ok(entry) = entry else { continue };
        let fname = entry.file_name();
        let Some(fname_s) = fname.to_str() else { continue };
        if fname_s.starts_with('.') {
            continue;
        }
        let p = join2(dir, fname_s);
        if !is_dir_p(&p) {
            continue;
        }
        let Ok(mut meta) = read_json_file(&p, "meta.json") else {
            continue;
        };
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
        let (runs, _, _) = read_stats(&p, Some(&meta));
        if let Value::Object(ref mut entries) = meta {
            entries.retain(|(k, _)| {
                matches!(k.as_str(), "name" | "lang" | "desc" | "args" | "updated")
            });
            entries.push((own("scope"), Value::str_val(scope)));
            entries.push((own("path"), Value::String(abs_path(&script_file(&p, ext)))));
            entries.push((own("runs"), Value::uint(runs)));
        }
        rows.push(meta);
    }
}

fn cmd_list(args: &Args) -> Result<(), String> {
    let only_local = args.has("local");
    let only_global = args.has("global");
    if only_local && only_global {
        return Err(own("cannot specify both --local and --global"));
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
                if has_meta(&join2(&global_dir, n)) {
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
    top.val("local_dir", local_dir.map(Value::String).unwrap_or(Value::Null));
    top.val("global_dir", Value::String(global_dir));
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
    let (scope, entry_dir, sp, meta) = resolve_script(name)?;
    let st = read_stats(&entry_dir, Some(&meta));
    let body = read_text(&sp)?;

    let mut out = Obj::new();
    out.s("scope", scope);
    out.val("path", Value::String(sp));
    out.extend_obj(meta);
    out.push_stats(st);
    out.val("body", Value::String(body));
    out.print(args);
    Ok(())
}

fn cmd_rm(args: &Args) -> Result<(), String> {
    let name = args.req_pos(0, "name")?;
    validate_name(name)?;
    let local = args.has("local");
    let local_dir = find_local_dir(false)
        .map(|r| join2(&r, name))
        .filter(|d| has_meta(d));
    let (scope, target_dir) = if local {
        (
            "local",
            local_dir.ok_or_else(|| err_q("local script not found:", name))?,
        )
    } else {
        let d = join2(&global_scripts_dir(), name);
        if has_meta(&d) {
            ("global", d)
        } else if local_dir.is_some() {
            return Err(err_q("global script not found (use --local):", name));
        } else {
            return Err(err_q("script not found:", name));
        }
    };

    if !rm_dir(&target_dir) {
        return Err(own("cannot remove directory"));
    }
    let mut out = Obj::new();
    out.val("ok", Value::Bool(true));
    out.s("removed", name);
    out.s("scope", scope);
    out.val("path", Value::String(target_dir));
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
        assert_eq!(
            infer_lang(None, "#!/usr/bin/env python3.12\nprint(1)\n"),
            Some("python")
        );
        assert_eq!(infer_lang(None, "#!/bin/bash\necho hi\n"), Some("bash"));
        assert_eq!(infer_lang(None, "echo hi\n"), None);
    }

    #[test]
    fn arg_env_name_normalizes_case_and_hyphens() {
        assert_eq!(arg_env_name("foo-bar"), "DAKUN_ARG_FOO_BAR");
        assert_eq!(arg_env_name("foo-bar"), arg_env_name("foo_bar"));
        assert_eq!(arg_env_name("who"), arg_env_name("Who"));
    }

    #[test]
    fn parent_of_handles_unix_paths() {
        assert_eq!(parent_of("/a/b"), Some("/a"));
        assert_eq!(parent_of("/a/b/"), Some("/a"));
        assert_eq!(parent_of("/a"), Some("/"));
        assert_eq!(parent_of("/"), None);
        assert_eq!(parent_of("rel"), None);
    }

    #[test]
    fn stats_skip_writeback_when_meta_changes() {
        let base = std::env::temp_dir().join(format!("dakun_stats_race_{}", crate::cli::get_pid()));
        let base_s = base.to_string_lossy().into_owned();
        let _ = rm_dir(&base_s);
        std::fs::create_dir_all(&base_s).unwrap();
        let meta1 = Value::obj(vec![
            ("name", Value::str_val("t")),
            ("lang", Value::str_val("sh")),
            ("sha256", Value::str_val("aaa")),
        ]);
        assert!(write_json_atomic(&base_s, "meta.json", &meta1));
        update_stats_if_unchanged(&base_s, Some("aaa"), "sh", 0);
        let (runs, _, code) = read_stats(&base_s, Some(&meta1));
        assert_eq!(runs, 1);
        assert_eq!(code, Value::int(0));

        // Simulate `save --force` changing sha256 before an older run finishes.
        let meta2 = Value::obj(vec![
            ("name", Value::str_val("t")),
            ("lang", Value::str_val("sh")),
            ("sha256", Value::str_val("bbb")),
        ]);
        assert!(write_json_atomic(&base_s, "meta.json", &meta2));
        update_stats_if_unchanged(&base_s, Some("aaa"), "sh", 9);
        let (runs2, _, code2) = read_stats(&base_s, Some(&meta2));
        assert_eq!(runs2, 1);
        assert_eq!(code2, Value::int(0));

        // Simulate `save --force` changing lang.
        let meta3 = Value::obj(vec![
            ("name", Value::str_val("t")),
            ("lang", Value::str_val("bash")),
            ("sha256", Value::str_val("bbb")),
        ]);
        assert!(write_json_atomic(&base_s, "meta.json", &meta3));
        update_stats_if_unchanged(&base_s, Some("bbb"), "sh", 5);
        let (runs3, _, code3) = read_stats(&base_s, Some(&meta3));
        assert_eq!(runs3, 1);
        assert_eq!(code3, Value::int(0));

        let _ = rm_dir(&base_s);
    }

    #[test]
    fn windows_apps_path_detection() {
        assert!(crate::envmgr::is_windows_apps_path(
            r"C:\Users\me\AppData\Local\Microsoft\WindowsApps"
        ));
        assert!(crate::envmgr::is_windows_apps_path(
            r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\"
        ));
        assert!(crate::envmgr::is_windows_apps_path(
            "C:/Users/me/AppData/Local/Microsoft/windowsapps/python3.exe"
        ));
        assert!(!crate::envmgr::is_windows_apps_path(r"C:\Python312"));
        assert!(!crate::envmgr::is_windows_apps_path(r"C:\MyWindowsAppsTool"));
    }
}
