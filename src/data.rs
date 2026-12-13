//! Domain 4: Structured Data, SQLite, UTF-8 Encoding Repair & Fast Math/Stats.

use crate::cli::{Args, print_json, read_input_string, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::json::{self, Value};
use std::fmt::Write as _;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "json" => cmd_json(args),
        "diff" => cmd_diff(args),
        "convert" => cmd_convert(args),
        "sqlite" => cmd_sqlite(args),
        "utf8" => cmd_utf8(args),
        "calc" => cmd_calc(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun data <subcommand>
  json [expr] [file]        Query, format, minify, sort-keys, validate JSON/JSONL
  diff <a.json> <b.json>    Structural JSON diff
  convert <file> --to <fmt> Convert between json, yaml, toml, csv, tsv, plist
  sqlite <db> [sql]         Inspect SQLite tables/header or run read-only query to JSON
  utf8 <file> [--fix]       Detect/fix BOM, UTF-16LE/BE, cp1252, and CRLF/LF line endings
  calc '<expr>' [--raw]     Math: + - * / % ^, sqrt/abs/round/ln/log2/sin..., pi, e, 0x.., KB..TB
  calc '<expr> to <unit>'   Unit & base conversion: '10 km to mi', '98.6 f to c', '1.5GB to mb', '255 to hex'
  calc --stats 1,2,3        count/sum/min/max/mean/stddev/p50/p95/p99 (commas or spaces)",
            );
            Ok(())
        }
        other => Err(format!("unknown data subcommand '{other}' (try 'dakun data help')")),
    }
}

fn cmd_json(args: &Args) -> Result<(), String> {
    let pretty = args.has("pretty") || (!args.has("minify") && !args.has("raw"));
    let raw = args.has("raw");
    let sort_keys = args.has("sort-keys");
    let jsonl = args.has("jsonl");

    // Determine (expr, file) from positionals
    let (expr, file) = match args.positionals.len() {
        0 => (".", None),
        1 => {
            let p = args.positionals[0].as_str();
            if std::path::Path::new(p).exists() || p == "-" {
                (".", Some(p))
            } else {
                (p, None)
            }
        }
        _ => (
            args.positionals[0].as_str(),
            Some(args.positionals[1].as_str()),
        ),
    };

    let text = read_input_string(file)?;
    if jsonl {
        for (idx, line) in text.lines().enumerate() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            let val = json::parse(l).map_err(|e| format!("line {}: {e}", idx + 1))?;
            let results = json::query(&val, expr)?;
            for r in results {
                emit_value(&if sort_keys { r.sort_keys() } else { r }, raw, !args.has("minify") && args.has("pretty"));
            }
        }
        return Ok(());
    }

    let val = json::parse(&text)?;
    let results = json::query(&val, expr)?;
    for r in results {
        let out = if sort_keys { r.sort_keys() } else { r };
        emit_value(&out, raw, pretty);
    }
    Ok(())
}

fn emit_value(val: &Value, raw: bool, pretty: bool) {
    if raw
        && let Value::String(s) = val {
            crate::cli::write_stdout_line(s);
            return;
        }
    print_json(val, pretty);
}

fn cmd_diff(args: &Args) -> Result<(), String> {
    let fa = args.req_pos(0, "a.json")?;
    let fb = args.req_pos(1, "b.json")?;
    let a = json::parse(&read_input_string(Some(fa))?)?;
    let b = json::parse(&read_input_string(Some(fb))?)?;
    let mut diffs = Vec::new();
    json::diff(&a, &b, "", &mut diffs);
    let out = Value::obj(vec![
        ("equal", Value::Bool(diffs.is_empty())),
        ("count", Value::uint(diffs.len() as u64)),
        ("changes", Value::Array(diffs)),
    ]);
    print_json(&out, !args.has("minify"));
    Ok(())
}

fn cmd_convert(args: &Args) -> Result<(), String> {
    let file = args.pos(0);
    let from = args
        .opt("from")
        .map(|s| s.to_ascii_lowercase())
        .or_else(|| {
            file.and_then(|p| std::path::Path::new(p).extension())
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
        })
        .unwrap_or_else(|| "json".to_string());
    let to = args
        .opt("to")
        .unwrap_or("json")
        .to_ascii_lowercase();

    let text = read_input_string(file)?;
    let val = match from.as_str() {
        "json" => json::parse(&text)?,
        "csv" => parse_delimited(&text, b','),
        "tsv" => parse_delimited(&text, b'\t'),
        "yaml" | "yml" => parse_yaml(&text)?,
        "toml" => parse_toml(&text)?,
        "plist" => parse_plist_xml(&text)?,
        other => return Err(format!("unsupported source format '{other}'")),
    };

    let output = match to.as_str() {
        "json" => {
            if args.has("minify") {
                val.to_compact_string()
            } else {
                val.to_pretty_string()
            }
        }
        "csv" => to_delimited(&val, ',')?,
        "tsv" => to_delimited(&val, '\t')?,
        "yaml" | "yml" => to_yaml(&val, 0),
        "toml" => to_toml(&val)?,
        "plist" => to_plist_xml(&val),
        other => return Err(format!("unsupported target format '{other}'")),
    };

    if let Some(out_path) = args.opt("out") {
        std::fs::write(out_path, output.as_bytes())
            .map_err(|e| format!("failed writing '{out_path}': {e}"))?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("from", Value::str_val(from)),
                ("to", Value::str_val(to)),
                ("out", Value::str_val(out_path)),
            ]),
            args.has("pretty"),
        );
    } else {
        crate::cli::write_stdout_line(&output);
    }
    Ok(())
}

// --- CSV / TSV ---

fn parse_delimited(text: &str, delim: u8) -> Value {
    let rows = parse_csv_rows(text, delim);
    if rows.is_empty() {
        return Value::Array(Vec::new());
    }
    let headers = &rows[0];
    let mut out = Vec::new();
    for row in rows.iter().skip(1) {
        if row.len() == 1 && row[0].is_empty() {
            continue;
        }
        let mut entries = Vec::new();
        for (i, h) in headers.iter().enumerate() {
            let cell = row.get(i).cloned().unwrap_or_default();
            entries.push((h.clone(), infer_scalar(&cell)));
        }
        out.push(Value::Object(entries));
    }
    Value::Array(out)
}

fn parse_csv_rows(text: &str, delim: u8) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                field.push(b as char);
            }
        } else if b == b'"' && field.is_empty() {
            in_quotes = true;
        } else if b == delim {
            row.push(std::mem::take(&mut field));
        } else if b == b'\r' {
            // ignore CR
        } else if b == b'\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(b as char);
        }
        i += 1;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn to_delimited(val: &Value, delim: char) -> Result<String, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "CSV/TSV conversion requires a JSON array of objects".to_string())?;
    let mut headers: Vec<String> = Vec::new();
    for item in arr {
        if let Some(obj) = item.as_object() {
            for (k, _) in obj {
                if !headers.contains(k) {
                    headers.push(k.clone());
                }
            }
        }
    }
    let mut out = String::new();
    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            out.push(delim);
        }
        out.push_str(&csv_escape(h, delim));
    }
    out.push('\n');
    for item in arr {
        for (i, h) in headers.iter().enumerate() {
            if i > 0 {
                out.push(delim);
            }
            let cell = match item.get(h) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_compact_string(),
            };
            out.push_str(&csv_escape(&cell, delim));
        }
        out.push('\n');
    }
    Ok(out)
}

