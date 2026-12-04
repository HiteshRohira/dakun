//! Domain 6: HTTP Probing, Structured HTML Extraction, Local HTTP/Range/FTP/Echo Fixture Servers,
//! Port Readiness Waiter & Pure-Rust RFC 6455 WebSocket Chrome/WebView2 CDP Probe.
//! Zero tokio/reqwest bloat: uses std::net + OS native-tls (Security.framework / Schannel).

use crate::cli::{Args, print_json};
use crate::crypto::base64_encode;
use crate::json::{self, Value};
use native_tls::TlsConnector;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "fetch" => cmd_fetch(args),
        "probe" => cmd_probe(args),
        "extract" => cmd_extract(args),
        "serve" => cmd_serve(args),
        "echo" => cmd_echo(args),
        "ftp" => cmd_ftp(args),
        "wait" => cmd_wait(args),
        "cdp" => cmd_cdp(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun net <subcommand>
  fetch <url> [-o file]        HTTP/HTTPS fetch with redirects, custom method/headers (no PS curl alias!)
  probe <url>                  Measure exact DNS, TCP connect, TLS, TTFB, total ms, headers, and byte-range support
  extract <url>                Extract page title, OpenGraph meta, JSON-LD, __NEXT_DATA__, links, and readable text
  serve <dir> [--port 0]       Disposable static HTTP/1.1 server WITH Range (206 Partial Content) support
  echo [--port 0]              Disposable HTTP webhook/request logger printing each request as JSONL
  ftp <dir> [--port 2121]      Disposable local RFC 959 FTP fixture server (replaces pyftpdlib!)
  wait <host:port|url>         Wait until a TCP port or HTTP endpoint is ready (--timeout 30)
  cdp <list|eval> [--port 9222] Probe local Chrome/Edge/WebView2 DevTools targets or evaluate JS over WebSocket"
            );
            Ok(())
        }
        other => Err(format!("unknown net subcommand '{other}' (try 'dakun net help')")),
    }
}

// --- Ultra-lean HTTP/1.1 + native-tls client ---

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub final_url: String,
    pub dns_ms: f64,
    pub connect_ms: f64,
    pub tls_ms: f64,
    pub ttfb_ms: f64,
    pub total_ms: f64,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("URL must start with http:// or https://: '{url}'"));
    };
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(pn) = p.parse::<u16>() {
            (h.to_string(), pn)
        } else {
            (host_port.to_string(), if https { 443 } else { 80 })
        }
    } else {
        (host_port.to_string(), if https { 443 } else { 80 })
    };
    Ok((https, host, port, path.to_string()))
}

pub fn http_request(
    method: &str,
    url: &str,
    extra_headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_sec: u64,
    follow_redirects: bool,
) -> Result<HttpResponse, String> {
    let mut current_url = url.to_string();
    for _ in 0..10 {
        let resp = http_request_once(method, &current_url, extra_headers, body, timeout_sec)?;
        if follow_redirects && matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.header("location") {
                current_url = if loc.starts_with("http://") || loc.starts_with("https://") {
                    loc.to_string()
                } else {
                    let (https, host, port, _) = parse_url(&current_url)?;
                    let scheme = if https { "https" } else { "http" };
                    let default_p = if https { 443 } else { 80 };
                    let hp = if port == default_p { host } else { format!("{host}:{port}") };
                    if loc.starts_with('/') {
                        format!("{scheme}://{hp}{loc}")
                    } else {
                        format!("{scheme}://{hp}/{loc}")
                    }
                };
                continue;
            }
        }
        return Ok(resp);
    }
    Err("too many HTTP redirects".to_string())
}

