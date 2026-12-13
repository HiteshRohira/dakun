//! Domain 7: Universal Archives, Installers (ZIP/TAR.GZ/ASAR/APK/7z/Inno/DMG) & Binary Forensics.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::crypto::{crc32, md5, sha1, sha256, shannon_entropy, to_hex};
use crate::envmgr::resolve_tool;
use crate::json::{self, Value};
use std::path::{Path, PathBuf};

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "list" => cmd_archive_list(args),
        "unpack" => cmd_unpack(args),
        "pack" => cmd_pack(args),
        "info" => cmd_binary_info(args),
        "strings" => cmd_strings(args),
        "hash" => cmd_hash(args),
        "sign" => cmd_sign(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun bin <subcommand>
  list <archive>               List contents of ZIP, TAR.GZ, ASAR, APK, 7Z
  unpack <archive> [--out dir] Extract ZIP, TAR.GZ, ASAR, APK, 7Z
  pack <dir|files...> -o out   Create a ZIP archive
  info <binary>                Inspect Mach-O, PE, ELF, APK, ZIP format, arch, sections, entropy
  strings <file> [--min 4]     Extract ASCII and UTF-16LE printable strings (cross-platform!)
  hash <file> [--expect sum]   Compute SHA-256, SHA-1, MD5, CRC32 or verify digest
  sign <file>                  Inspect macOS codesign/xattr or Windows Authenticode/MOTW",
            );
            Ok(())
        }
        other => Err(format!("unknown bin subcommand '{other}' (try 'dakun bin help')")),
    }
}

// --- Raw Deflate / Inflate Backend (lazy libz on macOS/Linux, miniz_oxide elsewhere) ---

fn raw_inflate(raw: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        crate::dylib::zlib_inflate(raw, -15)
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::raw_inflate(raw)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_dylib::zlib_inflate(raw, -15)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        miniz_oxide::inflate::decompress_to_vec(raw).map_err(|e| format!("inflate failed: {e:?}"))
    }
}

fn raw_deflate(content: &[u8]) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    {
        crate::dylib::zlib_deflate(content, 6, -15).unwrap_or_else(|_| content.to_vec())
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::raw_deflate(content)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_dylib::zlib_deflate(content, 6, -15).unwrap_or_else(|_| content.to_vec())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        miniz_oxide::deflate::compress_to_vec(content, 6)
    }
}

// --- Pure-Rust ZIP reader & writer ---

#[derive(Debug)]
pub struct ZipEntry {
    pub name: String,
    pub method: u16,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub local_header_offset: u32,
    pub crc: u32,
}

