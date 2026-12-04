//! Minimal zero-dependency CLI argument parser and output helpers.

use crate::json::Value;
use std::collections::BTreeMap;
use std::io::{self, Read};

#[derive(Debug, Clone)]
pub struct Args {
    pub positionals: Vec<String>,
    pub flags: BTreeMap<String, String>,
    pub bools: Vec<String>,
}

impl Args {
    pub fn parse(raw: &[String]) -> Self {
        let mut positionals = Vec::new();
        let mut flags = BTreeMap::new();
        let mut bools = Vec::new();
        let mut i = 0;
        let mut literal = false;

        while i < raw.len() {
            let arg = &raw[i];
            if literal {
                positionals.push(arg.clone());
                i += 1;
                continue;
            }
            if arg == "--" {
                literal = true;
                i += 1;
                continue;
            }
            if let Some(rest) = arg.strip_prefix("--") {
                if let Some((k, v)) = rest.split_once('=') {
                    flags.insert(k.to_string(), v.to_string());
                } else if i + 1 < raw.len() && !raw[i + 1].starts_with("--") && !is_bool_flag(rest)
                {
                    flags.insert(rest.to_string(), raw[i + 1].clone());
                    i += 1;
                } else {
                    bools.push(rest.to_string());
                }
            } else if arg.starts_with('-') && arg.len() == 2 && arg != "-" {
                let ch = &arg[1..];
                let key = short_to_long(ch);
                if i + 1 < raw.len() && !raw[i + 1].starts_with('-') && !is_bool_flag(key) {
                    flags.insert(key.to_string(), raw[i + 1].clone());
                    i += 1;
                } else {
                    bools.push(key.to_string());
                }
            } else {
                positionals.push(arg.clone());
            }
            i += 1;
        }

        Self {
            positionals,
            flags,
            bools,
        }
    }

    pub fn pos(&self, idx: usize) -> Option<&str> {
        self.positionals.get(idx).map(|s| s.as_str())
    }

    pub fn req_pos(&self, idx: usize, name: &str) -> Result<&str, String> {
        self.pos(idx)
            .ok_or_else(|| format!("missing required argument <{name}>"))
    }

    pub fn opt(&self, key: &str) -> Option<&str> {
        self.flags.get(key).map(|s| s.as_str())
    }

    pub fn opt_usize(&self, key: &str, default: usize) -> Result<usize, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<usize>()
                .map_err(|_| format!("invalid integer for --{key}: {v}")),
            None => Ok(default),
        }
    }

    pub fn opt_u32(&self, key: &str, default: u32) -> Result<u32, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<u32>()
                .map_err(|_| format!("invalid integer for --{key}: {v}")),
            None => Ok(default),
        }
    }

    pub fn opt_f64(&self, key: &str, default: f64) -> Result<f64, String> {
        match self.opt(key) {
            Some(v) => v
                .parse::<f64>()
                .map_err(|_| format!("invalid number for --{key}: {v}")),
            None => Ok(default),
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.bools.iter().any(|b| b == key) || self.flags.contains_key(key)
    }
}

fn short_to_long(ch: &str) -> &str {
    match ch {
        "o" => "out",
        "f" => "force",
        "p" => "pretty",
        "q" => "quiet",
        "h" => "help",
        "v" => "verbose",
        "w" => "width",
        "H" => "header",
        "X" => "method",
        "d" => "data",
        "t" => "timeout",
        "n" => "limit",
        "m" => "match",
        "r" => "raw",
        "i" => "in-place",
        "c" => "cols",
        _ => ch,
    }
}

fn is_bool_flag(k: &str) -> bool {
    matches!(
        k,
        "json"
            | "pretty"
            | "minify"
            | "raw"
            | "quiet"
            | "force"
            | "help"
            | "verbose"
            | "sort-keys"
            | "jsonl"
            | "in-place"
            | "wait"
            | "fix"
            | "verify"
            | "utf16"
            | "no-bom"
            | "crlf"
            | "lf"
            | "loudness"
            | "silence"
            | "black"
            | "all"
            | "version"
            | "headers-only"
            | "no-follow"
    )
}

pub fn read_input_bytes(path: Option<&str>) -> Result<Vec<u8>, String> {
    match path {
        None | Some("-") => {
            let mut buf = Vec::new();
            io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("failed reading stdin: {e}"))?;
            Ok(buf)
        }
        Some(p) => std::fs::read(p).map_err(|e| format!("failed reading '{p}': {e}")),
    }
}

pub fn read_input_string(path: Option<&str>) -> Result<String, String> {
    let bytes = read_input_bytes(path)?;
    // Strip UTF-8 BOM automatically for agent friendliness
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    String::from_utf8(slice.to_vec()).map_err(|e| format!("input is not valid UTF-8: {e}"))
}

pub fn print_json(val: &Value, pretty: bool) {
    if pretty {
        println!("{}", val.to_pretty_string());
    } else {
        println!("{}", val.to_compact_string());
    }
}

pub fn run_cmd_capture(program: &str, args: &[&str]) -> Result<(i32, String, String), String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run '{program}': {e}"))?;
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok((code, stdout, stderr))
}