fn csv_escape(s: &str, delim: char) -> String {
    if s.contains(delim) || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn infer_scalar(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() || t == "null" || t == "~" {
        return Value::Null;
    }
    if t == "true" {
        return Value::Bool(true);
    }
    if t == "false" {
        return Value::Bool(false);
    }
    if let Ok(n) = t.parse::<f64>()
        && n.is_finite() {
            return Value::Number(n);
        }
    Value::String(unquote(t))
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
        && t.len() >= 2 {
            return t[1..t.len() - 1]
                .replace("\\n", "\n")
                .replace("\\t", "\t")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\");
        }
    t.to_string()
}

// --- Compact YAML Parser & Emitter ---

fn parse_yaml(text: &str) -> Result<Value, String> {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .filter_map(|l| {
            let trimmed = l.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..."
            {
                return None;
            }
            let indent = l.bytes().take_while(|&b| b == b' ').count();
            Some((indent, trimmed))
        })
        .collect();
    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut idx = 0;
    parse_yaml_block(&lines, &mut idx, lines[0].0)
}

fn parse_yaml_block(lines: &[(usize, &str)], idx: &mut usize, base_indent: usize) -> Result<Value, String> {
    if *idx >= lines.len() {
        return Ok(Value::Null);
    }
    if lines[*idx].1.starts_with("- ") || lines[*idx].1 == "-" {
        let mut arr = Vec::new();
        while *idx < lines.len() && lines[*idx].0 == base_indent && (lines[*idx].1.starts_with("- ") || lines[*idx].1 == "-") {
            let rest = lines[*idx].1.strip_prefix('-').unwrap_or("").trim();
            *idx += 1;
            if rest.is_empty() {
                if *idx < lines.len() && lines[*idx].0 > base_indent {
                    let sub_indent = lines[*idx].0;
                    arr.push(parse_yaml_block(lines, idx, sub_indent)?);
                } else {
                    arr.push(Value::Null);
                }
            } else if let Some((k, v)) = split_kv(rest) {
                let mut entries = vec![(unquote(k), parse_yaml_inline(v))];
                while *idx < lines.len() && lines[*idx].0 > base_indent {
                    if let Some((sk, sv)) = split_kv(lines[*idx].1) {
                        let cur_indent = lines[*idx].0;
                        *idx += 1;
                        if sv.is_empty() && *idx < lines.len() && lines[*idx].0 > cur_indent {
                            let child_indent = lines[*idx].0;
                            entries.push((unquote(sk), parse_yaml_block(lines, idx, child_indent)?));
                        } else {
                            entries.push((unquote(sk), parse_yaml_inline(sv)));
                        }
                    } else {
                        break;
                    }
                }
                arr.push(Value::Object(entries));
            } else {
                arr.push(parse_yaml_inline(rest));
            }
        }
        Ok(Value::Array(arr))
    } else {
        let mut entries = Vec::new();
        while *idx < lines.len() && lines[*idx].0 == base_indent {
            let line = lines[*idx].1;
            let Some((k, v)) = split_kv(line) else {
                *idx += 1;
                continue;
            };
            *idx += 1;
            if v.is_empty() {
                if *idx < lines.len() && lines[*idx].0 > base_indent {
                    let child_indent = lines[*idx].0;
                    entries.push((unquote(k), parse_yaml_block(lines, idx, child_indent)?));
                } else {
                    entries.push((unquote(k), Value::Null));
                }
            } else {
                entries.push((unquote(k), parse_yaml_inline(v)));
            }
        }
        Ok(Value::Object(entries))
    }
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let mut in_q = false;
    let mut qch = b'"';
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        let b = bytes[i];
        if in_q {
            if b == qch {
                in_q = false;
            }
        } else if b == b'"' || b == b'\'' {
            in_q = true;
            qch = b;
        } else if b == b':' && (i + 1 == bytes.len() || bytes[i + 1] == b' ') {
            return Some((line[..i].trim(), line[i + 1..].trim()));
        }
    }
    None
}

fn parse_yaml_inline(s: &str) -> Value {
    let t = s.trim();
    if ((t.starts_with('[') && t.ends_with(']')) || (t.starts_with('{') && t.ends_with('}')))
        && let Ok(v) = json::parse(t) {
            return v;
        }
    if t.starts_with('"') || t.starts_with('\'') {
        return Value::String(unquote(t));
    }
    infer_scalar(t)
}

fn to_yaml(val: &Value, indent: usize) -> String {
    let mut out = String::new();
    write_yaml(val, indent, &mut out);
    out
}

fn write_yaml(val: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match val {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(_) => out.push_str(&val.to_compact_string()),
        Value::String(s) => {
            if s.is_empty()
                || s.contains(':')
                || s.contains('#')
                || s.contains('\n')
                || matches!(s.as_str(), "true" | "false" | "null")
                || s.parse::<f64>().is_ok()
            {
                json::write_escaped_str(out, s);
            } else {
                out.push_str(s);
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]");
                return;
            }
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&pad);
                }
                match item {
                    Value::Object(_) | Value::Array(_) => {
                        out.push_str("-\n");
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(item, indent + 2, out);
                    }
                    _ => {
                        out.push_str("- ");
                        write_yaml(item, indent + 2, out);
                    }
                }
            }
        }
        Value::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&pad);
                }
                out.push_str(k);
                match v {
                    Value::Object(o) if !o.is_empty() => {
                        out.push_str(":\n");
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(v, indent + 2, out);
                    }
                    Value::Array(a) if !a.is_empty() => {
                        out.push_str(":\n");
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(v, indent + 2, out);
                    }
                    _ => {
                        out.push_str(": ");
                        write_yaml(v, indent + 2, out);
                    }
                }
            }
        }
    }
}

// --- Compact TOML Parser & Emitter ---

fn parse_toml(text: &str) -> Result<Value, String> {
    let mut root: Vec<(String, Value)> = Vec::new();
    let mut section: Vec<String> = Vec::new();

    for raw in text.lines() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let hdr = line.trim_matches(|c| c == '[' || c == ']').trim();
            section = hdr.split('.').map(|s| unquote(s.trim())).collect();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = unquote(k.trim());
            let val = parse_yaml_inline(v.trim());
            insert_nested(&mut root, &section, key, val);
        }
    }
    Ok(Value::Object(root))
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_q = false;
    let mut qch = b'"';
    for (i, b) in line.bytes().enumerate() {
        if in_q {
            if b == qch {
                in_q = false;
            }
        } else if b == b'"' || b == b'\'' {
            in_q = true;
            qch = b;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn insert_nested(obj: &mut Vec<(String, Value)>, path: &[String], key: String, val: Value) {
    if path.is_empty() {
        if let Some(slot) = obj.iter_mut().find(|(k, _)| k == &key) {
            slot.1 = val;
        } else {
            obj.push((key, val));
        }
        return;
    }
    let head = &path[0];
    if let Some(pos) = obj.iter().position(|(k, _)| k == head)
        && let Value::Object(ref mut inner) = obj[pos].1 {
            insert_nested(inner, &path[1..], key, val);
            return;
        }
    let mut inner = Vec::new();
    insert_nested(&mut inner, &path[1..], key, val);
    obj.push((head.clone(), Value::Object(inner)));
}

fn to_toml(val: &Value) -> Result<String, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "TOML output requires a top-level JSON object".to_string())?;
    let mut out = String::new();
    write_toml_table(obj, "", &mut out);
    Ok(out)
}

