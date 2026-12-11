//! Pure-Rust RFC 8259 JSON AST, parser, serializer, diff, and jq-like query engine.

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    #[inline(never)]
    pub fn obj(pairs: Vec<(&str, Value)>) -> Self {
        let mut out = Vec::with_capacity(pairs.len());
        for (k, v) in pairs {
            out.push((k.to_string(), v));
        }
        Value::Object(out)
    }

    pub fn str_val(s: impl AsRef<str>) -> Self {
        Self::from_str_slice(s.as_ref())
    }

    #[inline(never)]
    fn from_str_slice(s: &str) -> Self {
        Value::String(s.to_string())
    }

    pub fn num(n: f64) -> Self {
        if n.is_finite() {
            Value::Number(n)
        } else {
            Value::Null
        }
    }

    pub fn int(n: i64) -> Self {
        Value::Number(n as f64)
    }

    pub fn uint(n: u64) -> Self {
        Value::Number(n as f64)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(o) => Some(o.as_slice()),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    pub fn is_truthy(&self) -> bool {
        !matches!(self, Value::Null | Value::Bool(false))
    }

    pub fn sort_keys(&self) -> Value {
        match self {
            Value::Array(arr) => Value::Array(arr.iter().map(|v| v.sort_keys()).collect()),
            Value::Object(entries) => {
                let mut sorted: Vec<(String, Value)> = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    let sv = v.sort_keys();
                    if let Some(slot) = sorted.iter_mut().find(|(ek, _)| ek == k) {
                        slot.1 = sv;
                    } else {
                        sorted.push((k.clone(), sv));
                    }
                }
                crate::cli::sort_by(&mut sorted, |a, b| a.0.cmp(&b.0));
                Value::Object(sorted)
            }
            other => other.clone(),
        }
    }

    #[inline(never)]
    pub fn to_compact_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out, false, 0);
        out
    }

    #[inline(never)]
    pub fn to_pretty_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out, true, 0);
        out
    }

    fn write_json(&self, out: &mut String, pretty: bool, indent: usize) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => {
                if !n.is_finite() {
                    out.push_str("null");
                } else if n.fract() == 0.0 && *n >= -9_007_199_254_740_992.0 && *n <= 9_007_199_254_740_992.0 {
                    let _ = write!(out, "{}", *n as i64);
                } else {
                    let _ = write!(out, "{n}");
                }
            }
            Value::String(s) => write_escaped_str(out, s),
            Value::Array(arr) => {
                if arr.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, item) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                        push_indent(out, indent + 2);
                    }
                    item.write_json(out, pretty, indent + 2);
                }
                if pretty {
                    out.push('\n');
                    push_indent(out, indent);
                }
                out.push(']');
            }
            Value::Object(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                        push_indent(out, indent + 2);
                    }
                    write_escaped_str(out, k);
                    if pretty {
                        out.push_str(": ");
                    } else {
                        out.push(':');
                    }
                    v.write_json(out, pretty, indent + 2);
                }
                if pretty {
                    out.push('\n');
                    push_indent(out, indent);
                }
                out.push('}');
            }
        }
    }
}

fn push_indent(out: &mut String, n: usize) {
    for _ in 0..n {
        out.push(' ');
    }
}

pub fn write_escaped_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