fn http_request_once(
    method: &str,
    url: &str,
    extra_headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_sec: u64,
) -> Result<HttpResponse, String> {
    let total_start = Instant::now();
    let (https, host, port, path) = parse_url(url)?;
    let timeout = Duration::from_secs(timeout_sec.max(1));

    let t_dns = Instant::now();
    let addr = format!("{host}:{port}")
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("no IP addresses resolved for {host}"))?;
    let dns_ms = t_dns.elapsed().as_secs_f64() * 1000.0;

    let t_conn = Instant::now();
    let stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("TCP connect failed to {host}:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let connect_ms = t_conn.elapsed().as_secs_f64() * 1000.0;

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: dakun/0.1\r\nAccept: */*\r\nConnection: close\r\n"
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");

    let mut raw_resp = Vec::new();
    let tls_ms;
    let ttfb_ms;

    if https {
        let t_tls = Instant::now();
        let connector = TlsConnector::new().map_err(|e| format!("TLS init error: {e}"))?;
        let mut tls = connector
            .connect(&host, stream)
            .map_err(|e| format!("TLS handshake failed with {host}: {e}"))?;
        tls_ms = t_tls.elapsed().as_secs_f64() * 1000.0;

        let t_req = Instant::now();
        tls.write_all(req.as_bytes()).map_err(|e| format!("write error: {e}"))?;
        if let Some(b) = body {
            tls.write_all(b).map_err(|e| format!("body write error: {e}"))?;
        }
        let mut first = [0u8; 1];
        let n = tls.read(&mut first).map_err(|e| format!("read error: {e}"))?;
        ttfb_ms = t_req.elapsed().as_secs_f64() * 1000.0;
        if n > 0 {
            raw_resp.push(first[0]);
            let _ = tls.read_to_end(&mut raw_resp);
        }
    } else {
        tls_ms = 0.0;
        let mut tcp = stream;
        let t_req = Instant::now();
        tcp.write_all(req.as_bytes()).map_err(|e| format!("write error: {e}"))?;
        if let Some(b) = body {
            tcp.write_all(b).map_err(|e| format!("body write error: {e}"))?;
        }
        let mut first = [0u8; 1];
        let n = tcp.read(&mut first).map_err(|e| format!("read error: {e}"))?;
        ttfb_ms = t_req.elapsed().as_secs_f64() * 1000.0;
        if n > 0 {
            raw_resp.push(first[0]);
            let _ = tcp.read_to_end(&mut raw_resp);
        }
    }

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    let split = raw_resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (missing header terminator)".to_string())?;
    let hdr_str = String::from_utf8_lossy(&raw_resp[..split]);
    let mut lines = hdr_str.lines();
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    let mut headers = Vec::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let mut body_bytes = raw_resp[split + 4..].to_vec();
    if headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"))
    {
        body_bytes = decode_chunked(&body_bytes);
    }

    Ok(HttpResponse {
        status,
        headers,
        body: body_bytes,
        final_url: url.to_string(),
        dns_ms,
        connect_ms,
        tls_ms,
        ttfb_ms,
        total_ms,
    })
}

fn decode_chunked(mut src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = src.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&src[..pos])
            .unwrap_or("0")
            .split(';')
            .next()
            .unwrap_or("0")
            .trim();
        let Ok(chunk_len) = usize::from_str_radix(len_str, 16) else {
            break;
        };
        if chunk_len == 0 {
            break;
        }
        src = &src[pos + 2..];
        let take = chunk_len.min(src.len());
        out.extend_from_slice(&src[..take]);
        src = &src[(take + 2).min(src.len())..];
    }
    out
}

fn cmd_fetch(args: &Args) -> Result<(), String> {
    let url = args.req_pos(0, "url")?;
    let method = args.opt("method").unwrap_or("GET");
    let timeout = args.opt_u32("timeout", 30)? as u64;
    let follow = !args.has("no-follow");
    let mut hdrs = Vec::new();
    if let Some(h) = args.opt("header") {
        if let Some((k, v)) = h.split_once(':') {
            hdrs.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let body = args.opt("data").map(|s| s.as_bytes());
    let resp = http_request(method, url, &hdrs, body, timeout, follow)?;

    if let Some(out_path) = args.opt("out") {
        std::fs::write(out_path, &resp.body)
            .map_err(|e| format!("failed saving '{out_path}': {e}"))?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(resp.status >= 200 && resp.status < 400)),
                ("status", Value::uint(resp.status as u64)),
                ("final_url", Value::str_val(&resp.final_url)),
                ("bytes", Value::uint(resp.body.len() as u64)),
                ("out", Value::str_val(out_path)),
                ("total_ms", Value::num((resp.total_ms * 10.0).round() / 10.0)),
            ]),
            !args.has("minify"),
        );
    } else if args.has("json") {
        print_json(
            &Value::obj(vec![
                ("status", Value::uint(resp.status as u64)),
                ("final_url", Value::str_val(&resp.final_url)),
                ("content_type", resp.header("content-type").map(Value::str_val).unwrap_or(Value::Null)),
                ("bytes", Value::uint(resp.body.len() as u64)),
                ("body", Value::str_val(String::from_utf8_lossy(&resp.body))),
            ]),
            !args.has("minify"),
        );
    } else {
        let _ = std::io::stdout().write_all(&resp.body);
    }
    Ok(())
}

fn cmd_probe(args: &Args) -> Result<(), String> {
    let url = args.req_pos(0, "url")?;
    let timeout = args.opt_u32("timeout", 20)? as u64;
    let resp = http_request("HEAD", url, &[], None, timeout, !args.has("no-follow"))?;
    let hdr_obj = Value::Object(
        resp.headers
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), Value::str_val(v)))
            .collect(),
    );
    let r1 = |n: f64| (n * 100.0).round() / 100.0;
    let accept_ranges = resp
        .header("accept-ranges")
        .map(|v| v.eq_ignore_ascii_case("bytes"))
        .unwrap_or(false);
    print_json(
        &Value::obj(vec![
            ("url", Value::str_val(url)),
            ("final_url", Value::str_val(&resp.final_url)),
            ("status", Value::uint(resp.status as u64)),
            ("accept_ranges_bytes", Value::Bool(accept_ranges)),
            (
                "timing_ms",
                Value::obj(vec![
                    ("dns", Value::num(r1(resp.dns_ms))),
                    ("connect", Value::num(r1(resp.connect_ms))),
                    ("tls", Value::num(r1(resp.tls_ms))),
                    ("ttfb", Value::num(r1(resp.ttfb_ms))),
                    ("total", Value::num(r1(resp.total_ms))),
                ]),
            ),
            ("headers", hdr_obj),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_extract(args: &Args) -> Result<(), String> {
    let target = args.req_pos(0, "url_or_html_file")?;
    let html = if target.starts_with("http://") || target.starts_with("https://") {
        let resp = http_request("GET", target, &[], None, 20, true)?;
        String::from_utf8_lossy(&resp.body).into_owned()
    } else {
        std::fs::read_to_string(target).map_err(|e| format!("failed reading '{target}': {e}"))?
    };

    let title = extract_tag_inner(&html, "title").unwrap_or_default();
    let mut meta_og = Vec::new();
    for tag in find_tags(&html, "meta") {
        let key = attr_val(&tag, "property").or_else(|| attr_val(&tag, "name"));
        let val = attr_val(&tag, "content");
        if let (Some(k), Some(v)) = (key, val) {
            if k.starts_with("og:") || k.starts_with("twitter:") || k == "description" {
                meta_og.push((k, Value::str_val(v)));
            }
        }
    }
    let mut links = Vec::new();
    for tag in find_tags(&html, "a") {
        if let Some(href) = attr_val(&tag, "href") {
            if !href.is_empty() && !href.starts_with('#') && links.len() < 100 {
                links.push(Value::str_val(href));
            }
        }
    }
    let mut json_ld = Vec::new();
    let mut search_from = 0;
    while let Some(pos) = html[search_from..].find("application/ld+json") {
        let abs = search_from + pos;
        if let Some(gt) = html[abs..].find('>') {
            let start = abs + gt + 1;
            if let Some(end) = html[start..].find("</script>") {
                let raw = html[start..start + end].trim();
                if let Ok(v) = json::parse(raw) {
                    json_ld.push(v);
                }
                search_from = start + end + 9;
                continue;
            }
        }
        break;
    }

    let text = strip_html_text(&html);
    let max_text = args.opt_usize("limit", 4000)?;
    let snippet: String = text.chars().take(max_text).collect();

    print_json(
        &Value::obj(vec![
            ("source", Value::str_val(target)),
            ("title", Value::str_val(title.trim())),
            ("meta", Value::Object(meta_og)),
            ("json_ld", Value::Array(json_ld)),
            ("link_count", Value::uint(links.len() as u64)),
            ("links", Value::Array(links)),
            ("text", Value::str_val(snippet)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn extract_tag_inner(html: &str, tag: &str) -> Option<String> {
    let lc = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let s = lc.find(&open)?;
    let gt = lc[s..].find('>')?;
    let body_start = s + gt + 1;
    let end = lc[body_start..].find(&close)?;
    Some(html[body_start..body_start + end].to_string())
}

fn find_tags(html: &str, tag: &str) -> Vec<String> {
    let lc = html.to_ascii_lowercase();
    let needle = format!("<{tag}");
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(idx) = lc[pos..].find(&needle) {
        let abs = pos + idx;
        let next_ch = lc.as_bytes().get(abs + needle.len()).copied().unwrap_or(b' ');
        if matches!(next_ch, b' ' | b'\t' | b'\n' | b'>' | b'/') {
            if let Some(end) = lc[abs..].find('>') {
                out.push(html[abs..abs + end + 1].to_string());
                pos = abs + end + 1;
                continue;
            }
        }
        pos = abs + needle.len();
    }
    out
}

fn attr_val(tag: &str, attr: &str) -> Option<String> {
    let lc = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let idx = lc.find(&needle)?;
    let rest = &tag[idx + needle.len()..];
    let first = rest.bytes().next()?;
    if first == b'"' || first == b'\'' {
        let end = rest[1..].find(first as char)?;
        Some(rest[1..1 + end].to_string())
    } else {
        let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/').unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn strip_html_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut skip_script = false;
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest_lc = html[i..(i + 10).min(html.len())].to_ascii_lowercase();
            if rest_lc.starts_with("<script") || rest_lc.starts_with("<style") {
                skip_script = true;
            } else if rest_lc.starts_with("</script") || rest_lc.starts_with("</style") {
                skip_script = false;
            }
            in_tag = true;
            out.push(' ');
        } else if bytes[i] == b'>' {
            in_tag = false;
        } else if !in_tag && !skip_script {
            let ch = html[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

// --- Disposable Static HTTP/1.1 Server WITH Byte-Range Support ---

fn cmd_serve(args: &Args) -> Result<(), String> {
    let dir = PathBuf::from(args.pos(0).unwrap_or("."));
    let port = args.opt_u32("port", 0)? as u16;
    let host = args.opt("host").unwrap_or("127.0.0.1");
    let listener = TcpListener::bind((host, port))
        .map_err(|e| format!("failed to bind {host}:{port}: {e}"))?;
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    print_json(
        &Value::obj(vec![
            ("ready", Value::Bool(true)),
            ("kind", Value::str_val("http-static")),
            ("url", Value::str_val(format!("http://{host}:{actual_port}/"))),
            ("port", Value::uint(actual_port as u64)),
            ("root", Value::str_val(dir.to_string_lossy())),
            ("supports_range", Value::Bool(true)),
        ]),
        false,
    );
    let root = Arc::new(dir);
    for stream in listener.incoming().flatten() {
        let root_c = Arc::clone(&root);
        std::thread::spawn(move || handle_http_static(stream, &root_c));
    }
    Ok(())
}

fn handle_http_static(mut stream: TcpStream, root: &Path) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).is_err() {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let raw_path = parts[1].split('?').next().unwrap_or("/");
    let mut range_hdr: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_hdr = Some(v.trim().to_string());
            }
        }
    }

    let rel = raw_path.trim_start_matches('/');
    if rel.contains("..") {
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    let mut path = root.join(rel);
    if path.is_dir() {
        path = path.join("index.html");
    }
    let Ok(bytes) = std::fs::read(&path) else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found");
        return;
    };
    let mime = guess_mime(&path);
    let total = bytes.len();

    if let Some(rh) = range_hdr.and_then(|r| r.strip_prefix("bytes=").map(|s| s.to_string())) {
        if let Some((s_str, e_str)) = rh.split_once('-') {
            let start = s_str.parse::<usize>().unwrap_or(0).min(total.saturating_sub(1));
            let end = if e_str.is_empty() {
                total.saturating_sub(1)
            } else {
                e_str.parse::<usize>().unwrap_or(total.saturating_sub(1)).min(total.saturating_sub(1))
            };
            if start <= end && total > 0 {
                let slice = &bytes[start..=end];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                if method != "HEAD" {
                    let _ = stream.write_all(slice);
                }
                return;
            }
        }
    }

    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(hdr.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(&bytes);
    }
}

fn guess_mime(p: &Path) -> &'static str {
    match p.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

// --- Disposable HTTP Echo / Webhook Logger ---

fn cmd_echo(args: &Args) -> Result<(), String> {
    let port = args.opt_u32("port", 0)? as u16;
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed binding echo server: {e}"))?;
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    print_json(
        &Value::obj(vec![
            ("ready", Value::Bool(true)),
            ("kind", Value::str_val("http-echo")),
            ("url", Value::str_val(format!("http://127.0.0.1:{actual_port}/"))),
            ("port", Value::uint(actual_port as u64)),
        ]),
        false,
    );
    for mut stream in listener.incoming().flatten() {
        let mut buf = [0u8; 16384];
        let n = stream.read(&mut buf).unwrap_or(0);
        let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
        let first = raw.lines().next().unwrap_or("").to_string();
        let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        let log = Value::obj(vec![
            ("request_line", Value::str_val(first)),
            ("bytes", Value::uint(n as u64)),
            ("body", Value::str_val(body)),
        ]);
        print_json(&log, false);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            log.to_compact_string().len(),
            log.to_compact_string()
        );
        let _ = stream.write_all(resp.as_bytes());
    }
    Ok(())
}

// --- Disposable Local RFC 959 FTP Fixture Server (replaces pyftpdlib!) ---

fn cmd_ftp(args: &Args) -> Result<(), String> {
    let dir = PathBuf::from(args.pos(0).unwrap_or("."));
    let port = args.opt_u32("port", 2121)? as u16;
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed binding FTP server on 127.0.0.1:{port}: {e}"))?;
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    print_json(
        &Value::obj(vec![
            ("ready", Value::Bool(true)),
            ("kind", Value::str_val("ftp-fixture")),
            ("url", Value::str_val(format!("ftp://127.0.0.1:{actual_port}/"))),
            ("port", Value::uint(actual_port as u64)),
            ("root", Value::str_val(dir.to_string_lossy())),
        ]),
        false,
    );
    let root = Arc::new(dir);
    for stream in listener.incoming().flatten() {
        let rc = Arc::clone(&root);
        std::thread::spawn(move || handle_ftp_session(stream, &rc));
    }
    Ok(())
}

fn handle_ftp_session(mut ctrl: TcpStream, root: &Path) {
    let _ = ctrl.write_all(b"220 dakun FTP fixture server ready\r\n");
    let mut reader = BufReader::new(match ctrl.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut pasv_listener: Option<TcpListener> = None;
    let mut cwd = PathBuf::new();

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        let (verb, arg) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
        match verb.to_ascii_uppercase().as_str() {
            "USER" => {
                let _ = ctrl.write_all(b"331 Anonymous login ok\r\n");
            }
            "PASS" => {
                let _ = ctrl.write_all(b"230 Logged in\r\n");
            }
            "SYST" => {
                let _ = ctrl.write_all(b"215 UNIX Type: L8\r\n");
            }
            "FEAT" => {
                let _ = ctrl.write_all(b"211-Features:\r\n SIZE\r\n UTF8\r\n211 End\r\n");
            }
            "OPTS" | "TYPE" => {
                let _ = ctrl.write_all(b"200 OK\r\n");
            }
            "PWD" => {
                let p = format!("/{}", cwd.to_string_lossy().replace('\\', "/"));
                let _ = ctrl.write_all(format!("257 \"{p}\"\r\n").as_bytes());
            }
            "CWD" => {
                let target = arg.trim_start_matches('/');
                if target.is_empty() {
                    cwd.clear();
                    let _ = ctrl.write_all(b"250 OK\r\n");
                } else if !target.contains("..") && root.join(target).is_dir() {
                    cwd = PathBuf::from(target);
                    let _ = ctrl.write_all(b"250 OK\r\n");
                } else {
                    let _ = ctrl.write_all(b"550 Not found\r\n");
                }
            }
            "PASV" => {
                if let Ok(dl) = TcpListener::bind("127.0.0.1:0") {
                    let dp = dl.local_addr().map(|a| a.port()).unwrap_or(0);
                    let p1 = dp / 256;
                    let p2 = dp % 256;
                    pasv_listener = Some(dl);
                    let _ = ctrl.write_all(
                        format!("227 Entering Passive Mode (127,0,0,1,{p1},{p2})\r\n").as_bytes(),
                    );
                } else {
                    let _ = ctrl.write_all(b"425 Cannot open passive socket\r\n");
                }
            }
            "SIZE" => {
                let rel = arg.trim_start_matches('/');
                let p = root.join(&cwd).join(rel);
                if let Ok(meta) = std::fs::metadata(&p) {
                    let _ = ctrl.write_all(format!("213 {}\r\n", meta.len()).as_bytes());
                } else {
                    let _ = ctrl.write_all(b"550 File not found\r\n");
                }
            }
            "LIST" => {
                if let Some(dl) = pasv_listener.take() {
                    let _ = ctrl.write_all(b"150 Opening ASCII data connection\r\n");
                    if let Ok((mut ds, _)) = dl.accept() {
                        if let Ok(rd) = std::fs::read_dir(root.join(&cwd)) {
                            for ent in rd.flatten() {
                                let name = ent.file_name().to_string_lossy().into_owned();
                                let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                                let is_d = ent.path().is_dir();
                                let perms = if is_d { "drwxr-xr-x" } else { "-rw-r--r--" };
                                let _ = ds.write_all(
                                    format!("{perms} 1 ftp ftp {sz:10} Jan 01 00:00 {name}\r\n")
                                        .as_bytes(),
                                );
                            }
                        }
                    }
                    let _ = ctrl.write_all(b"226 Transfer complete\r\n");
                } else {
                    let _ = ctrl.write_all(b"425 Use PASV first\r\n");
                }
            }
            "RETR" => {
                let rel = arg.trim_start_matches('/');
                let p = root.join(&cwd).join(rel);
                if let (Some(dl), Ok(bytes)) = (pasv_listener.take(), std::fs::read(&p)) {
                    let _ = ctrl.write_all(b"150 Opening BINARY data connection\r\n");
                    if let Ok((mut ds, _)) = dl.accept() {
                        let _ = ds.write_all(&bytes);
                    }
                    let _ = ctrl.write_all(b"226 Transfer complete\r\n");
                } else {
                    let _ = ctrl.write_all(b"550 Cannot retrieve file\r\n");
                }
            }
            "QUIT" => {
                let _ = ctrl.write_all(b"221 Goodbye\r\n");
                break;
            }
            _ => {
                let _ = ctrl.write_all(b"502 Command not implemented\r\n");
            }
        }
    }
}

// --- TCP / HTTP Readiness Waiter ---

fn cmd_wait(args: &Args) -> Result<(), String> {
    let target = args.req_pos(0, "host:port_or_url")?;
    let timeout = args.opt_u32("timeout", 30)? as u64;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(timeout);

    loop {
        let ready = if target.starts_with("http://") || target.starts_with("https://") {
            http_request("GET", target, &[], None, 2, true)
                .map(|r| r.status > 0 && r.status < 500)
                .unwrap_or(false)
        } else {
            let addr = if target.contains(':') {
                target.to_string()
            } else {
                format!("127.0.0.1:{target}")
            };
            addr.to_socket_addrs()
                .ok()
                .and_then(|mut it| it.next())
                .and_then(|sa| TcpStream::connect_timeout(&sa, Duration::from_millis(500)).ok())
                .is_some()
        };

        if ready {
            print_json(
                &Value::obj(vec![
                    ("ready", Value::Bool(true)),
                    ("target", Value::str_val(target)),
                    ("elapsed_ms", Value::num((start.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0)),
                ]),
                !args.has("minify"),
            );
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out after {timeout}s waiting for '{target}'"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// --- Pure-Rust Chrome/Edge/WebView2 DevTools Protocol (CDP) Probe ---

fn cmd_cdp(args: &Args) -> Result<(), String> {
    let op = args.req_pos(0, "list|eval")?;
    let port = args.opt_u32("port", 9222)?;
    let list_url = format!("http://127.0.0.1:{port}/json/list");
    let resp = http_request("GET", &list_url, &[], None, 5, false)?;
    let targets = json::parse(&String::from_utf8_lossy(&resp.body))?;

    if op == "list" {
        print_json(&targets, !args.has("minify"));
        return Ok(());
    }

    if op == "eval" {
        let expr = args.req_pos(1, "js_expression")?;
        let arr = targets
            .as_array()
            .ok_or_else(|| "unexpected CDP /json/list response".to_string())?;
        let ws_url = arr
            .iter()
            .find_map(|t| t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()))
            .ok_or_else(|| "no inspectable CDP target with webSocketDebuggerUrl found".to_string())?;
        let reply = ws_cdp_eval(ws_url, expr)?;
        let parsed = json::parse(&reply).unwrap_or_else(|_| Value::str_val(reply));
        print_json(&parsed, !args.has("minify"));
        return Ok(());
    }

    Err(format!("unknown cdp op '{op}' (use list or eval)"))
}

fn ws_cdp_eval(ws_url: &str, expr: &str) -> Result<String, String> {
    let rest = ws_url
        .strip_prefix("ws://")
        .ok_or_else(|| format!("only local ws:// CDP URLs supported, got '{ws_url}'"))?;
    let (host_port, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".to_string()));
    let mut stream = TcpStream::connect(host_port)
        .map_err(|e| format!("CDP WebSocket connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));

    let key = base64_encode(b"dakun-cdp-nonce!");
    let hs = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(hs.as_bytes()).map_err(|e| format!("ws handshake write failed: {e}"))?;

    let mut hdr_buf = Vec::new();
    let mut b = [0u8; 1];
    while !hdr_buf.ends_with(b"\r\n\r\n") {
        if stream.read(&mut b).unwrap_or(0) == 0 {
            return Err("CDP WebSocket handshake closed".to_string());
        }
        hdr_buf.push(b[0]);
    }

    let payload = Value::obj(vec![
        ("id", Value::int(1)),
        ("method", Value::str_val("Runtime.evaluate")),
        (
            "params",
            Value::obj(vec![
                ("expression", Value::str_val(expr)),
                ("returnByValue", Value::Bool(true)),
                ("awaitPromise", Value::Bool(true)),
            ]),
        ),
    ])
    .to_compact_string();

    // Send masked RFC 6455 text frame
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let pb = payload.as_bytes();
    let mut frame = vec![0x81u8];
    if pb.len() < 126 {
        frame.push(0x80 | pb.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(pb.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &ch) in pb.iter().enumerate() {
        frame.push(ch ^ mask[i % 4]);
    }
    stream.write_all(&frame).map_err(|e| format!("ws send failed: {e}"))?;

    // Read response frame
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).map_err(|e| format!("ws read failed: {e}"))?;
    let len_code = (head[1] & 0x7F) as usize;
    let payload_len = if len_code < 126 {
        len_code
    } else if len_code == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).map_err(|e| format!("ws len read failed: {e}"))?;
        u16::from_be_bytes(ext) as usize
    } else {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).map_err(|e| format!("ws len64 read failed: {e}"))?;
        u64::from_be_bytes(ext) as usize
    };
    let mut resp = vec![0u8; payload_len];
    stream.read_exact(&mut resp).map_err(|e| format!("ws payload read failed: {e}"))?;
    Ok(String::from_utf8_lossy(&resp).into_owned())
}