fn write_toml_table(entries: &[(String, Value)], prefix: &str, out: &mut String) {
    for (k, v) in entries {
        if !matches!(v, Value::Object(_)) {
            let _ = writeln!(out, "{k} = {}", v.to_compact_string());
        }
    }
    for (k, v) in entries {
        if let Value::Object(sub) = v {
            let sec = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            let _ = writeln!(out, "\n[{sec}]");
            write_toml_table(sub, &sec, out);
        }
    }
}

// --- Apple Plist XML Parser & Emitter ---

fn parse_plist_xml(text: &str) -> Result<Value, String> {
    let start = text
        .find("<dict>")
        .or_else(|| text.find("<array>"))
        .ok_or_else(|| "no <dict> or <array> root found in plist XML".to_string())?;
    let mut pos = start;
    parse_plist_node(text, &mut pos)
}

fn parse_plist_node(s: &str, pos: &mut usize) -> Result<Value, String> {
    skip_xml_ws(s, pos);
    if s[*pos..].starts_with("<dict/>") {
        *pos += 7;
        return Ok(Value::Object(Vec::new()));
    }
    if s[*pos..].starts_with("<dict>") {
        *pos += 6;
        let mut entries = Vec::new();
        loop {
            skip_xml_ws(s, pos);
            if s[*pos..].starts_with("</dict>") {
                *pos += 7;
                break;
            }
            let key = read_xml_tag(s, pos, "key")?;
            let val = parse_plist_node(s, pos)?;
            entries.push((key, val));
        }
        return Ok(Value::Object(entries));
    }
    if s[*pos..].starts_with("<array/>") {
        *pos += 8;
        return Ok(Value::Array(Vec::new()));
    }
    if s[*pos..].starts_with("<array>") {
        *pos += 7;
        let mut items = Vec::new();
        loop {
            skip_xml_ws(s, pos);
            if s[*pos..].starts_with("</array>") {
                *pos += 8;
                break;
            }
            items.push(parse_plist_node(s, pos)?);
        }
        return Ok(Value::Array(items));
    }
    if s[*pos..].starts_with("<true/>") {
        *pos += 7;
        return Ok(Value::Bool(true));
    }
    if s[*pos..].starts_with("<false/>") {
        *pos += 8;
        return Ok(Value::Bool(false));
    }
    if s[*pos..].starts_with("<string>") {
        return Ok(Value::String(read_xml_tag(s, pos, "string")?));
    }
    if s[*pos..].starts_with("<string/>") {
        *pos += 9;
        return Ok(Value::String(String::new()));
    }
    if s[*pos..].starts_with("<integer>") {
        let t = read_xml_tag(s, pos, "integer")?;
        return Ok(Value::num(t.trim().parse::<f64>().unwrap_or(0.0)));
    }
    if s[*pos..].starts_with("<real>") {
        let t = read_xml_tag(s, pos, "real")?;
        return Ok(Value::num(t.trim().parse::<f64>().unwrap_or(0.0)));
    }
    if s[*pos..].starts_with("<date>") {
        return Ok(Value::String(read_xml_tag(s, pos, "date")?));
    }
    if s[*pos..].starts_with("<data>") {
        return Ok(Value::String(read_xml_tag(s, pos, "data")?.trim().to_string()));
    }
    Err(format!(
        "unexpected plist XML token at offset {}: '{}'",
        *pos,
        &s[*pos..(*pos + 24).min(s.len())]
    ))
}

fn skip_xml_ws(s: &str, pos: &mut usize) {
    while *pos < s.len() {
        let rest = &s[*pos..];
        if rest.starts_with("<!--")
            && let Some(end) = rest.find("-->") {
                *pos += end + 3;
                continue;
            }
        if let Some(b) = rest.bytes().next()
            && b.is_ascii_whitespace() {
                *pos += 1;
                continue;
            }
        break;
    }
}

fn read_xml_tag(s: &str, pos: &mut usize, tag: &str) -> Result<String, String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    if !s[*pos..].starts_with(&open) {
        return Err(format!("expected {open} at offset {}", *pos));
    }
    *pos += open.len();
    let end = s[*pos..]
        .find(&close)
        .ok_or_else(|| format!("missing {close}"))?;
    let content = &s[*pos..*pos + end];
    *pos += end + close.len();
    Ok(content
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'"))
}

fn to_plist_xml(val: &Value) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n",
    );
    write_plist_node(val, 0, &mut out);
    out.push_str("</plist>");
    out
}