const MAX_DEPTH: usize = 512;

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = Parser {
        bytes: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    p.skip_ws();
    let v = p.parse_value()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("trailing characters at byte {}", p.pos));
    }
    Ok(v)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_lit(b"null", Value::Null),
            Some(b't') => self.parse_lit(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_lit(b"false", Value::Bool(false)),
            Some(b'"') => self.parse_string().map(Value::String),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(format!(
                "unexpected byte '{}' at offset {}",
                c as char, self.pos
            )),
            None => Err("unexpected end of JSON input".to_string()),
        }
    }

    fn parse_lit(&mut self, lit: &[u8], val: Value) -> Result<Value, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err("unterminated escape sequence".to_string());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                        continue;
                                    }
                                }
                            }
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        } else {
                            out.push('\u{FFFD}');
                        }
                    }
                    other => return Err(format!("invalid escape '\\{}'", other as char)),
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                // Decode UTF-8 multi-byte sequence
                let start = self.pos - 1;
                while self.pos < self.bytes.len() && (self.bytes[self.pos] & 0xC0) == 0x80 {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|e| format!("invalid UTF-8 in string: {e}"))?;
                out.push_str(s);
            }
        }
        Err("unterminated string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("incomplete \\uXXXX escape".to_string());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid hex escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| format!("invalid hex escape: {s}"))
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_string())?;
        let n = s
            .parse::<f64>()
            .map_err(|_| format!("invalid number '{s}' at byte {start}"))?;
        Ok(Value::Number(n))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.depth += 1;
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.depth += 1;
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Object(entries));
        }
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            let v = self.parse_value()?;
            entries.push((k, v));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Value::Object(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

/// Lightweight jq-style query engine supporting pipelines:
/// `.`, `.a.b`, `.[0]`, `.[]`, `keys`, `values`, `length`, `type`, `reverse`, `unique`,
/// `first`, `last`, `flatten`, `select(.k == "v")`, `select(.k != "v")`, `select(.k > 10)`.
pub fn query(root: &Value, expr: &str) -> Result<Vec<Value>, String> {
    let stages = split_pipeline(expr);
    let mut current = vec![root.clone()];
    for stage in stages {
        let s = stage.trim();
        if s.is_empty() || s == "." {
            continue;
        }
        let mut next = Vec::new();
        for item in &current {
            eval_stage(item, s, &mut next)?;
        }
        current = next;
    }
    Ok(current)
}

fn split_pipeline(expr: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut depth = 0i32;
    let mut chars = expr.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            in_str = !in_str;
            cur.push(c);
        } else if !in_str && (c == '(' || c == '[') {
            depth += 1;
            cur.push(c);
        } else if !in_str && (c == ')' || c == ']') {
            depth -= 1;
            cur.push(c);
        } else if !in_str && depth == 0 && c == '|' {
            parts.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn eval_stage(val: &Value, stage: &str, out: &mut Vec<Value>) -> Result<(), String> {
    match stage {
        "keys" => match val {
            Value::Object(o) => {
                let mut ks: Vec<String> = o.iter().map(|(k, _)| k.clone()).collect();
                crate::cli::sort_by(&mut ks, |a, b| a.cmp(b));
                out.push(Value::Array(ks.into_iter().map(Value::String).collect()));
            }
            Value::Array(a) => {
                out.push(Value::Array(
                    (0..a.len()).map(|i| Value::int(i as i64)).collect(),
                ));
            }
            _ => return Err(format!("keys not supported on {}", val.type_name())),
        },
        "values" => match val {
            Value::Object(o) => out.push(Value::Array(o.iter().map(|(_, v)| v.clone()).collect())),
            Value::Array(a) => out.push(Value::Array(a.clone())),
            _ => out.push(val.clone()),
        },
        "length" => {
            let n = match val {
                Value::String(s) => s.chars().count(),
                Value::Array(a) => a.len(),
                Value::Object(o) => o.len(),
                Value::Null => 0,
                _ => return Err(format!("length not supported on {}", val.type_name())),
            };
            out.push(Value::int(n as i64));
        }
        "type" => out.push(Value::str_val(val.type_name())),
        "first" => {
            if let Value::Array(a) = val {
                out.push(a.first().cloned().unwrap_or(Value::Null));
            } else {
                out.push(val.clone());
            }
        }
        "last" => {
            if let Value::Array(a) = val {
                out.push(a.last().cloned().unwrap_or(Value::Null));
            } else {
                out.push(val.clone());
            }
        }
        "reverse" => {
            if let Value::Array(a) = val {
                let mut r = a.clone();
                r.reverse();
                out.push(Value::Array(r));
            } else {
                return Err("reverse requires an array".to_string());
            }
        }
        "unique" => {
            if let Value::Array(a) = val {
                let mut seen = Vec::new();
                for item in a {
                    if !seen.contains(item) {
                        seen.push(item.clone());
                    }
                }
                out.push(Value::Array(seen));
            } else {
                return Err("unique requires an array".to_string());
            }
        }
        "flatten" => {
            if let Value::Array(a) = val {
                let mut flat = Vec::new();
                for item in a {
                    match item {
                        Value::Array(inner) => flat.extend(inner.clone()),
                        other => flat.push(other.clone()),
                    }
                }
                out.push(Value::Array(flat));
            } else {
                return Err("flatten requires an array".to_string());
            }
        }
        _ if stage.starts_with("select(") && stage.ends_with(')') => {
            let inner = &stage[7..stage.len() - 1];
            if eval_predicate(val, inner)? {
                out.push(val.clone());
            }
        }
        _ if stage.starts_with("map(") && stage.ends_with(')') => {
            let inner = &stage[4..stage.len() - 1];
            if let Value::Array(arr) = val {
                let mut mapped = Vec::new();
                for item in arr {
                    mapped.extend(query(item, inner)?);
                }
                out.push(Value::Array(mapped));
            } else {
                return Err("map() requires an array".to_string());
            }
        }
        "sort" => {
            let Value::Array(a) = val else { return Err("sort requires an array".to_string()) };
            let mut r = a.clone();
            crate::cli::sort_by(&mut r, cmp_values);
            out.push(Value::Array(r));
        }
        "min" | "max" | "add" => {
            let Value::Array(a) = val else { return Err(format!("{stage} requires an array")) };
            if stage == "add" {
                let all_num = a.iter().all(|v| v.as_f64().is_some());
                if all_num {
                    out.push(Value::num(a.iter().filter_map(|v| v.as_f64()).sum()));
                } else {
                    let mut s = String::new();
                    for v in a {
                        if let Value::String(x) = v { s.push_str(x) }
                    }
                    out.push(Value::String(s));
                }
            } else {
                let mut r = a.clone();
                crate::cli::sort_by(&mut r, cmp_values);
                let pick = if stage == "min" { r.first() } else { r.last() };
                out.push(pick.cloned().unwrap_or(Value::Null));
            }
        }
        _ if (stage.starts_with("sort_by(") || stage.starts_with("group_by(")) && stage.ends_with(')') => {
            let group = stage.starts_with("group_by(");
            let inner = &stage[if group { 9 } else { 8 }..stage.len() - 1];
            let Value::Array(a) = val else { return Err(format!("{} requires an array", if group { "group_by" } else { "sort_by" })) };
            // Index tiebreak keeps the sort stable, like jq.
            let mut keyed: Vec<(Value, usize, Value)> = Vec::with_capacity(a.len());
            for (i, item) in a.iter().enumerate() {
                let k = query(item, inner)?.into_iter().next().unwrap_or(Value::Null);
                keyed.push((k, i, item.clone()));
            }
            crate::cli::sort_by(&mut keyed, |x, y| cmp_values(&x.0, &y.0).then(x.1.cmp(&y.1)));
            if group {
                let mut groups: Vec<Value> = Vec::new();
                let mut last: Option<Value> = None;
                for (k, _, v) in keyed {
                    if last.as_ref() == Some(&k) {
                        if let Some(Value::Array(g)) = groups.last_mut() { g.push(v) }
                    } else {
                        groups.push(Value::Array(vec![v]));
                        last = Some(k);
                    }
                }
                out.push(Value::Array(groups));
            } else {
                out.push(Value::Array(keyed.into_iter().map(|(_, _, v)| v).collect()));
            }
        }
        _ if stage.starts_with('.') => {
            eval_path(val, stage, out)?;
        }
        // Bare paths like `a.b.2.c` behave like `.a.b.2.c`
        _ if stage.as_bytes().first().is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') => {
            eval_path(val, &format!(".{stage}"), out)?;
        }
        _ => return Err(format!("unsupported query stage: '{stage}'")),
    }
    Ok(())
}

/// jq ordering: null < false < true < numbers < strings < arrays < objects.
fn cmp_values(a: &Value, b: &Value) -> std::cmp::Ordering {
    fn rank(v: &Value) -> u8 {
        match v {
            Value::Null => 0,
            Value::Bool(false) => 1,
            Value::Bool(true) => 2,
            Value::String(_) => 4,
            Value::Array(_) => 5,
            Value::Object(_) => 6,
            _ => 3,
        }
    }
    match (a, b) {
        (Value::String(x), Value::String(y)) => x.cmp(y),
        _ => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => rank(a).cmp(&rank(b)),
        },
    }
}