pub fn zip_list_entries(data: &[u8]) -> Result<Vec<ZipEntry>, String> {
    // Locate End of Central Directory (0x06054b50)
    if data.len() < 22 {
        return Err("file too small to be a ZIP archive".to_string());
    }
    let search_start = data.len().saturating_sub(65557);
    let mut eocd = None;
    for i in (search_start..=data.len() - 22).rev() {
        if &data[i..i + 4] == b"PK\x05\x06" {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd.ok_or_else(|| "ZIP End of Central Directory not found".to_string())?;
    let total_entries = u16::from_le_bytes([data[eocd + 10], data[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        data[eocd + 16],
        data[eocd + 17],
        data[eocd + 18],
        data[eocd + 19],
    ]) as usize;

    let mut pos = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);
    for _ in 0..total_entries {
        if pos + 46 > data.len() || &data[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([data[pos + 10], data[pos + 11]]);
        let crc = u32::from_le_bytes([data[pos + 16], data[pos + 17], data[pos + 18], data[pos + 19]]);
        let comp = u32::from_le_bytes([data[pos + 20], data[pos + 21], data[pos + 22], data[pos + 23]]);
        let uncomp = u32::from_le_bytes([data[pos + 24], data[pos + 25], data[pos + 26], data[pos + 27]]);
        let name_len = u16::from_le_bytes([data[pos + 28], data[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[pos + 30], data[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[pos + 32], data[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([data[pos + 42], data[pos + 43], data[pos + 44], data[pos + 45]]);
        if pos + 46 + name_len > data.len() {
            break;
        }
        let name = String::from_utf8_lossy(&data[pos + 46..pos + 46 + name_len]).into_owned();
        entries.push(ZipEntry {
            name,
            method,
            compressed_size: comp,
            uncompressed_size: uncomp,
            local_header_offset: local_off,
            crc,
        });
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

pub fn zip_read_entry(data: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    let off = entry.local_header_offset as usize;
    if off + 30 > data.len() || &data[off..off + 4] != b"PK\x03\x04" {
        return Err(format!("invalid local file header for '{}'", entry.name));
    }
    let name_len = u16::from_le_bytes([data[off + 26], data[off + 27]]) as usize;
    let extra_len = u16::from_le_bytes([data[off + 28], data[off + 29]]) as usize;
    let start = off + 30 + name_len + extra_len;
    let end = start + entry.compressed_size as usize;
    if end > data.len() {
        return Err(format!("truncated ZIP entry '{}'", entry.name));
    }
    let raw = &data[start..end];
    match entry.method {
        0 => Ok(raw.to_vec()),
        8 => raw_inflate(raw).map_err(|e| format!("inflate failed for '{}': {e}", entry.name)),
        m => Err(format!("unsupported ZIP compression method {m} for '{}'", entry.name)),
    }
}

pub fn zip_extract_all(data: &[u8], out_dir: &Path) -> Result<usize, String> {
    let entries = zip_list_entries(data)?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create out dir: {e}"))?;
    let mut count = 0usize;
    for e in &entries {
        if e.name.contains("..") || e.name.starts_with('/') || e.name.starts_with('\\') {
            continue; // prevent zip-slip
        }
        let target = out_dir.join(&e.name);
        if e.name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(|er| format!("mkdir failed: {er}"))?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|er| format!("mkdir failed: {er}"))?;
            }
            let bytes = zip_read_entry(data, e)?;
            std::fs::write(&target, &bytes).map_err(|er| format!("write failed: {er}"))?;
            count += 1;
        }
    }
    Ok(count)
}

fn zip_create(inputs: &[&str], out_path: &str) -> Result<usize, String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for inp in inputs {
        let p = Path::new(inp);
        if p.is_dir() {
            collect_dir_files(p, p, &mut files)?;
        } else {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_string();
            let bytes = std::fs::read(p).map_err(|e| format!("cannot read '{inp}': {e}"))?;
            files.push((name, bytes));
        }
    }

    let mut out = Vec::new();
    let mut cd = Vec::new();

    for (name, content) in &files {
        let local_off = out.len() as u32;
        let checksum = crc32(content);
        let compressed = raw_deflate(content);
        let (method, payload): (u16, &[u8]) = if compressed.len() < content.len() {
            (8, &compressed)
        } else {
            (0, content)
        };
        let name_bytes = name.as_bytes();

        // Local file header
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        // Central directory header
        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&checksum.to_le_bytes());
        cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(content.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&local_off.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);

    // EOCD
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    std::fs::write(out_path, &out).map_err(|e| format!("failed writing '{out_path}': {e}"))?;
    Ok(files.len())
}

fn collect_dir_files(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("read_dir failed: {e}"))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let p = entry.path();
        if p.is_dir() {
            collect_dir_files(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(&p).map_err(|e| format!("read failed: {e}"))?;
            out.push((rel, bytes));
        }
    }
    Ok(())
}

// --- Pure-Rust GZIP + TAR reader ---

pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err("not a valid gzip stream".to_string());
    }
    let flg = data[3];
    let mut pos = 10usize;
    if (flg & 0x04) != 0 {
        if pos + 2 > data.len() {
            return Err("truncated gzip FEXTRA".to_string());
        }
        let xlen = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if (flg & 0x08) != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x10) != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x02) != 0 {
        pos += 2;
    }
    if pos + 8 > data.len() {
        return Err("truncated gzip payload".to_string());
    }
    raw_inflate(&data[pos..data.len() - 8]).map_err(|e| format!("gzip inflate failed: {e}"))
}

pub fn tar_extract_or_list(tar_bytes: &[u8], out_dir: Option<&Path>) -> Result<Vec<(String, u64)>, String> {
    let mut pos = 0usize;
    let mut list = Vec::new();
    while pos + 512 <= tar_bytes.len() {
        let hdr = &tar_bytes[pos..pos + 512];
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&hdr[..name_end]).into_owned();
        let size_str = std::str::from_utf8(&hdr[124..136])
            .unwrap_or("0")
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = u64::from_str_radix(size_str, 8).unwrap_or(0);
        let typeflag = hdr[156];
        pos += 512;

        let data_end = (pos + size as usize).min(tar_bytes.len());
        if !name.is_empty() && !name.contains("..") && !name.starts_with('/') {
            list.push((name.clone(), size));
            if let Some(dir) = out_dir {
                let target = dir.join(&name);
                if typeflag == b'5' || name.ends_with('/') {
                    let _ = std::fs::create_dir_all(&target);
                } else if typeflag == b'0' || typeflag == 0 {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::write(&target, &tar_bytes[pos..data_end])
                        .map_err(|e| format!("tar write failed: {e}"))?;
                }
            }
        }
        let padded = ((size as usize).div_ceil(512)) * 512;
        pos += padded;
    }
    Ok(list)
}

// --- Pure-Rust Electron ASAR reader ---

fn asar_parse(data: &[u8]) -> Result<(Value, usize), String> {
    if data.len() < 16 {
        return Err("file too small to be an Electron ASAR archive".to_string());
    }
    let header_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let json_len = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    if 16 + json_len > data.len() {
        return Err("truncated ASAR header JSON".to_string());
    }
    let json_str = std::str::from_utf8(&data[16..16 + json_len])
        .map_err(|e| format!("invalid ASAR UTF-8 header: {e}"))?;
    let manifest = json::parse(json_str)?;
    let data_base = 8 + header_size;
    Ok((manifest, data_base))
}

fn walk_asar(node: &Value, prefix: &str, out: &mut Vec<(String, usize, usize)>) {
    if let Some(files) = node.get("files").and_then(|v| v.as_object()) {
        for (name, child) in files {
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if child.get("files").is_some() {
                walk_asar(child, &full, out);
            } else if let (Some(off), Some(sz)) = (
                child.get("offset").and_then(|v| v.as_str()).and_then(|s| s.parse::<usize>().ok()),
                child.get("size").and_then(|v| v.as_f64()).map(|n| n as usize),
            ) {
                out.push((full, off, sz));
            }
        }
    }
}

fn cmd_archive_list(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "archive")?;
    let limit = args.opt_usize("limit", 200)?;
    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;

    let (kind, items): (&str, Vec<Value>) = if data.starts_with(b"PK\x03\x04") || path.ends_with(".zip") || path.ends_with(".apk") {
        let entries = zip_list_entries(&data)?;
        let rows = entries
            .iter()
            .take(limit)
            .map(|e| {
                Value::obj(vec![
                    ("name", Value::str_val(&e.name)),
                    ("size", Value::uint(e.uncompressed_size as u64)),
                    ("compressed", Value::uint(e.compressed_size as u64)),
                    ("crc32", Value::str_val(format!("{:08x}", e.crc))),
                ])
            })
            .collect();
        ("zip", rows)
    } else if data.starts_with(&[0x1f, 0x8b]) {
        let tar = gunzip(&data)?;
        let entries = tar_extract_or_list(&tar, None)?;
        let rows = entries
            .into_iter()
            .take(limit)
            .map(|(name, size)| Value::obj(vec![("name", Value::str_val(name)), ("size", Value::uint(size))]))
            .collect();
        ("tar.gz", rows)
    } else if path.ends_with(".asar") {
        let (manifest, _) = asar_parse(&data)?;
        let mut files = Vec::new();
        walk_asar(&manifest, "", &mut files);
        let rows = files
            .into_iter()
            .take(limit)
            .map(|(name, _, size)| Value::obj(vec![("name", Value::str_val(name)), ("size", Value::uint(size as u64))]))
            .collect();
        ("asar", rows)
    } else if let Some(bin7z) = resolve_tool("7z") {
        let (code, stdout, stderr) = run_cmd_capture(&bin7z, &["l", "-ba", path])?;
        if code != 0 {
            return Err(format!("7z list failed: {}", stderr.trim()));
        }
        let rows = stdout
            .lines()
            .take(limit)
            .map(|l| Value::str_val(l.trim()))
            .collect();
        ("7z", rows)
    } else {
        return Err("unrecognized archive format (try 'dakun env ensure 7z')".to_string());
    };

    print_json(
        &Value::obj(vec![
            ("path", Value::str_val(path)),
            ("format", Value::str_val(kind)),
            ("shown", Value::uint(items.len() as u64)),
            ("entries", Value::Array(items)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_unpack(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "archive")?;
    let out_dir = PathBuf::from(args.opt("out").unwrap_or("./unpacked"));
    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;

    if data.starts_with(b"PK\x03\x04") {
        let count = zip_extract_all(&data, &out_dir)?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("format", Value::str_val("zip")),
                ("files_extracted", Value::uint(count as u64)),
                ("out", Value::str_val(out_dir.to_string_lossy())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    if data.starts_with(&[0x1f, 0x8b]) {
        let tar = gunzip(&data)?;
        std::fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir failed: {e}"))?;
        let entries = tar_extract_or_list(&tar, Some(&out_dir))?;
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("format", Value::str_val("tar.gz")),
                ("entries_extracted", Value::uint(entries.len() as u64)),
                ("out", Value::str_val(out_dir.to_string_lossy())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    if path.ends_with(".asar") {
        let (manifest, base) = asar_parse(&data)?;
        let mut files = Vec::new();
        walk_asar(&manifest, "", &mut files);
        std::fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir failed: {e}"))?;
        for (rel, off, sz) in &files {
            if rel.contains("..") {
                continue;
            }
            let target = out_dir.join(rel);
            if let Some(p) = target.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            if base + off + sz <= data.len() {
                std::fs::write(&target, &data[base + off..base + off + sz])
                    .map_err(|e| format!("asar write failed: {e}"))?;
            }
        }
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("format", Value::str_val("asar")),
                ("files_extracted", Value::uint(files.len() as u64)),
                ("out", Value::str_val(out_dir.to_string_lossy())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    if let Some(bin7z) = resolve_tool("7z") {
        let out_arg = format!("-o{}", out_dir.to_string_lossy());
        let (code, _, stderr) = run_cmd_capture(&bin7z, &["x", "-y", &out_arg, path])?;
        if code != 0 {
            return Err(format!("7z unpack failed: {}", stderr.trim()));
        }
        print_json(
            &Value::obj(vec![
                ("ok", Value::Bool(true)),
                ("format", Value::str_val("7z-delegated")),
                ("out", Value::str_val(out_dir.to_string_lossy())),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }
    Err("unsupported archive format (install 7z via 'dakun env ensure 7z')".to_string())
}

fn cmd_pack(args: &Args) -> Result<(), String> {
    let out_path = args
        .opt("out")
        .ok_or_else(|| "missing --out <archive.zip>".to_string())?;
    if args.positionals.is_empty() {
        return Err("provide at least one file or directory to pack".to_string());
    }
    let inputs: Vec<&str> = args.positionals.iter().map(|s| s.as_str()).collect();
    let count = zip_create(&inputs, out_path)?;
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("files_packed", Value::uint(count as u64)),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

// --- Pure-Rust Binary Forensics (Mach-O, PE, ELF, APK, Magic + Entropy) ---

fn cmd_binary_info(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "binary")?;
    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;
    let entropy = (shannon_entropy(&data) * 1000.0).round() / 1000.0;
    let sha = to_hex(&sha256(&data));

    let mut pairs = vec![
        ("path", Value::str_val(path)),
        ("size_bytes", Value::uint(data.len() as u64)),
        ("sha256", Value::str_val(sha)),
        ("shannon_entropy", Value::num(entropy)),
        ("likely_packed_or_encrypted", Value::Bool(entropy > 7.2)),
    ];

    if data.starts_with(b"MZ") && data.len() >= 64 {
        let pe_off = u32::from_le_bytes([data[60], data[61], data[62], data[63]]) as usize;
        if pe_off + 24 <= data.len() && &data[pe_off..pe_off + 4] == b"PE\0\0" {
            let machine = u16::from_le_bytes([data[pe_off + 4], data[pe_off + 5]]);
            let num_sections = u16::from_le_bytes([data[pe_off + 6], data[pe_off + 7]]) as usize;
            let opt_size = u16::from_le_bytes([data[pe_off + 20], data[pe_off + 21]]) as usize;
            let arch = match machine {
                0x8664 => "x86_64",
                0x014c => "x86",
                0xaa64 => "arm64",
                _ => "unknown",
            };
            let sec_start = pe_off + 24 + opt_size;
            let mut sections = Vec::new();
            for s in 0..num_sections {
                let off = sec_start + s * 40;
                if off + 40 > data.len() {
                    break;
                }
                let sname = String::from_utf8_lossy(&data[off..off + 8])
                    .trim_matches('\0')
                    .to_string();
                let raw_size = u32::from_le_bytes([data[off + 16], data[off + 17], data[off + 18], data[off + 19]]) as usize;
                let raw_ptr = u32::from_le_bytes([data[off + 20], data[off + 21], data[off + 22], data[off + 23]]) as usize;
                let sec_ent = if raw_ptr + raw_size <= data.len() && raw_size > 0 {
                    (shannon_entropy(&data[raw_ptr..raw_ptr + raw_size]) * 1000.0).round() / 1000.0
                } else {
                    0.0
                };
                sections.push(Value::obj(vec![
                    ("name", Value::str_val(sname)),
                    ("raw_size", Value::uint(raw_size as u64)),
                    ("entropy", Value::num(sec_ent)),
                ]));
            }
            pairs.push(("format", Value::str_val("PE")));
            pairs.push(("arch", Value::str_val(arch)));
            pairs.push(("sections", Value::Array(sections)));
            let libs = parse_pe_imports(&data, pe_off, opt_size, num_sections);
            if !libs.is_empty() {
                pairs.push(("linked_libs", Value::Array(libs.into_iter().map(Value::String).collect())));
            }
        } else {
            pairs.push(("format", Value::str_val("MZ/DOS")));
        }
    } else if data.len() >= 8
        && matches!(
            &data[0..4],
            [0xCF, 0xFA, 0xED, 0xFE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCE, 0xFA, 0xED, 0xFE]
                | [0xCA, 0xFE, 0xBA, 0xBE]
        )
    {
        let magic = &data[0..4];
        let (kind, arch) = if magic == [0xCA, 0xFE, 0xBA, 0xBE] {
            let nfat = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            ("Mach-O Universal", format!("{nfat} slices"))
        } else {
            let cputype = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
            let a = match cputype {
                0x0100_000C => "arm64",
                0x0100_0007 => "x86_64",
                _ => "other",
            };
            ("Mach-O", a.to_string())
        };
        pairs.push(("format", Value::str_val(kind)));
        pairs.push(("arch", Value::str_val(arch)));
        let libs = parse_macho_dylibs(&data);
        if !libs.is_empty() {
            pairs.push(("linked_libs", Value::Array(libs.into_iter().map(Value::String).collect())));
        }
    } else if data.starts_with(b"\x7fELF") && data.len() >= 20 {
        let bits = if data[4] == 2 { 64 } else { 32 };
        let machine = u16::from_le_bytes([data[18], data[19]]);
        let arch = match machine {
            0x3E => "x86_64",
            0xB7 => "arm64",
            0x03 => "x86",
            0x28 => "arm",
            _ => "other",
        };
        pairs.push(("format", Value::str_val("ELF")));
        pairs.push(("bits", Value::int(bits)));
        pairs.push(("arch", Value::str_val(arch)));
        let libs = parse_elf_needed(&data);
        if !libs.is_empty() {
            pairs.push(("linked_libs", Value::Array(libs.into_iter().map(Value::String).collect())));
        }
    } else if data.starts_with(b"PK\x03\x04") {
        let entries = zip_list_entries(&data).unwrap_or_default();
        let is_apk = entries.iter().any(|e| e.name == "AndroidManifest.xml");
        pairs.push(("format", Value::str_val(if is_apk { "APK" } else { "ZIP" })));
        pairs.push(("entry_count", Value::uint(entries.len() as u64)));
        if is_apk {
            let mut dex = Vec::new();
            let mut abis = Vec::new();
            for e in &entries {
                if e.name.ends_with(".dex") {
                    dex.push(Value::str_val(&e.name));
                } else if let Some(rest) = e.name.strip_prefix("lib/")
                    && let Some((abi, _)) = rest.split_once('/')
                        && !abis.iter().any(|v: &Value| v.as_str() == Some(abi)) {
                            abis.push(Value::str_val(abi));
                        }
            }
            pairs.push(("dex_files", Value::Array(dex)));
            pairs.push(("native_abis", Value::Array(abis)));
        }
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        pairs.push(("format", Value::str_val("PNG")));
    } else if data.starts_with(b"%PDF-") {
        pairs.push(("format", Value::str_val("PDF")));
    } else if data.starts_with(b"SQLite format 3\0") {
        pairs.push(("format", Value::str_val("SQLite3")));
    } else {
        pairs.push(("format", Value::str_val("unknown")));
    }

    print_json(&Value::obj(pairs), !args.has("minify"));
    Ok(())
}

// --- Pure-Rust ASCII + UTF-16LE Strings Extractor ---

fn cmd_strings(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "file")?;
    let min_len = args.opt_usize("min", 5)?;
    let limit = args.opt_usize("limit", 500)?;
    let filter = args.opt("match").map(|s| s.to_ascii_lowercase());
    let include_utf16 = args.has("utf16") || !args.has("ascii-only");

    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;
    let mut found: Vec<String> = Vec::new();

    // ASCII pass
    let mut cur = String::new();
    for &b in &data {
        if (0x20..=0x7E).contains(&b) {
            cur.push(b as char);
        } else {
            if cur.len() >= min_len {
                push_if_match(&mut found, &cur, filter.as_deref(), limit);
            }
            cur.clear();
            if found.len() >= limit {
                break;
            }
        }
    }
    if cur.len() >= min_len && found.len() < limit {
        push_if_match(&mut found, &cur, filter.as_deref(), limit);
    }

    // UTF-16LE pass (crucial for Windows PE binaries!)
    if include_utf16 && found.len() < limit {
        let mut cur16 = String::new();
        let mut i = 0;
        while i + 1 < data.len() {
            let lo = data[i];
            let hi = data[i + 1];
            if hi == 0 && (0x20..=0x7E).contains(&lo) {
                cur16.push(lo as char);
                i += 2;
            } else {
                if cur16.len() >= min_len {
                    push_if_match(&mut found, &cur16, filter.as_deref(), limit);
                }
                cur16.clear();
                if found.len() >= limit {
                    break;
                }
                i += 1;
            }
        }
        if cur16.len() >= min_len && found.len() < limit {
            push_if_match(&mut found, &cur16, filter.as_deref(), limit);
        }
    }

    if args.has("json") {
        print_json(
            &Value::obj(vec![
                ("path", Value::str_val(path)),
                ("count", Value::uint(found.len() as u64)),
                ("strings", Value::Array(found.into_iter().map(Value::String).collect())),
            ]),
            !args.has("minify"),
        );
    } else {
        for s in found {
            crate::cli::write_stdout_line(&s);
        }
    }
    Ok(())
}

fn push_if_match(out: &mut Vec<String>, s: &str, filter: Option<&str>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if let Some(f) = filter
        && !s.to_ascii_lowercase().contains(f) {
            return;
        }
    out.push(s.to_string());
}

/// Zero-subprocess in-memory PE Import Directory parser (extracts linked DLL names for PE32 and PE32+).
fn parse_pe_imports(data: &[u8], pe_off: usize, opt_size: usize, num_sections: usize) -> Vec<String> {
    let opt_off = pe_off + 24;
    if opt_off + 2 > data.len() {
        return Vec::new();
    }
    let magic = u16::from_le_bytes([data[opt_off], data[opt_off + 1]]);
    let import_dd_rel = match magic {
        0x10b => 96 + 8,  // PE32
        0x20b => 112 + 8, // PE32+
        _ => return Vec::new(),
    };
    if opt_size < import_dd_rel + 8 || opt_off + import_dd_rel + 8 > data.len() {
        return Vec::new();
    }
    let imp_rva = u32::from_le_bytes([
        data[opt_off + import_dd_rel],
        data[opt_off + import_dd_rel + 1],
        data[opt_off + import_dd_rel + 2],
        data[opt_off + import_dd_rel + 3],
    ]) as usize;
    if imp_rva == 0 {
        return Vec::new();
    }
    let sec_start = opt_off + opt_size;
    let rva_to_off = |rva: usize| -> Option<usize> {
        for s in 0..num_sections {
            let off = sec_start + s * 40;
            if off + 40 > data.len() {
                break;
            }
            let vaddr = u32::from_le_bytes([data[off + 12], data[off + 13], data[off + 14], data[off + 15]]) as usize;
            let rsize = u32::from_le_bytes([data[off + 16], data[off + 17], data[off + 18], data[off + 19]]) as usize;
            let rptr = u32::from_le_bytes([data[off + 20], data[off + 21], data[off + 22], data[off + 23]]) as usize;
            if rva >= vaddr && rva - vaddr < rsize {
                let file_off = rptr.saturating_add(rva - vaddr);
                if file_off < data.len() {
                    return Some(file_off);
                }
            }
        }
        None
    };

    let Some(mut desc) = rva_to_off(imp_rva) else {
        return Vec::new();
    };
    let mut libs = Vec::new();
    for _ in 0..256 {
        if desc + 20 > data.len() {
            break;
        }
        let name_rva = u32::from_le_bytes([data[desc + 12], data[desc + 13], data[desc + 14], data[desc + 15]]) as usize;
        let first_thunk = u32::from_le_bytes([data[desc + 16], data[desc + 17], data[desc + 18], data[desc + 19]]);
        if name_rva == 0 && first_thunk == 0 {
            break;
        }
        if let Some(noff) = rva_to_off(name_rva) {
            let tail = &data[noff..data.len().min(noff + 256)];
            let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            if end > 0 {
                let name = String::from_utf8_lossy(&tail[..end]).into_owned();
                if !libs.contains(&name) {
                    libs.push(name);
                }
            }
        }
        desc += 20;
    }
    libs
}

/// Zero-subprocess in-memory Mach-O LC_LOAD_DYLIB parser (handles 64-bit, 32-bit, and fat slices).
fn parse_macho_dylibs(data: &[u8]) -> Vec<String> {
    if data.len() < 32 {
        return Vec::new();
    }
    let slice = if data[0..4] == [0xCA, 0xFE, 0xBA, 0xBE] {
        let nfat = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
        if nfat > 0 && data.len() >= 28 {
            let off = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as usize;
            let sz = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as usize;
            if off + sz <= data.len() { &data[off..off + sz] } else { return Vec::new(); }
        } else {
            return Vec::new();
        }
    } else {
        data
    };
    let (hdr_size, ncmds) = if slice.len() >= 32 && slice[0..4] == [0xCF, 0xFA, 0xED, 0xFE] {
        (32usize, u32::from_le_bytes([slice[16], slice[17], slice[18], slice[19]]) as usize)
    } else if slice.len() >= 28 && slice[0..4] == [0xCE, 0xFA, 0xED, 0xFE] {
        (28usize, u32::from_le_bytes([slice[16], slice[17], slice[18], slice[19]]) as usize)
    } else {
        return Vec::new();
    };
    let mut pos = hdr_size;
    let mut libs = Vec::new();
    for _ in 0..ncmds {
        if pos + 8 > slice.len() {
            break;
        }
        let cmd = u32::from_le_bytes([slice[pos], slice[pos + 1], slice[pos + 2], slice[pos + 3]]);
        let cmdsize = u32::from_le_bytes([slice[pos + 4], slice[pos + 5], slice[pos + 6], slice[pos + 7]]) as usize;
        if cmdsize < 8 || pos + cmdsize > slice.len() {
            break;
        }
        // LC_LOAD_DYLIB (0xC), LC_LOAD_WEAK_DYLIB (0x80000018), LC_REEXPORT_DYLIB (0x8000001F), LC_LOAD_UPWARD_DYLIB (0x80000023)
        if matches!(cmd, 0x0C | 0x8000_0018 | 0x8000_001F | 0x8000_0023) && cmdsize >= 24 {
            let str_off = u32::from_le_bytes([slice[pos + 8], slice[pos + 9], slice[pos + 10], slice[pos + 11]]) as usize;
            if str_off < cmdsize {
                let s_bytes = &slice[pos + str_off..pos + cmdsize];
                let end = s_bytes.iter().position(|&b| b == 0).unwrap_or(s_bytes.len());
                if end > 0 {
                    libs.push(String::from_utf8_lossy(&s_bytes[..end]).into_owned());
                }
            }
        }
        pos += cmdsize;
    }
    libs
}

/// Zero-subprocess in-memory ELF64 little-endian DT_NEEDED parser (via section headers).
fn parse_elf_needed(data: &[u8]) -> Vec<String> {
    // ELF64 little-endian only (covers x86_64 and aarch64 Linux binaries)
    if data.len() < 64 || !data.starts_with(b"\x7fELF") || data[4] != 2 || data[5] != 1 {
        return Vec::new();
    }
    let shoff = u64::from_le_bytes(data[40..48].try_into().unwrap()) as usize;
    let shentsize = u16::from_le_bytes([data[58], data[59]]) as usize;
    let shnum = u16::from_le_bytes([data[60], data[61]]) as usize;
    if shoff == 0 || shentsize < 64 || shnum == 0 {
        return Vec::new();
    }
    let read_sh = |idx: usize| -> Option<(u32, usize, usize, usize)> {
        let o = shoff.checked_add(idx.checked_mul(shentsize)?)?;
        if o.checked_add(64).is_none_or(|e| e > data.len()) {
            return None;
        }
        let sh_type = u32::from_le_bytes(data[o + 4..o + 8].try_into().unwrap());
        let sh_offset = u64::from_le_bytes(data[o + 24..o + 32].try_into().unwrap()) as usize;
        let sh_size = u64::from_le_bytes(data[o + 32..o + 40].try_into().unwrap()) as usize;
        let sh_link = u32::from_le_bytes(data[o + 40..o + 44].try_into().unwrap()) as usize;
        Some((sh_type, sh_offset, sh_size, sh_link))
    };
    let mut libs = Vec::new();
    for i in 0..shnum {
        let Some((sh_type, dyn_off, dyn_sz, str_idx)) = read_sh(i) else { break };
        if sh_type != 6 {
            continue; // SHT_DYNAMIC = 6
        }
        let Some((_, str_off, str_sz, _)) = read_sh(str_idx) else { break };
        if dyn_off.checked_add(dyn_sz).is_none_or(|e| e > data.len())
            || str_off.checked_add(str_sz).is_none_or(|e| e > data.len())
        {
            break;
        }
        let dynstr = &data[str_off..str_off + str_sz];
        let mut pos = dyn_off;
        while pos + 16 <= dyn_off + dyn_sz {
            let tag = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
            let val = u64::from_le_bytes(data[pos + 8..pos + 16].try_into().unwrap()) as usize;
            pos += 16;
            if tag == 0 {
                break; // DT_NULL
            }
            if tag == 1 && val < dynstr.len() {
                // DT_NEEDED = 1
                let rest = &dynstr[val..];
                let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                if end > 0 {
                    libs.push(String::from_utf8_lossy(&rest[..end]).into_owned());
                }
            }
        }
        break;
    }
    libs
}

// --- Hashing & Checksum Verification ---

fn cmd_hash(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "file")?;
    let data = std::fs::read(path).map_err(|e| format!("cannot read '{path}': {e}"))?;
    let s256 = to_hex(&sha256(&data));
    let s1 = to_hex(&sha1(&data));
    let m5 = to_hex(&md5(&data));
    let c32 = format!("{:08x}", crc32(&data));

    if let Some(expected) = args.opt("expect") {
        let e = expected.trim().to_ascii_lowercase();
        let matched = e == s256 || e == s1 || e == m5 || e == c32;
        let mut pairs = vec![
            ("ok", Value::Bool(matched)),
            ("path", Value::str_val(path)),
            ("matched", Value::Bool(matched)),
            ("expected", Value::str_val(e)),
            ("sha256", Value::str_val(s256)),
        ];
        if !matched {
            pairs.push(("error", Value::str_val("checksum mismatch")));
        }
        print_json(&Value::obj(pairs), !args.has("minify"));
        return if matched { Ok(()) } else { Err(crate::cli::REPORTED) };
    }

    print_json(
        &Value::obj(vec![
            ("path", Value::str_val(path)),
            ("size_bytes", Value::uint(data.len() as u64)),
            ("sha256", Value::str_val(s256)),
            ("sha1", Value::str_val(s1)),
            ("md5", Value::str_val(m5)),
            ("crc32", Value::str_val(c32)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

// --- Code Signature & Quarantine / MOTW ---

fn cmd_sign(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "file")?;
    #[cfg(target_os = "macos")]
    {
        let (signed, details) = match mac_sign::codesign_info(path) {
            Some(v) => v,
            None => {
                let (code, stdout, stderr) = run_cmd_capture("codesign", &["-dv", "--verbose=2", path])?;
                (code == 0, format!("{stdout}{stderr}").trim().to_string())
            }
        };
        let xattr_out = mac_sign::read_xattrs(path);
        let out = Value::obj(vec![
            ("path", Value::str_val(path)),
            ("os", Value::str_val("macos")),
            ("signed", Value::Bool(signed)),
            ("details", Value::str_val(details)),
            ("xattrs", Value::str_val(xattr_out)),
        ]);
        print_json(&out, !args.has("minify"));
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        if !std::path::Path::new(path).exists() {
            return Err(format!("file not found: '{path}'"));
        }
        let (signed, status, subject, issuer) = crate::winapi::verify_authenticode(path)?;
        let motw = std::fs::read_to_string(format!("{path}:Zone.Identifier")).ok();
        let sig = Value::obj(vec![
            ("status", Value::str_val(status)),
            ("subject", subject.map(Value::String).unwrap_or(Value::Null)),
            ("issuer", issuer.map(Value::String).unwrap_or(Value::Null)),
        ]);
        print_json(
            &Value::obj(vec![
                ("path", Value::str_val(path)),
                ("os", Value::str_val("windows")),
                ("signed", Value::Bool(signed)),
                ("signature", sig),
                ("zone_identifier", motw.map(Value::String).unwrap_or(Value::Null)),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        cmd_sign_linux(path, args)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        print_json(
            &Value::obj(vec![
                ("path", Value::str_val(path)),
                ("os", Value::str_val(std::env::consts::OS)),
                ("signed", Value::Bool(false)),
                ("details", Value::str_val("signature check is not supported on this OS")),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod mac_sign {
    use crate::crypto::to_hex;
    use crate::dylib::Lib;
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::path::Path;
    use std::sync::atomic::{AtomicPtr, Ordering};

    unsafe extern "C" {
        fn listxattr(path: *const c_char, namebuf: *mut c_char, size: usize, options: c_int) -> isize;
        fn getxattr(
            path: *const c_char,
            name: *const c_char,
            value: *mut c_void,
            size: usize,
            position: u32,
            options: c_int,
        ) -> isize;
    }

    pub fn read_xattrs(path: &str) -> String {
        let Ok(cpath) = CString::new(path) else {
            return String::new();
        };
        let sz = unsafe { listxattr(cpath.as_ptr(), std::ptr::null_mut(), 0, 0) };
        if sz <= 0 || sz > 65536 {
            return String::new();
        }
        let mut names = vec![0u8; sz as usize];
        let got = unsafe { listxattr(cpath.as_ptr(), names.as_mut_ptr().cast(), names.len(), 0) };
        if got <= 0 {
            return String::new();
        }
        names.truncate(got as usize);

        let mut lines = Vec::new();
        for raw_name in names.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            let name = String::from_utf8_lossy(raw_name);
            let Ok(cname) = CString::new(raw_name) else {
                continue;
            };
            let vsz = unsafe { getxattr(cpath.as_ptr(), cname.as_ptr(), std::ptr::null_mut(), 0, 0, 0) };
            let val_str = if vsz > 0 && vsz <= 65536 {
                let mut vbuf = vec![0u8; vsz as usize];
                let vn = unsafe {
                    getxattr(cpath.as_ptr(), cname.as_ptr(), vbuf.as_mut_ptr().cast(), vbuf.len(), 0, 0)
                };
                if vn > 0 {
                    vbuf.truncate(vn as usize);
                    format_xattr_value(&vbuf)
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            if val_str.is_empty() {
                lines.push(format!("{name}:"));
            } else {
                lines.push(format!("{name}: {val_str}"));
            }
        }
        lines.join("\n")
    }

    fn format_xattr_value(bytes: &[u8]) -> String {
        if let Ok(s) = std::str::from_utf8(bytes)
            && !s.bytes().any(|b| b == 0 || (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')))
        {
            return s.trim().to_string();
        }
        to_hex(bytes)
    }

    struct SecFns {
        static_code_create: unsafe extern "C" fn(*const c_void, u32, *mut *const c_void) -> i32,
        copy_signing_info: unsafe extern "C" fn(*const c_void, u32, *mut *const c_void) -> i32,
        cert_subject_summary: unsafe extern "C" fn(*const c_void) -> *const c_void,

        cf_url_from_fs: unsafe extern "C" fn(*const c_void, *const u8, isize, u8) -> *const c_void,
        cf_str_create: unsafe extern "C" fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void,
        cf_str_get_cstr: unsafe extern "C" fn(*const c_void, *mut u8, isize, u32) -> u8,
        cf_dict_get: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
        cf_array_count: unsafe extern "C" fn(*const c_void) -> isize,
        cf_array_at: unsafe extern "C" fn(*const c_void, isize) -> *const c_void,
        cf_num_get_val: unsafe extern "C" fn(*const c_void, isize, *mut c_void) -> u8,
        cf_data_len: unsafe extern "C" fn(*const c_void) -> isize,
        cf_data_ptr: unsafe extern "C" fn(*const c_void) -> *const u8,
        cf_release: unsafe extern "C" fn(*const c_void),
    }

    static SEC: AtomicPtr<SecFns> = AtomicPtr::new(std::ptr::null_mut());

    fn sec() -> Option<&'static SecFns> {
        let p = SEC.load(Ordering::Acquire);
        if !p.is_null() {
            return Some(unsafe { &*p });
        }
        let sec = Lib::open("/System/Library/Frameworks/Security.framework/Security").ok()?;
        let cf = Lib::open("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation").ok()?;
        let fns = Box::into_raw(Box::new(unsafe {
            SecFns {
                static_code_create: sec.sym(b"SecStaticCodeCreateWithPath\0").ok()?,
                copy_signing_info: sec.sym(b"SecCodeCopySigningInformation\0").ok()?,
                cert_subject_summary: sec.sym(b"SecCertificateCopySubjectSummary\0").ok()?,

                cf_url_from_fs: cf.sym(b"CFURLCreateFromFileSystemRepresentation\0").ok()?,
                cf_str_create: cf.sym(b"CFStringCreateWithBytes\0").ok()?,
                cf_str_get_cstr: cf.sym(b"CFStringGetCString\0").ok()?,
                cf_dict_get: cf.sym(b"CFDictionaryGetValue\0").ok()?,
                cf_array_count: cf.sym(b"CFArrayGetCount\0").ok()?,
                cf_array_at: cf.sym(b"CFArrayGetValueAtIndex\0").ok()?,
                cf_num_get_val: cf.sym(b"CFNumberGetValue\0").ok()?,
                cf_data_len: cf.sym(b"CFDataGetLength\0").ok()?,
                cf_data_ptr: cf.sym(b"CFDataGetBytePtr\0").ok()?,
                cf_release: cf.sym(b"CFRelease\0").ok()?,
            }
        }));
        SEC.store(fns, Ordering::Release);
        Some(unsafe { &*fns })
    }

    const K_CF_UTF8: u32 = 0x0800_0100;
    const K_CF_NUM_SINT64: isize = 4;
    const K_SEC_CS_SIGNING_INFO: u32 = 1 << 1;

    fn cf_str(f: &SecFns, s: &str) -> *const c_void {
        unsafe { (f.cf_str_create)(std::ptr::null(), s.as_ptr(), s.len() as isize, K_CF_UTF8, 0) }
    }

    fn read_cf_str(f: &SecFns, ptr: *const c_void) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut buf = [0u8; 512];
        if unsafe { (f.cf_str_get_cstr)(ptr, buf.as_mut_ptr(), buf.len() as isize, K_CF_UTF8) } == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }

    fn dict_str(f: &SecFns, dict: *const c_void, key: &str) -> Option<String> {
        let k = cf_str(f, key);
        let v = unsafe { (f.cf_dict_get)(dict, k) };
        let res = read_cf_str(f, v);
        unsafe { (f.cf_release)(k) };
        res
    }

    fn dict_i64(f: &SecFns, dict: *const c_void, key: &str) -> Option<i64> {
        let k = cf_str(f, key);
        let v = unsafe { (f.cf_dict_get)(dict, k) };
        let mut out = 0i64;
        let ok = !v.is_null()
            && unsafe { (f.cf_num_get_val)(v, K_CF_NUM_SINT64, (&mut out as *mut i64).cast()) } != 0;
        unsafe { (f.cf_release)(k) };
        ok.then_some(out)
    }

    pub fn codesign_info(path: &str) -> Option<(bool, String)> {
        if !Path::new(path).exists() {
            return Some((false, format!("{path}: No such file or directory")));
        }
        let f = sec()?;
        let is_dir = Path::new(path).is_dir() as u8;
        let url = unsafe { (f.cf_url_from_fs)(std::ptr::null(), path.as_ptr(), path.len() as isize, is_dir) };
        if url.is_null() {
            return None;
        }
        let mut sc: *const c_void = std::ptr::null();
        let s1 = unsafe { (f.static_code_create)(url, 0, &mut sc) };
        unsafe { (f.cf_release)(url) };
        if s1 != 0 || sc.is_null() {
            return Some((false, format!("{path}: code object is not signed (OSStatus {s1})")));
        }
        let mut info: *const c_void = std::ptr::null();
        let s2 = unsafe { (f.copy_signing_info)(sc, K_SEC_CS_SIGNING_INFO, &mut info) };
        unsafe { (f.cf_release)(sc) };
        if s2 != 0 || info.is_null() {
            return Some((false, format!("{path}: code object is not signed (OSStatus {s2})")));
        }

        let Some(ident) = dict_str(f, info, "identifier") else {
            unsafe { (f.cf_release)(info) };
            return Some((false, format!("{path}: code object is not signed at all")));
        };

        let mut lines = vec![format!("Executable={path}"), format!("Identifier={ident}")];
        if let Some(fmt) = dict_str(f, info, "format") {
            lines.push(format!("Format={fmt}"));
        }
        let flags = dict_i64(f, info, "flags").unwrap_or(0);
        let is_adhoc = (flags & 0x2) != 0;
        if flags != 0 {
            lines.push(format!("Flags=0x{flags:x}{}", if is_adhoc { "(adhoc)" } else { "" }));
        }
        if let Some(src) = dict_str(f, info, "source") {
            lines.push(format!("Source={src}"));
        }

        // CDHash from kSecCodeInfoUnique ("unique")
        let k_unique = cf_str(f, "unique");
        let udata = unsafe { (f.cf_dict_get)(info, k_unique) };
        if !udata.is_null() {
            let len = unsafe { (f.cf_data_len)(udata) };
            let ptr = unsafe { (f.cf_data_ptr)(udata) };
            if len > 0 && !ptr.is_null() {
                let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
                lines.push(format!("CDHash={}", to_hex(slice)));
            }
        }
        unsafe { (f.cf_release)(k_unique) };

        // Signing certificate chain
        let k_certs = cf_str(f, "certificates");
        let certs = unsafe { (f.cf_dict_get)(info, k_certs) };
        let mut has_certs = false;
        if !certs.is_null() {
            let n = unsafe { (f.cf_array_count)(certs) };
            for i in 0..n {
                let cert = unsafe { (f.cf_array_at)(certs, i) };
                if !cert.is_null() {
                    let sum = unsafe { (f.cert_subject_summary)(cert) };
                    if let Some(s) = read_cf_str(f, sum) {
                        lines.push(format!("Authority={s}"));
                        has_certs = true;
                    }
                    if !sum.is_null() {
                        unsafe { (f.cf_release)(sum) };
                    }
                }
            }
        }
        unsafe { (f.cf_release)(k_certs) };
        if !has_certs && is_adhoc {
            lines.push("Signature=adhoc".to_string());
        }

        match dict_str(f, info, "teamid") {
            Some(team) if !team.is_empty() => lines.push(format!("TeamIdentifier={team}")),
            _ => lines.push("TeamIdentifier=not set".to_string()),
        }

        unsafe { (f.cf_release)(info) };
        Some((true, lines.join("\n")))
    }
}

/// Scan a dpkg info directory (`*.list` files) for an exact line matching any candidate path.
/// Returns `Ok(Some((pkg_raw, matched_path)))`, `Ok(None)` if directory was readable with no match,
/// or `Err(())` if the directory could not be read (caller should fall back to `dpkg -S`).
#[cfg(any(target_os = "linux", test))]
fn scan_dpkg_info_lists(info_dir: &Path, candidates: &[String]) -> Result<Option<(String, String)>, ()> {
    let rd = std::fs::read_dir(info_dir).map_err(|_| ())?;
    let cand_bytes: Vec<&[u8]> = candidates.iter().map(|s| s.as_bytes()).collect();
    for entry in rd.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        let Some(pkg_raw) = name.strip_suffix(".list") else { continue };
        let Ok(raw) = std::fs::read(entry.path()) else { continue };
        for line in raw.split(|&b| b == b'\n') {
            if let Some(pos) = cand_bytes.iter().position(|&c| line == c) {
                return Ok(Some((pkg_raw.to_string(), candidates[pos].clone())));
            }
        }
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn linux_read_xattr(path: &str, attr: &str) -> Option<Vec<u8>> {
    use std::ffi::{CString, c_char, c_void};
    unsafe extern "C" {
        fn getxattr(path: *const c_char, name: *const c_char, value: *mut c_void, size: usize) -> isize;
    }
    let cp = CString::new(path).ok()?;
    let ca = CString::new(attr).ok()?;
    let sz = unsafe { getxattr(cp.as_ptr(), ca.as_ptr(), std::ptr::null_mut(), 0) };
    if sz <= 0 || sz > 65536 {
        return None;
    }
    let mut buf = vec![0u8; sz as usize];
    let n = unsafe { getxattr(cp.as_ptr(), ca.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(buf)
}

#[cfg(target_os = "linux")]
fn check_kernel_module_sig(path: &str) -> Option<Value> {
    use std::io::{Read, Seek, SeekFrom};
    const MAGIC: &[u8] = b"~Module signature appended~\n";
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < (MAGIC.len() + 12) as u64 {
        return None;
    }
    let tail_len = MAGIC.len() + 12;
    f.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail).ok()?;
    if &tail[12..] != MAGIC {
        return None;
    }
    let id_type = match tail[2] {
        0 => "PGP",
        1 => "X509",
        2 => "PKCS7",
        _ => "unknown",
    };
    let signer_len = tail[3] as u64;
    let key_id_len = tail[4] as u64;
    let sig_len = u32::from_be_bytes([tail[8], tail[9], tail[10], tail[11]]) as u64;
    Some(Value::obj(vec![
        ("present", Value::Bool(true)),
        ("id_type", Value::str_val(id_type)),
        ("signer_len", Value::uint(signer_len)),
        ("key_id_len", Value::uint(key_id_len)),
        ("sig_len", Value::uint(sig_len)),
    ]))
}

#[cfg(target_os = "linux")]
fn cmd_sign_linux(path: &str, args: &Args) -> Result<(), String> {
    if !std::path::Path::new(path).exists() {
        return Err(format!("file not found: '{path}'"));
    }
    let mut detail_parts: Vec<String> = Vec::new();
    let mut signed = false;

    // 1. Appended kernel module signature
    let kmod = check_kernel_module_sig(path);
    if let Some(ref km) = kmod {
        signed = true;
        let idt = km.get("id_type").and_then(|v| v.as_str()).unwrap_or("unknown");
        let slen = km.get("sig_len").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
        detail_parts.push(format!("kernel module signature ({idt}, {slen}B)"));
    }

    // 2. IMA / EVM xattrs
    let mut xattr_lines: Vec<String> = Vec::new();
    let mut ima_evm = Vec::new();
    for attr in ["security.ima", "security.evm"] {
        if let Some(raw) = linux_read_xattr(path, attr) {
            let hex = to_hex(&raw);
            xattr_lines.push(format!("{attr}: {hex}"));
            ima_evm.push((attr.to_string(), Value::str_val(&hex)));
            signed = true;
            detail_parts.push(format!("{attr} xattr ({}B)", raw.len()));
        }
    }

    // 3. Detached signature (.sig, .asc, .minisig)
    let mut detached = Value::Null;
    for (ext, kind) in [(".sig", "gpg"), (".asc", "gpg"), (".minisig", "minisign")] {
        let sig_path = format!("{path}{ext}");
        if std::path::Path::new(&sig_path).is_file() {
            let (verified, tool_msg) = if kind == "gpg" {
                if let Some(gpg) = crate::envmgr::resolve_tool("gpg") {
                    match run_cmd_capture(&gpg, &["--batch", "--verify", &sig_path, path]) {
                        Ok((code, out, err)) => {
                            let msg = format!("{out}{err}").trim().to_string();
                            (code == 0, msg)
                        }
                        Err(e) => (false, e),
                    }
                } else {
                    (false, "gpg not installed".to_string())
                }
            } else if let Some(ms) = crate::envmgr::resolve_tool("minisign") {
                match run_cmd_capture(&ms, &["-V", "-m", path, "-x", &sig_path]) {
                    Ok((code, out, err)) => {
                        let msg = format!("{out}{err}").trim().to_string();
                        (code == 0, msg)
                    }
                    Err(e) => (false, e),
                }
            } else {
                (false, "minisign not installed".to_string())
            };
            if verified {
                signed = true;
            }
            detail_parts.push(format!(
                "detached {kind} signature {sig_path}: {}",
                if verified { "verified" } else { "unverified" }
            ));
            detached = Value::obj(vec![
                ("file", Value::str_val(&sig_path)),
                ("tool", Value::str_val(kind)),
                ("verified", Value::Bool(verified)),
                ("details", Value::str_val(tool_msg)),
            ]);
            break;
        }
    }

    // 4. Owning system package + verification (dpkg or rpm)
    let canon = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    let mut pkg_val = Value::Null;
    // Absolute paths only: dpkg treats a relative argument as a substring pattern.
    let abs = if path.starts_with('/') {
        path.to_string()
    } else {
        std::env::current_dir()
            .map(|d| d.join(path).to_string_lossy().into_owned())
            .unwrap_or_else(|_| canon.clone())
    };
    let mut candidates: Vec<String> = vec![canon.clone()];
    if abs != canon {
        candidates.push(abs);
    }
    // usrmerge: packages may list /lib/... while the file resolves to /usr/lib/...
    if let Some(rest) = canon.strip_prefix("/usr")
        && rest.starts_with('/') {
            candidates.push(rest.to_string());
        }
    let dpkg_info_dir = Path::new("/var/lib/dpkg/info");
    let has_dpkg = dpkg_info_dir.is_dir() || crate::envmgr::resolve_tool("dpkg").is_some();
    if has_dpkg {
        // Fast path: scan /var/lib/dpkg/info/*.list directly (zero subprocesses); only fall back to
        // `dpkg -S` if the directory isn't readable or `/var/lib/dpkg/diversions` mentions a candidate.
        let direct = scan_dpkg_info_lists(dpkg_info_dir, &candidates);
        let need_dpkg_fallback = match &direct {
            Ok(Some(_)) => false,
            Ok(None) => std::fs::read_to_string("/var/lib/dpkg/diversions")
                .map(|d| candidates.iter().any(|c| d.lines().any(|l| l == c)))
                .unwrap_or(false),
            Err(()) => true,
        };
        let owner = match direct {
            Ok(Some(hit)) => Some(hit),
            _ if need_dpkg_fallback => crate::envmgr::resolve_tool("dpkg").and_then(|dpkg| {
                // `dpkg -S` prints `pkg[:arch][, pkg2[:arch]]: /path`; the owner must name exactly our file.
                candidates.iter().find_map(|cand| {
                    let (code, stdout, _) = run_cmd_capture(&dpkg, &["-S", cand]).ok()?;
                    if code != 0 {
                        return None;
                    }
                    stdout.lines().find_map(|line| {
                        if line.starts_with("diversion ") {
                            return None;
                        }
                        let (pkgs, file) = line.split_once(": ")?;
                        (file.trim() == cand).then(|| {
                            let first = pkgs.split(',').next().unwrap_or(pkgs).trim().to_string();
                            (first, cand.clone())
                        })
                    })
                })
            }),
            _ => None,
        };
        if let Some((pkg_raw, owned_file)) = owner {
            let pkg = pkg_raw.split(':').next().unwrap_or(&pkg_raw).to_string();
            let rel = owned_file.trim_start_matches('/');
            // Fast path: check this one file against /var/lib/dpkg/info/<pkg[:arch]>.md5sums instead of
            // hashing every file in the package via `dpkg --verify` (which can take >1.5s on large pkgs).
            let md5_direct = [
                format!("/var/lib/dpkg/info/{pkg_raw}.md5sums"),
                format!("/var/lib/dpkg/info/{pkg}.md5sums"),
            ]
            .into_iter()
            .find_map(|mp| std::fs::read_to_string(mp).ok())
            .and_then(|txt| {
                txt.lines().find_map(|l| {
                    let (h, p) = l.split_once("  ")?;
                    (p.trim() == rel).then(|| h.trim().to_ascii_lowercase())
                })
            });
            let (verified, verify_detail) = if let Some(expected_md5) = md5_direct {
                match std::fs::read(&canon) {
                    Ok(bytes) => {
                        let actual = to_hex(&md5(&bytes));
                        if actual == expected_md5 {
                            (true, String::new())
                        } else {
                            (false, format!("md5 mismatch: expected {expected_md5}, got {actual}"))
                        }
                    }
                    Err(e) => (false, format!("cannot read '{canon}': {e}")),
                }
            } else if let Some(dpkg) = crate::envmgr::resolve_tool("dpkg") {
                match run_cmd_capture(&dpkg, &["--verify", &pkg_raw]) {
                    Ok((vcode, vout, verr)) => {
                        let mismatch: Vec<&str> =
                            vout.lines().filter(|l| l.ends_with(owned_file.as_str())).collect();
                        let ok = vcode == 0 && mismatch.is_empty();
                        let det = if mismatch.is_empty() { verr.trim().to_string() } else { mismatch.join("\n") };
                        (ok, det)
                    }
                    Err(e) => (false, e),
                }
            } else {
                (false, "dpkg not found for verification".to_string())
            };
            if verified {
                signed = true;
            }
            detail_parts.push(format!(
                "dpkg package '{pkg}' ({})",
                if verified { "verified" } else { "modified or unverifiable" }
            ));
            pkg_val = Value::obj(vec![
                ("manager", Value::str_val("dpkg")),
                ("package", Value::str_val(&pkg)),
                ("verified", Value::Bool(verified)),
                ("details", Value::str_val(verify_detail)),
            ]);
        }
    } else if let Some(rpm) = crate::envmgr::resolve_tool("rpm") {
        let owner = candidates.iter().find_map(|cand| {
            let (code, stdout, _) = run_cmd_capture(&rpm, &["-qf", cand]).ok()?;
            let pkgs: Vec<String> = stdout
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty() && !l.contains(' '))
                .collect();
            (code == 0 && !pkgs.is_empty()).then(|| (pkgs, cand.clone()))
        });
        if let Some((pkgs, owned_file)) = owner {
            // `rpm -V` exits non-zero when any file in the package differs, and also when it cannot run.
            // Count a package as verified only if it ran cleanly (no stderr) and nothing names our file.
            let mut verified = true;
            let mut details: Vec<String> = Vec::new();
            for pkg in &pkgs {
                match run_cmd_capture(&rpm, &["-V", pkg]) {
                    Ok((vcode, vout, verr)) => {
                        let hits: Vec<&str> = vout
                            .lines()
                            .filter(|l| l.ends_with(owned_file.as_str()) || l.ends_with(canon.as_str()))
                            .collect();
                        let ran_cleanly = verr.trim().is_empty() && (vcode == 0 || !vout.trim().is_empty());
                        if !ran_cleanly || !hits.is_empty() {
                            verified = false;
                        }
                        details.extend(hits.iter().map(|h| h.to_string()));
                        if !ran_cleanly && !verr.trim().is_empty() {
                            details.push(verr.trim().to_string());
                        }
                    }
                    Err(e) => {
                        verified = false;
                        details.push(e);
                    }
                }
            }
            if verified {
                signed = true;
            }
            let pkg_list = pkgs.join(", ");
            detail_parts.push(format!(
                "rpm package '{pkg_list}' ({})",
                if verified { "verified" } else { "modified or unverifiable" }
            ));
            pkg_val = Value::obj(vec![
                ("manager", Value::str_val("rpm")),
                ("package", Value::str_val(&pkg_list)),
                ("verified", Value::Bool(verified)),
                ("details", Value::str_val(details.join("\n"))),
            ]);
        }
    }

    let details = if detail_parts.is_empty() {
        "no kernel module signature, IMA/EVM xattrs, detached signature, or owning package found".to_string()
    } else {
        detail_parts.join("; ")
    };

    print_json(
        &Value::obj(vec![
            ("path", Value::str_val(path)),
            ("os", Value::str_val("linux")),
            ("signed", Value::Bool(signed)),
            ("details", Value::str_val(details)),
            ("xattrs", Value::str_val(xattr_lines.join("\n"))),
            ("ima_evm", if ima_evm.is_empty() { Value::Null } else { Value::Object(ima_evm) }),
            ("kernel_module_sig", kmod.unwrap_or(Value::Null)),
            ("detached_sig", detached),
            ("package", pkg_val),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_elf_needed_rejects_wrapping_section_offset() {
        // ELF64 LE header with e_shoff near usize::MAX: bounds math must not wrap and index out of range.
        let mut elf = vec![0u8; 128];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // ELFCLASS64
        elf[5] = 1; // little-endian
        elf[40..48].copy_from_slice(&0xFFFF_FFFF_FFFF_FFF0u64.to_le_bytes());
        elf[58..60].copy_from_slice(&64u16.to_le_bytes());
        elf[60..62].copy_from_slice(&1u16.to_le_bytes());
        assert!(parse_elf_needed(&elf).is_empty());
    }

    #[test]
    fn parse_pe_imports_ignores_virtual_tail_rvas() {
        // Minimal synthetic PE32+ image:
        // pe_off = 0x80, opt_off = 0x98, opt_size = 0xF0, sec_start = 0x188 (2 sections = 80 bytes -> 0x1D8)
        // Section 0: vaddr=0x1000, vsize=0x2000, rsize=0x200, rptr=0x200 (raw file range 0x200..0x400)
        // Section 1: vaddr=0x3000, vsize=0x200,  rsize=0x200, rptr=0x400 (raw file range 0x400..0x600)
        // At file 0x400 (section 1) we place "BOGUS.DLL\0".
        // Import descriptor 0 at RVA 0x1000 -> name_rva 0x1080 (in raw range -> "REAL.DLL\0").
        // Import descriptor 1 at RVA 0x1014 -> name_rva 0x1200 (in section 0's virtual tail:
        //   0x1200 - 0x1000 == 0x200 == rsize; buggy rsize.max(vsize) would map to 0x400 = "BOGUS.DLL").
        let mut data = vec![0u8; 0x600];
        let pe_off = 0x80usize;
        let opt_off = pe_off + 24;
        let opt_size = 0xF0usize;
        data[opt_off..opt_off + 2].copy_from_slice(&0x20bu16.to_le_bytes()); // PE32+
        // Import data directory at opt_off + 112 + 8 = opt_off + 120
        data[opt_off + 120..opt_off + 124].copy_from_slice(&0x1000u32.to_le_bytes());

        let sec_start = opt_off + opt_size;
        // Section 0
        data[sec_start + 8..sec_start + 12].copy_from_slice(&0x2000u32.to_le_bytes()); // vsize
        data[sec_start + 12..sec_start + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // vaddr
        data[sec_start + 16..sec_start + 20].copy_from_slice(&0x200u32.to_le_bytes()); // rsize
        data[sec_start + 20..sec_start + 24].copy_from_slice(&0x200u32.to_le_bytes()); // rptr
        // Section 1
        let sec1 = sec_start + 40;
        data[sec1 + 8..sec1 + 12].copy_from_slice(&0x200u32.to_le_bytes());
        data[sec1 + 12..sec1 + 16].copy_from_slice(&0x3000u32.to_le_bytes());
        data[sec1 + 16..sec1 + 20].copy_from_slice(&0x200u32.to_le_bytes());
        data[sec1 + 20..sec1 + 24].copy_from_slice(&0x400u32.to_le_bytes());

        // Import descriptor 0 at file 0x200 (RVA 0x1000)
        data[0x200 + 12..0x200 + 16].copy_from_slice(&0x1080u32.to_le_bytes());
        data[0x200 + 16..0x200 + 20].copy_from_slice(&0x1050u32.to_le_bytes());
        // Import descriptor 1 at file 0x214 (RVA 0x1014): name_rva in virtual tail (0x1200)
        data[0x214 + 12..0x214 + 16].copy_from_slice(&0x1200u32.to_le_bytes());
        data[0x214 + 16..0x214 + 20].copy_from_slice(&0x1060u32.to_le_bytes());
        // Descriptor 2 at 0x228 is all zeros (terminator)

        // Real DLL name at file 0x280 (RVA 0x1080)
        data[0x280..0x289].copy_from_slice(b"REAL.DLL\0");
        // Bogus DLL name at file 0x400 (start of section 1)
        data[0x400..0x40A].copy_from_slice(b"BOGUS.DLL\0");

        let libs = parse_pe_imports(&data, pe_off, opt_size, 2);
        assert_eq!(libs, vec!["REAL.DLL".to_string()]);
    }

    #[test]
    fn scan_dpkg_info_lists_matches_exact_path_only() {
        let dir = std::env::temp_dir().join(format!("dakun_dpkg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("zlib1g:amd64.list"), "/usr/lib/x86_64-linux-gnu/libz.so.1\n").unwrap();
        std::fs::write(dir.join("coreutils.list"), "/usr/bin/ls\n").unwrap();
        std::fs::write(dir.join("ignored.md5sums"), "deadbeef  usr/bin/ls\n").unwrap();

        let hit = scan_dpkg_info_lists(&dir, &["/usr/lib/x86_64-linux-gnu/libz.so.1".to_string()]).unwrap();
        assert_eq!(
            hit,
            Some(("zlib1g:amd64".to_string(), "/usr/lib/x86_64-linux-gnu/libz.so.1".to_string()))
        );
        // Substring or relative path must NOT match
        assert_eq!(scan_dpkg_info_lists(&dir, &["ls".to_string()]).unwrap(), None);
        assert_eq!(scan_dpkg_info_lists(&dir, &["/tmp/ls".to_string()]).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_sign_detects_signed_and_unsigned_and_xattrs() {
        let (signed, details) = mac_sign::codesign_info("/bin/ls").expect("Security.framework loaded");
        assert!(signed, "expected /bin/ls to be signed, got: {details}");
        assert!(details.contains("Identifier=com.apple.ls"), "details: {details}");
        assert!(details.contains("Authority="), "details: {details}");

        let (unsigned, udetails) = mac_sign::codesign_info("/etc/hosts").expect("Security.framework loaded");
        assert!(!unsigned, "expected /etc/hosts to be unsigned, got: {udetails}");

        let tmp = std::env::temp_dir().join(format!("dakun_xattr_test_{}", std::process::id()));
        std::fs::write(&tmp, b"hello").unwrap();
        let cpath = std::ffi::CString::new(tmp.to_string_lossy().as_bytes()).unwrap();
        let cname = std::ffi::CString::new("com.dakun.test").unwrap();
        unsafe extern "C" {
            fn setxattr(
                path: *const std::ffi::c_char,
                name: *const std::ffi::c_char,
                value: *const std::ffi::c_void,
                size: usize,
                position: u32,
                options: std::ffi::c_int,
            ) -> std::ffi::c_int;
        }
        let val = b"ok-value";
        let rc = unsafe { setxattr(cpath.as_ptr(), cname.as_ptr(), val.as_ptr().cast(), val.len(), 0, 0) };
        if rc == 0 {
            let x = mac_sign::read_xattrs(&tmp.to_string_lossy());
            assert!(x.contains("com.dakun.test: ok-value"), "xattrs: {x}");
        }
        let _ = std::fs::remove_file(&tmp);
    }
}