fn write_plist_node(val: &Value, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    match val {
        Value::Object(entries) => {
            let _ = writeln!(out, "{pad}<dict>");
            for (k, v) in entries {
                let _ = writeln!(out, "{pad}  <key>{}</key>", xml_escape(k));
                write_plist_node(v, indent + 1, out);
            }
            let _ = writeln!(out, "{pad}</dict>");
        }
        Value::Array(items) => {
            let _ = writeln!(out, "{pad}<array>");
            for item in items {
                write_plist_node(item, indent + 1, out);
            }
            let _ = writeln!(out, "{pad}</array>");
        }
        Value::Bool(true) => {
            let _ = writeln!(out, "{pad}<true/>");
        }
        Value::Bool(false) => {
            let _ = writeln!(out, "{pad}<false/>");
        }
        Value::Number(n) => {
            if n.fract() == 0.0 {
                let _ = writeln!(out, "{pad}<integer>{}</integer>", *n as i64);
            } else {
                let _ = writeln!(out, "{pad}<real>{n}</real>");
            }
        }
        Value::String(s) => {
            let _ = writeln!(out, "{pad}<string>{}</string>", xml_escape(s));
        }
        Value::Null => {
            let _ = writeln!(out, "{pad}<string></string>");
        }
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// --- SQLite Quick Inspector (Lazy Native Shared-Library FFI + CLI Fallback) ---

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod sqlite_ffi {
    use crate::json::Value;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::sync::atomic::{AtomicPtr, Ordering};

    const SQLITE_OK: c_int = 0;
    const SQLITE_ROW: c_int = 100;
    const SQLITE_DONE: c_int = 101;
    pub(super) const SQLITE_OPEN_READONLY: c_int = 1;

    const SQLITE_INTEGER: c_int = 1;
    const SQLITE_FLOAT: c_int = 2;
    const SQLITE_TEXT: c_int = 3;
    const SQLITE_BLOB: c_int = 4;

    pub(super) struct SqliteFns {
        pub(super) open_v2: unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int,
        pub(super) close: unsafe extern "C" fn(*mut c_void) -> c_int,
        pub(super) prepare_v2: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char) -> c_int,
        pub(super) step: unsafe extern "C" fn(*mut c_void) -> c_int,
        pub(super) finalize: unsafe extern "C" fn(*mut c_void) -> c_int,
        column_count: unsafe extern "C" fn(*mut c_void) -> c_int,
        column_name: unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char,
        column_type: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        column_int64: unsafe extern "C" fn(*mut c_void, c_int) -> i64,
        column_double: unsafe extern "C" fn(*mut c_void, c_int) -> f64,
        column_text: unsafe extern "C" fn(*mut c_void, c_int) -> *const u8,
        column_bytes: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        errmsg: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    }

    static SQLITE_API: AtomicPtr<SqliteFns> = AtomicPtr::new(std::ptr::null_mut());

    const SQLITE_SYMS: [&[u8]; 13] = [
        b"sqlite3_open_v2\0",
        b"sqlite3_close\0",
        b"sqlite3_prepare_v2\0",
        b"sqlite3_step\0",
        b"sqlite3_finalize\0",
        b"sqlite3_column_count\0",
        b"sqlite3_column_name\0",
        b"sqlite3_column_type\0",
        b"sqlite3_column_int64\0",
        b"sqlite3_column_double\0",
        b"sqlite3_column_text\0",
        b"sqlite3_column_bytes\0",
        b"sqlite3_errmsg\0",
    ];

    #[cfg(target_os = "macos")]
    fn load_raw_syms() -> Result<[*mut c_void; 13], String> {
        let lib = crate::dylib::Lib::open("/usr/lib/libsqlite3.dylib")
            .or_else(|_| crate::dylib::Lib::open("libsqlite3.dylib"))?;
        let mut out = [std::ptr::null_mut(); 13];
        for (slot, &name) in out.iter_mut().zip(&SQLITE_SYMS) {
            *slot = unsafe { lib.sym::<*mut c_void>(name)? };
        }
        Ok(out)
    }

    #[cfg(target_os = "linux")]
    fn load_raw_syms() -> Result<[*mut c_void; 13], String> {
        let lib = crate::linux_dylib::Lib::open_any(&["libsqlite3.so.0", "libsqlite3.so"])?;
        lib.load_syms(&SQLITE_SYMS)
    }

    #[cfg(target_os = "windows")]
    fn load_raw_syms() -> Result<[*mut c_void; 13], String> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryA(name: *const u8) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        }
        let mut h = unsafe { LoadLibraryA(c"winsqlite3.dll".as_ptr().cast()) };
        if h.is_null() {
            h = unsafe { LoadLibraryA(c"sqlite3.dll".as_ptr().cast()) };
        }
        if h.is_null() {
            return Err("failed to load winsqlite3.dll or sqlite3.dll".to_string());
        }
        let mut out = [std::ptr::null_mut(); 13];
        for (slot, &name) in out.iter_mut().zip(&SQLITE_SYMS) {
            let p = unsafe { GetProcAddress(h, name.as_ptr()) };
            if p.is_null() {
                return Err("missing sqlite3 symbol".to_string());
            }
            *slot = p;
        }
        Ok(out)
    }

    #[inline(always)]
    unsafe fn fn_cast<T>(p: *mut c_void) -> T {
        unsafe { std::mem::transmute_copy(&p) }
    }

    pub(super) fn load() -> Result<&'static SqliteFns, String> {
        let p = SQLITE_API.load(Ordering::Acquire);
        if !p.is_null() {
            return Ok(unsafe { &*p });
        }
        let s = load_raw_syms()?;
        let fns = Box::into_raw(Box::new(unsafe {
            SqliteFns {
                open_v2: fn_cast(s[0]),
                close: fn_cast(s[1]),
                prepare_v2: fn_cast(s[2]),
                step: fn_cast(s[3]),
                finalize: fn_cast(s[4]),
                column_count: fn_cast(s[5]),
                column_name: fn_cast(s[6]),
                column_type: fn_cast(s[7]),
                column_int64: fn_cast(s[8]),
                column_double: fn_cast(s[9]),
                column_text: fn_cast(s[10]),
                column_bytes: fn_cast(s[11]),
                errmsg: fn_cast(s[12]),
            }
        }));
        match SQLITE_API.compare_exchange(std::ptr::null_mut(), fns, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(unsafe { &*fns }),
            Err(existing) => {
                drop(unsafe { Box::from_raw(fns) });
                Ok(unsafe { &*existing })
            }
        }
    }

    struct DbGuard {
        api: &'static SqliteFns,
        db: *mut c_void,
    }
    impl Drop for DbGuard {
        fn drop(&mut self) {
            if !self.db.is_null() {
                unsafe { (self.api.close)(self.db) };
            }
        }
    }

    struct StmtGuard {
        api: &'static SqliteFns,
        stmt: *mut c_void,
    }
    impl Drop for StmtGuard {
        fn drop(&mut self) {
            if !self.stmt.is_null() {
                unsafe { (self.api.finalize)(self.stmt) };
            }
        }
    }

    fn errmsg(api: &SqliteFns, db: *mut c_void) -> String {
        if db.is_null() {
            return "out of memory".to_string();
        }
        let p = unsafe { (api.errmsg)(db) };
        if p.is_null() {
            "unknown error".to_string()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }

    pub(super) fn query_readonly(api: &'static SqliteFns, db_path: &str, sql: &str) -> Result<Value, String> {
        let cpath = CString::new(db_path).map_err(|_| "invalid database path".to_string())?;
        let csql = CString::new(sql).map_err(|_| "SQL query contains interior NUL byte".to_string())?;
        let mut db: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (api.open_v2)(cpath.as_ptr(), &mut db, SQLITE_OPEN_READONLY, std::ptr::null()) };
        let _db_guard = DbGuard { api, db };
        if rc != SQLITE_OK {
            return Err(format!("sqlite3 error: {}", errmsg(api, db)));
        }

        let mut ptr = csql.as_ptr();
        let mut last_rows: Vec<Value> = Vec::new();
        while unsafe { *ptr } != 0 {
            let mut stmt: *mut c_void = std::ptr::null_mut();
            let mut tail: *const c_char = std::ptr::null();
            let prc = unsafe { (api.prepare_v2)(db, ptr, -1, &mut stmt, &mut tail) };
            if prc != SQLITE_OK {
                return Err(format!("sqlite3 error: {}", errmsg(api, db)));
            }
            if !stmt.is_null() {
                let _stmt_guard = StmtGuard { api, stmt };
                let col_count = unsafe { (api.column_count)(stmt) };
                let mut col_names = Vec::with_capacity(col_count.max(0) as usize);
                for c in 0..col_count {
                    let np = unsafe { (api.column_name)(stmt, c) };
                    let name = if np.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(np) }.to_string_lossy().into_owned()
                    };
                    col_names.push(name);
                }
                let mut rows = Vec::new();
                loop {
                    let src = unsafe { (api.step)(stmt) };
                    if src == SQLITE_ROW {
                        let mut entries = Vec::with_capacity(col_names.len());
                        for (i, name) in col_names.iter().enumerate() {
                            let c = i as c_int;
                            let val = match unsafe { (api.column_type)(stmt, c) } {
                                SQLITE_INTEGER => Value::int(unsafe { (api.column_int64)(stmt, c) }),
                                SQLITE_FLOAT => Value::num(unsafe { (api.column_double)(stmt, c) }),
                                SQLITE_TEXT => {
                                    let p = unsafe { (api.column_text)(stmt, c) };
                                    let n = unsafe { (api.column_bytes)(stmt, c) }.max(0) as usize;
                                    if p.is_null() || n == 0 {
                                        Value::String(String::new())
                                    } else {
                                        let bytes = unsafe { std::slice::from_raw_parts(p, n) };
                                        Value::String(String::from_utf8_lossy(bytes).into_owned())
                                    }
                                }
                                SQLITE_BLOB => {
                                    let p = unsafe { (api.column_text)(stmt, c) };
                                    let n = unsafe { (api.column_bytes)(stmt, c) }.max(0) as usize;
                                    if p.is_null() || n == 0 {
                                        Value::String(String::new())
                                    } else {
                                        let bytes = unsafe { std::slice::from_raw_parts(p, n) };
                                        Value::String(crate::crypto::to_hex(bytes))
                                    }
                                }
                                _ => Value::Null,
                            };
                            entries.push((name.clone(), val));
                        }
                        rows.push(Value::Object(entries));
                    } else if src == SQLITE_DONE {
                        break;
                    } else {
                        return Err(format!("sqlite3 error: {}", errmsg(api, db)));
                    }
                }
                if col_count > 0 || !rows.is_empty() {
                    last_rows = rows;
                }
            }
            if tail.is_null() || tail == ptr {
                break;
            }
            ptr = tail;
        }
        Ok(Value::Array(last_rows))
    }
}