fn eval_predicate(val: &Value, pred: &str) -> Result<bool, String> {
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some((lhs, rhs)) = pred.split_once(op) {
            let lv = query(val, lhs.trim())?
                .into_iter()
                .next()
                .unwrap_or(Value::Null);
            let rv = parse(rhs.trim())
                .or_else(|_| {
                    query(val, rhs.trim())
                        .map(|v| v.into_iter().next().unwrap_or(Value::Null))
                })
                .unwrap_or_else(|_| Value::str_val(rhs.trim().trim_matches('"')));
            return Ok(match op {
                "==" => lv == rv,
                "!=" => lv != rv,
                ">" => lv.as_f64().zip(rv.as_f64()).is_some_and(|(a, b)| a > b),
                "<" => lv.as_f64().zip(rv.as_f64()).is_some_and(|(a, b)| a < b),
                ">=" => lv.as_f64().zip(rv.as_f64()).is_some_and(|(a, b)| a >= b),
                "<=" => lv.as_f64().zip(rv.as_f64()).is_some_and(|(a, b)| a <= b),
                _ => false,
            });
        }
    }
    let res = query(val, pred)?;
    Ok(res.first().is_some_and(|v| v.is_truthy()))
}

fn eval_path(val: &Value, path: &str, out: &mut Vec<Value>) -> Result<(), String> {
    let mut cur = vec![val.clone()];
    let bytes = path.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'.' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                if bytes[i] == b'[' {
                    continue;
                }
                // Parse field name (optionally quoted)
                let key = if bytes[i] == b'"' {
                    i += 1;
                    let start = i;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    let s = &path[start..i];
                    if i < bytes.len() {
                        i += 1;
                    }
                    s.to_string()
                } else {
                    let start = i;
                    while i < bytes.len() && !matches!(bytes[i], b'.' | b'[' | b'?') {
                        i += 1;
                    }
                    path[start..i].to_string()
                };
                if i < bytes.len() && bytes[i] == b'?' {
                    i += 1;
                }
                let idx = key.parse::<isize>().ok();
                let mut next = Vec::new();
                for item in &cur {
                    let v = match (item, idx) {
                        // `.items.2` indexes arrays, like `.items[2]`
                        (Value::Array(a), Some(n)) => {
                            let u = if n < 0 { a.len().checked_sub(n.unsigned_abs()) } else { Some(n as usize) };
                            u.and_then(|u| a.get(u)).cloned()
                        }
                        _ => item.get(&key).cloned(),
                    };
                    next.push(v.unwrap_or(Value::Null));
                }
                cur = next;
            }
            b'[' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                let inside = path[start..i].trim();
                if i < bytes.len() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'?' {
                    i += 1;
                }
                let mut next = Vec::new();
                if inside.is_empty() {
                    // .[] iterate array or object values
                    for item in &cur {
                        match item {
                            Value::Array(a) => next.extend(a.clone()),
                            Value::Object(o) => next.extend(o.iter().map(|(_, v)| v.clone())),
                            _ => {}
                        }
                    }
                } else if inside.starts_with('"') && inside.ends_with('"') {
                    let key = &inside[1..inside.len() - 1];
                    for item in &cur {
                        next.push(item.get(key).cloned().unwrap_or(Value::Null));
                    }
                } else if let Ok(idx) = inside.parse::<isize>() {
                    for item in &cur {
                        if let Value::Array(a) = item {
                            let resolved = if idx < 0 {
                                a.len().checked_sub((-idx) as usize)
                            } else {
                                Some(idx as usize)
                            };
                            next.push(
                                resolved
                                    .and_then(|u| a.get(u))
                                    .cloned()
                                    .unwrap_or(Value::Null),
                            );
                        } else {
                            next.push(Value::Null);
                        }
                    }
                } else {
                    return Err(format!("invalid bracket expression: [{inside}]"));
                }
                cur = next;
            }
            _ => return Err(format!("unexpected character in path '{path}' at {i}")),
        }
    }

    out.extend(cur);
    Ok(())
}