fn sqlite_query_native(db_path: &str, sql: &str) -> Option<Result<Value, String>> {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        let api = sqlite_ffi::load().ok()?;
        Some(sqlite_ffi::query_readonly(api, db_path, sql))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (db_path, sql);
        None
    }
}

fn cmd_sqlite(args: &Args) -> Result<(), String> {
    let db_path = args.req_pos(0, "db.sqlite")?;
    let sql = args.pos(1);

    // Pure-Rust SQLite3 header inspection (read only first 100 bytes instead of whole DB!)
    let mut f = std::fs::File::open(db_path).map_err(|e| format!("cannot read '{db_path}': {e}"))?;
    let file_size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut header_bytes = [0u8; 100];
    std::io::Read::read_exact(&mut f, &mut header_bytes)
        .map_err(|_| format!("'{db_path}' is not a valid SQLite 3 database"))?;
    if !header_bytes.starts_with(b"SQLite format 3\0") {
        return Err(format!("'{db_path}' is not a valid SQLite 3 database"));
    }
    let page_size = {
        let raw = u16::from_be_bytes([header_bytes[16], header_bytes[17]]);
        if raw == 1 { 65536u32 } else { raw as u32 }
    };
    let page_count = u32::from_be_bytes([
        header_bytes[28],
        header_bytes[29],
        header_bytes[30],
        header_bytes[31],
    ]);
    let encoding_code = u32::from_be_bytes([
        header_bytes[56],
        header_bytes[57],
        header_bytes[58],
        header_bytes[59],
    ]);
    let encoding = match encoding_code {
        1 => "UTF-8",
        2 => "UTF-16le",
        3 => "UTF-16be",
        _ => "unknown",
    };

    if let Some(query) = sql {
        if let Some(native_res) = sqlite_query_native(db_path, query) {
            let rows = native_res?;
            print_json(&rows, !args.has("minify"));
            return Ok(());
        }
        let bin = resolve_tool("sqlite3").ok_or_else(|| {
            "sqlite3 library and CLI binary not found (run 'dakun env ensure sqlite3')".to_string()
        })?;
        let (code, stdout, stderr) =
            run_cmd_capture(&bin, &["-readonly", "-json", db_path, query])?;
        if code != 0 {
            return Err(format!("sqlite3 error: {}", stderr.trim()));
        }
        let trimmed = stdout.trim();
        let rows = if trimmed.is_empty() {
            Value::Array(Vec::new())
        } else {
            json::parse(trimmed)?
        };
        print_json(&rows, !args.has("minify"));
        return Ok(());
    }

    // Default: schema & table summary
    const SCHEMA_SQL: &str =
        "SELECT type, name, sql FROM sqlite_master WHERE type IN ('table','view') ORDER BY name;";
    let mut tables = Value::Array(Vec::new());
    let has_sqlite = if let Some(native_res) = sqlite_query_native(db_path, SCHEMA_SQL) {
        if let Ok(v) = native_res {
            tables = v;
        }
        true
    } else if let Some(bin) = resolve_tool("sqlite3") {
        let (code, stdout, _) = run_cmd_capture(&bin, &["-readonly", "-json", db_path, SCHEMA_SQL])?;
        if code == 0
            && !stdout.trim().is_empty()
            && let Ok(v) = json::parse(stdout.trim())
        {
            tables = v;
        }
        true
    } else {
        false
    };

    let mut pairs = vec![
        ("path", Value::str_val(db_path)),
        ("size_bytes", Value::uint(file_size)),
        ("page_size", Value::uint(page_size as u64)),
        ("page_count", Value::uint(page_count as u64)),
        ("text_encoding", Value::str_val(encoding)),
        ("tables", tables),
    ];
    if !has_sqlite {
        pairs.push((
            "note",
            Value::str_val("sqlite3 library/CLI not found; run 'dakun env ensure sqlite3' to inspect tables and run queries"),
        ));
    }
    print_json(&Value::obj(pairs), !args.has("minify"));
    Ok(())
}

// --- UTF-8 / BOM / UTF-16LE / cp1252 Detector & Fixer ---

fn cmd_utf8(args: &Args) -> Result<(), String> {
    let file = args.req_pos(0, "file")?;
    let bytes = std::fs::read(file).map_err(|e| format!("failed reading '{file}': {e}"))?;

    let (encoding, has_bom, decoded) = detect_and_decode(&bytes);
    let crlf_count = decoded.matches("\r\n").count();
    let lf_only = decoded.matches('\n').count().saturating_sub(crlf_count);
    let line_endings = if crlf_count > 0 && lf_only > 0 {
        "mixed"
    } else if crlf_count > 0 {
        "crlf"
    } else if lf_only > 0 {
        "lf"
    } else {
        "none"
    };

    let mut fixed = false;
    if args.has("fix") || args.has("in-place") || args.opt("out").is_some() {
        let mut normalized = decoded.clone();
        if args.has("crlf") {
            normalized = normalized.replace("\r\n", "\n").replace('\n', "\r\n");
        } else if args.has("lf") || args.has("fix") {
            normalized = normalized.replace("\r\n", "\n");
        }
        let target = args.opt("out").unwrap_or(file);
        std::fs::write(target, normalized.as_bytes())
            .map_err(|e| format!("failed writing '{target}': {e}"))?;
        fixed = true;
    }

    let report = Value::obj(vec![
        ("path", Value::str_val(file)),
        ("size_bytes", Value::uint(bytes.len() as u64)),
        ("detected_encoding", Value::str_val(encoding)),
        ("has_bom", Value::Bool(has_bom)),
        ("line_endings", Value::str_val(line_endings)),
        ("crlf_lines", Value::uint(crlf_count as u64)),
        ("lf_lines", Value::uint(lf_only as u64)),
        ("clean_utf8_no_bom", Value::Bool(encoding == "utf-8" && !has_bom)),
        ("written", Value::Bool(fixed)),
    ]);
    print_json(&report, !args.has("minify"));
    Ok(())
}