/// Structural diff between two JSON values.
pub fn diff(a: &Value, b: &Value, prefix: &str, out: &mut Vec<Value>) {
    if a == b {
        return;
    }
    match (a, b) {
        (Value::Object(oa), Value::Object(ob)) => {
            let mut keys: Vec<&str> = oa.iter().map(|(k, _)| k.as_str()).collect();
            for (k, _) in ob {
                if !keys.contains(&k.as_str()) {
                    keys.push(k.as_str());
                }
            }
            crate::cli::sort_by(&mut keys, |a, b| a.cmp(b));
            for k in keys {
                let p = if prefix.is_empty() {
                    format!(".{k}")
                } else {
                    format!("{prefix}.{k}")
                };
                match (a.get(k), b.get(k)) {
                    (Some(va), Some(vb)) => diff(va, vb, &p, out),
                    (Some(va), None) => out.push(Value::obj(vec![
                        ("path", Value::str_val(p)),
                        ("op", Value::str_val("removed")),
                        ("old", va.clone()),
                    ])),
                    (None, Some(vb)) => out.push(Value::obj(vec![
                        ("path", Value::str_val(p)),
                        ("op", Value::str_val("added")),
                        ("new", vb.clone()),
                    ])),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(aa), Value::Array(ab)) => {
            let max_len = aa.len().max(ab.len());
            for idx in 0..max_len {
                let p = format!("{prefix}[{idx}]");
                match (aa.get(idx), ab.get(idx)) {
                    (Some(va), Some(vb)) => diff(va, vb, &p, out),
                    (Some(va), None) => out.push(Value::obj(vec![
                        ("path", Value::str_val(p)),
                        ("op", Value::str_val("removed")),
                        ("old", va.clone()),
                    ])),
                    (None, Some(vb)) => out.push(Value::obj(vec![
                        ("path", Value::str_val(p)),
                        ("op", Value::str_val("added")),
                        ("new", vb.clone()),
                    ])),
                    (None, None) => {}
                }
            }
        }
        _ => {
            out.push(Value::obj(vec![
                (
                    "path",
                    Value::str_val(if prefix.is_empty() { "." } else { prefix }),
                ),
                ("op", Value::str_val("changed")),
                ("old", a.clone()),
                ("new", b.clone()),
            ]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_deep_nesting_without_stack_overflow() {
        let deep_arr = "[".repeat(200_000);
        assert!(parse(&deep_arr).is_err());

        let deep_obj = "{\"a\":".repeat(200_000);
        assert!(parse(&deep_obj).is_err());

        let ok_512 = format!("{}{}", "[".repeat(512), "]".repeat(512));
        assert!(parse(&ok_512).is_ok());

        let over_512 = format!("{}{}", "[".repeat(513), "]".repeat(513));
        assert!(parse(&over_512).is_err());
    }
}