pub fn detect_and_decode(bytes: &[u8]) -> (&'static str, bool, String) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (
            "utf-8-bom",
            true,
            String::from_utf8_lossy(rest).into_owned(),
        );
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return ("utf-16le", true, decode_utf16_le(rest));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return ("utf-16be", true, decode_utf16_be(rest));
    }
    // Heuristic BOM-less UTF-16LE detection (common in Windows PowerShell 5.1 output!)
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let nul_odd = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        let nul_even = bytes.iter().step_by(2).filter(|&&b| b == 0).count();
        let half = bytes.len() / 2;
        if nul_odd * 4 > half * 3 && nul_even * 10 < half {
            return ("utf-16le-nobom", false, decode_utf16_le(bytes));
        }
        if nul_even * 4 > half * 3 && nul_odd * 10 < half {
            return ("utf-16be-nobom", false, decode_utf16_be(bytes));
        }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return ("utf-8", false, s.to_string());
    }
    // Fallback Windows-1252 (cp1252) decode
    ("cp1252", false, decode_cp1252(bytes))
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_cp1252(bytes: &[u8]) -> String {
    const CP1252_EXTRA: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}',
        '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if (0x80..=0x9F).contains(&b) {
            out.push(CP1252_EXTRA[(b - 0x80) as usize]);
        } else {
            out.push(b as char);
        }
    }
    out
}

// --- Math, Stats & Unit Evaluator ---

fn cmd_calc(args: &Args) -> Result<(), String> {
    if let Some(first) = args.opt("stats") {
        // Accept both `--stats "1,2,3"` and `--stats 1 2 3` (the rest land in positionals).
        let mut nums_raw = first.to_string();
        for p in &args.positionals {
            nums_raw.push(' ');
            nums_raw.push_str(p);
        }
        let mut nums: Vec<f64> = nums_raw
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<f64>().map_err(|_| format!("invalid number '{s}'")))
            .collect::<Result<_, _>>()?;
        if nums.is_empty() {
            return Err("no numbers provided for --stats".to_string());
        }
        crate::cli::sort_by(&mut nums, |a, b| a.total_cmp(b));
        let n = nums.len() as f64;
        let sum: f64 = nums.iter().sum();
        let mean = sum / n;
        let var: f64 = nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n;
        let pct = |p: f64| -> f64 {
            let idx = ((p / 100.0) * (nums.len().saturating_sub(1)) as f64).round() as usize;
            nums[idx.min(nums.len() - 1)]
        };
        let out = Value::obj(vec![
            ("count", Value::uint(nums.len() as u64)),
            ("sum", Value::num(sum)),
            ("min", Value::num(nums[0])),
            ("max", Value::num(*nums.last().unwrap())),
            ("mean", Value::num(mean)),
            ("stddev", Value::num(var.sqrt())),
            ("p50", Value::num(pct(50.0))),
            ("p95", Value::num(pct(95.0))),
            ("p99", Value::num(pct(99.0))),
        ]);
        print_json(&out, !args.has("minify"));
        return Ok(());
    }

    let expr = args.positionals.join(" ");
    if expr.trim().is_empty() {
        return Err("usage: dakun data calc \"(1024 * 768) / 1000\"".to_string());
    }
    if let Some((lhs, target)) = split_conversion(&expr) {
        return cmd_convert_units(args, &expr, lhs, target);
    }
    let val = eval_math(&expr)?;
    if args.has("raw") {
        crate::cli::write_stdout_line(&val.to_string());
    } else {
        let mut pairs = vec![("expr", Value::str_val(expr)), ("result", Value::num(val))];
        if val.fract() == 0.0 && val >= 0.0 && val <= u64::MAX as f64 {
            let u = val as u64;
            pairs.push(("hex", Value::str_val(format!("0x{u:x}"))));
            pairs.push(("bin", Value::str_val(format!("0b{u:b}"))));
        }
        print_json(&Value::obj(pairs), !args.has("minify"));
    }
    Ok(())
}

/// Split `"<expr> to <unit>"` / `"<expr> in <unit>"` on the last such keyword.
fn split_conversion(expr: &str) -> Option<(&str, &str)> {
    let lower = expr.to_ascii_lowercase();
    let idx = [" to ", " in ", " as "]
        .iter()
        .filter_map(|k| lower.rfind(k).map(|i| (i, k.len())))
        .max_by_key(|(i, _)| *i)?;
    let (lhs, target) = (expr[..idx.0].trim(), expr[idx.0 + idx.1..].trim());
    if lhs.is_empty() || target.is_empty() || target.contains(' ') {
        return None;
    }
    Some((lhs, target))
}

#[derive(Clone, Copy, PartialEq)]
enum Dim {
    Length,
    Mass,
    Time,
    Temp,
    Bytes,
    Volume,
    Speed,
    Angle,
}

/// (dimension, factor to base unit). Temperatures use the factor as an id (C=0, F=1, K=2).
fn unit_info(u: &str) -> Option<(Dim, f64)> {
    use Dim::*;
    let lu = u.to_ascii_lowercase();
    let r = match lu.as_str() {
        "m" | "meter" | "meters" | "metre" | "metres" => (Length, 1.0),
        "km" | "kilometer" | "kilometers" => (Length, 1000.0),
        "cm" => (Length, 0.01),
        "mm" => (Length, 0.001),
        "um" | "micron" | "microns" => (Length, 1e-6),
        "nm" => (Length, 1e-9),
        "mi" | "mile" | "miles" => (Length, 1609.344),
        "yd" | "yard" | "yards" => (Length, 0.9144),
        "ft" | "foot" | "feet" => (Length, 0.3048),
        "inch" | "inches" => (Length, 0.0254),
        "nmi" => (Length, 1852.0),
        "kg" | "kilogram" | "kilograms" => (Mass, 1.0),
        "g" | "gram" | "grams" => (Mass, 0.001),
        "mg" => (Mass, 1e-6),
        "lb" | "lbs" | "pound" | "pounds" => (Mass, 0.453_592_37),
        "oz" | "ounce" | "ounces" => (Mass, 0.028_349_523_125),
        "s" | "sec" | "secs" | "second" | "seconds" => (Time, 1.0),
        "ms" => (Time, 1e-3),
        "us" => (Time, 1e-6),
        "ns" => (Time, 1e-9),
        "min" | "mins" | "minute" | "minutes" => (Time, 60.0),
        "h" | "hr" | "hrs" | "hour" | "hours" => (Time, 3600.0),
        "d" | "day" | "days" => (Time, 86400.0),
        "wk" | "week" | "weeks" => (Time, 604_800.0),
        "c" | "celsius" => (Temp, 0.0),
        "f" | "fahrenheit" => (Temp, 1.0),
        "k" | "kelvin" => (Temp, 2.0),
        "b" | "byte" | "bytes" => (Bytes, 1.0),
        "kb" | "kib" => (Bytes, 1024.0),
        "mb" | "mib" => (Bytes, 1024.0 * 1024.0),
        "gb" | "gib" => (Bytes, 1024.0 * 1024.0 * 1024.0),
        "tb" | "tib" => (Bytes, 1024.0 * 1024.0 * 1024.0 * 1024.0),
        "l" | "liter" | "liters" | "litre" | "litres" => (Volume, 1.0),
        "ml" => (Volume, 0.001),
        "gal" | "gallon" | "gallons" => (Volume, 3.785_411_784),
        "floz" => (Volume, 0.029_573_529_562_5),
        "mps" => (Speed, 1.0),
        "kph" | "kmh" => (Speed, 1.0 / 3.6),
        "mph" => (Speed, 0.447_04),
        "knot" | "knots" | "kn" => (Speed, 0.514_444),
        "deg" | "degree" | "degrees" => (Angle, std::f64::consts::PI / 180.0),
        "rad" | "radian" | "radians" => (Angle, 1.0),
        _ => return None,
    };
    Some(r)
}

fn temp_to_k(v: f64, id: f64) -> f64 {
    if id == 0.0 { v + 273.15 } else if id == 1.0 { (v - 32.0) * 5.0 / 9.0 + 273.15 } else { v }
}

fn temp_from_k(v: f64, id: f64) -> f64 {
    if id == 0.0 { v - 273.15 } else if id == 1.0 { (v - 273.15) * 9.0 / 5.0 + 32.0 } else { v }
}

/// Split a trailing unit word off an expression: "10 km" / "10km" / "(2+3) ft".
fn split_trailing_unit(lhs: &str) -> Option<(&str, &str)> {
    let t = lhs.trim_end();
    let start = t
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_alphabetic())
        .last()
        .map(|(i, _)| i)?;
    let (num, unit) = (t[..start].trim_end(), &t[start..]);
    if num.is_empty() { None } else { Some((num, unit)) }
}

fn cmd_convert_units(args: &Args, expr: &str, lhs: &str, target: &str) -> Result<(), String> {
    let base = match target.to_ascii_lowercase().as_str() {
        "hex" => Some(16),
        "bin" | "binary" => Some(2),
        "oct" | "octal" => Some(8),
        "dec" | "decimal" => Some(10),
        _ => None,
    };
    if let Some(radix) = base {
        let v = eval_math(lhs)?;
        if v.fract() != 0.0 || v < 0.0 || v > u64::MAX as f64 {
            return Err(format!("base conversion needs a non-negative integer, got {v}"));
        }
        let u = v as u64;
        let s = match radix {
            16 => format!("0x{u:x}"),
            2 => format!("0b{u:b}"),
            8 => format!("0o{u:o}"),
            _ => u.to_string(),
        };
        if args.has("raw") {
            crate::cli::write_stdout_line(&s);
        } else {
            print_json(
                &Value::obj(vec![("expr", Value::str_val(expr)), ("value", Value::num(v)), ("result", Value::str_val(s))]),
                !args.has("minify"),
            );
        }
        return Ok(());
    }

    let (tdim, tfac) = unit_info(target).ok_or_else(|| {
        format!("unknown target unit '{target}' (try m, km, mi, ft, kg, lb, s, min, h, c, f, k, mb, gb, l, gal, mph, deg, hex, bin)")
    })?;
    // Byte sizes are parsed natively by the evaluator ("1.5GB"); bare numbers are bytes.
    let (val_base, from_unit) = match split_trailing_unit(lhs).and_then(|(n, u)| unit_info(u).map(|i| (n, u, i))) {
        Some((num, u, (dim, fac))) => {
            if dim != tdim {
                return Err(format!("cannot convert '{u}' to '{target}': different kinds of unit"));
            }
            let v = eval_math(num)?;
            (if dim == Dim::Temp { temp_to_k(v, fac) } else { v * fac }, u.to_string())
        }
        None if tdim == Dim::Bytes => (eval_math(lhs)?, "bytes".to_string()),
        None => return Err(format!("'{lhs}' has no unit to convert from (e.g. \"10 km to mi\")")),
    };
    let out = if tdim == Dim::Temp { temp_from_k(val_base, tfac) } else { val_base / tfac };
    let out = (out * 1e9).round() / 1e9;
    if args.has("raw") {
        crate::cli::write_stdout_line(&out.to_string());
    } else {
        print_json(
            &Value::obj(vec![
                ("expr", Value::str_val(expr)),
                ("result", Value::num(out)),
                ("from", Value::str_val(from_unit)),
                ("unit", Value::str_val(target)),
            ]),
            !args.has("minify"),
        );
    }
    Ok(())
}

fn eval_math(input: &str) -> Result<f64, String> {
    let mut p = MathParser {
        s: input.as_bytes(),
        pos: 0,
    };
    let v = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.s.len() {
        return Err(format!("unexpected token at '{}'", &input[p.pos..]));
    }
    Ok(v)
}

struct MathParser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut left = self.parse_term()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    left += self.parse_term()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    left -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut left = self.parse_power()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    left *= self.parse_power()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    left /= self.parse_power()?;
                }
                Some(b'%') => {
                    self.pos += 1;
                    left %= self.parse_power()?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_unary()?;
        self.skip_ws();
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        self.skip_ws();
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let v = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(b')') {
                return Err("missing closing ')'".to_string());
            }
            self.pos += 1;
            return Ok(v);
        }
        if matches!(self.peek(), Some(b'a'..=b'z' | b'A'..=b'Z')) {
            let start = self.pos;
            while matches!(self.peek(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')) {
                self.pos += 1;
            }
            let ident = std::str::from_utf8(&self.s[start..self.pos])
                .unwrap_or("")
                .to_ascii_lowercase();
            if ident == "pi" {
                return Ok(std::f64::consts::PI);
            }
            if ident == "e" {
                return Ok(std::f64::consts::E);
            }
            self.skip_ws();
            if self.peek() != Some(b'(') {
                return Err(format!("unknown identifier '{ident}'"));
            }
            self.pos += 1;
            let arg = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(b')') {
                return Err(format!("missing ')' after {ident}(...)"));
            }
            self.pos += 1;
            return match ident.as_str() {
                "sqrt" => Ok(arg.sqrt()),
                "abs" => Ok(arg.abs()),
                "floor" => Ok(arg.floor()),
                "ceil" => Ok(arg.ceil()),
                "round" => Ok(arg.round()),
                "ln" => Ok(arg.ln()),
                "log10" => Ok(arg.log10()),
                "log2" => Ok(arg.log2()),
                "sin" => Ok(arg.sin()),
                "cos" => Ok(arg.cos()),
                "tan" => Ok(arg.tan()),
                _ => Err(format!("unknown function '{ident}'")),
            };
        }
        // Hex / binary / decimal number with optional byte suffix (KB, MB, GB)
        let start = self.pos;
        if self.s[self.pos..].starts_with(b"0x") || self.s[self.pos..].starts_with(b"0X") {
            self.pos += 2;
            let hstart = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')) {
                self.pos += 1;
            }
            let hex = std::str::from_utf8(&self.s[hstart..self.pos]).unwrap_or("");
            let u = u64::from_str_radix(hex, 16).map_err(|_| format!("invalid hex 0x{hex}"))?;
            return Ok(u as f64);
        }
        while matches!(self.peek(), Some(b'0'..=b'9' | b'.' | b'_')) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!("expected number at offset {}", self.pos));
        }
        let num_str: String = std::str::from_utf8(&self.s[start..self.pos])
            .unwrap_or("")
            .replace('_', "");
        let mut val = num_str
            .parse::<f64>()
            .map_err(|_| format!("invalid number '{num_str}'"))?;
        // Optional unit suffix: KiB, MiB, GiB, KB, MB, GB
        let suf_start = self.pos;
        while matches!(self.peek(), Some(b'a'..=b'z' | b'A'..=b'Z')) {
            self.pos += 1;
        }
        if self.pos > suf_start {
            let suf = std::str::from_utf8(&self.s[suf_start..self.pos])
                .unwrap_or("")
                .to_ascii_lowercase();
            val *= match suf.as_str() {
                "kb" | "kib" | "k" => 1024.0,
                "mb" | "mib" | "m" => 1024.0 * 1024.0,
                "gb" | "gib" | "g" => 1024.0 * 1024.0 * 1024.0,
                "tb" | "tib" | "t" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
                _ => return Err(format!("unknown unit suffix '{suf}'")),
            };
        }
        Ok(val)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod sqlite_tests {
    use super::*;
    use std::ffi::{CString, c_char, c_void};

    fn create_test_db(api: &sqlite_ffi::SqliteFns, path: &str, stmts: &[&str]) {
        const SQLITE_OPEN_READWRITE_CREATE: std::ffi::c_int = 6;
        let cpath = CString::new(path).unwrap();
        let mut db: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            (api.open_v2)(cpath.as_ptr(), &mut db, SQLITE_OPEN_READWRITE_CREATE, std::ptr::null())
        };
        assert_eq!(rc, 0, "open_v2 failed");
        for sql in stmts {
            let csql = CString::new(*sql).unwrap();
            let mut stmt: *mut c_void = std::ptr::null_mut();
            let mut tail: *const c_char = std::ptr::null();
            let prc = unsafe { (api.prepare_v2)(db, csql.as_ptr(), -1, &mut stmt, &mut tail) };
            assert_eq!(prc, 0, "prepare_v2 failed for {sql}");
            let src = unsafe { (api.step)(stmt) };
            assert!(src == 101 || src == 100, "step failed ({src}) for {sql}");
            unsafe { (api.finalize)(stmt) };
        }
        unsafe { (api.close)(db) };
    }

    #[test]
    fn native_sqlite_queries_schema_and_readonly() {
        let api = match sqlite_ffi::load() {
            Ok(a) => a,
            Err(e) => {
                if cfg!(any(target_os = "macos", target_os = "windows")) {
                    panic!("expected system sqlite3 library on this OS: {e}");
                }
                return;
            }
        };

        let db_path = std::env::temp_dir().join(format!("dakun_sqlite_test_{}.db", crate::cli::get_pid()));
        let _ = std::fs::remove_file(&db_path);
        let db_str = db_path.to_string_lossy().into_owned();

        create_test_db(
            api,
            &db_str,
            &[
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT, score REAL, raw BLOB, note TEXT)",
                "CREATE VIEW top_items AS SELECT name, score FROM items WHERE score > 50",
                "INSERT INTO items VALUES (1, 'alpha', 98.5, X'DE00ADBEEF', NULL)",
                "INSERT INTO items VALUES (2, 'beta', 42.0, X'', 'ok')",
            ],
        );

        // 1. All column types (INTEGER, TEXT, FLOAT, BLOB with embedded NUL, NULL)
        let rows = sqlite_ffi::query_readonly(api, &db_str, "SELECT * FROM items ORDER BY id;")
            .expect("select should succeed");
        let arr = rows.as_array().expect("rows should be array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].get("id").and_then(Value::as_f64), Some(1.0));
        assert_eq!(arr[0].get("name").and_then(Value::as_str), Some("alpha"));
        assert_eq!(arr[0].get("score").and_then(Value::as_f64), Some(98.5));
        assert_eq!(arr[0].get("raw").and_then(Value::as_str), Some("de00adbeef"));
        assert_eq!(arr[0].get("note"), Some(&Value::Null));
        assert_eq!(arr[1].get("raw").and_then(Value::as_str), Some(""));
        assert_eq!(arr[1].get("note").and_then(Value::as_str), Some("ok"));

        // 2. Multi-statement SQL returns last statement yielding columns/rows, ignoring trailing comments
        let multi = sqlite_ffi::query_readonly(
            api,
            &db_str,
            "SELECT 1 AS first; SELECT name FROM top_items; /* trailing */  ",
        )
        .expect("multi-statement should succeed");
        let marr = multi.as_array().unwrap();
        assert_eq!(marr.len(), 1);
        assert_eq!(marr[0].get("name").and_then(Value::as_str), Some("alpha"));

        // 3. Empty result set
        let empty = sqlite_ffi::query_readonly(api, &db_str, "SELECT * FROM items WHERE id = 999;")
            .expect("empty select should succeed");
        assert_eq!(empty.as_array().unwrap().len(), 0);

        // 4. Schema summary query
        let schema = sqlite_ffi::query_readonly(
            api,
            &db_str,
            "SELECT type, name, sql FROM sqlite_master WHERE type IN ('table','view') ORDER BY name;",
        )
        .expect("schema query should succeed");
        let sarr = schema.as_array().unwrap();
        assert_eq!(sarr.len(), 2);
        assert_eq!(sarr[0].get("name").and_then(Value::as_str), Some("items"));
        assert_eq!(sarr[1].get("name").and_then(Value::as_str), Some("top_items"));

        // 5. Read-only safety blocks writes
        let write_err = sqlite_ffi::query_readonly(api, &db_str, "INSERT INTO items (id) VALUES (3);")
            .expect_err("write must fail on readonly connection");
        assert!(
            write_err.to_ascii_lowercase().contains("readonly"),
            "unexpected readonly error: {write_err}"
        );

        // 6. Syntax error reported cleanly
        let syn_err = sqlite_ffi::query_readonly(api, &db_str, "SELEC * FROM items;")
            .expect_err("syntax error must fail");
        assert!(
            syn_err.contains("sqlite3 error"),
            "unexpected syntax error: {syn_err}"
        );

        let _ = std::fs::remove_file(&db_path);
    }
}
