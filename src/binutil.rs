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

// --- Raw Deflate / Inflate Backend (lazy libz on macOS, miniz_oxide elsewhere) ---

fn raw_inflate(raw: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        crate::dylib::zlib_inflate(raw, -15)
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::raw_inflate(raw)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
                } else if let Some(rest) = e.name.strip_prefix("lib/") {
                    if let Some((abi, _)) = rest.split_once('/') {
                        if !abis.iter().any(|v: &Value| v.as_str() == Some(abi)) {
                            abis.push(Value::str_val(abi));
                        }
                    }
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
    if let Some(f) = filter {
        if !s.to_ascii_lowercase().contains(f) {
            return;
        }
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
    let slice = if &data[0..4] == &[0xCA, 0xFE, 0xBA, 0xBE] {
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
    let (hdr_size, ncmds) = if slice.len() >= 32 && &slice[0..4] == &[0xCF, 0xFA, 0xED, 0xFE] {
        (32usize, u32::from_le_bytes([slice[16], slice[17], slice[18], slice[19]]) as usize)
    } else if slice.len() >= 28 && &slice[0..4] == &[0xCE, 0xFA, 0xED, 0xFE] {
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
        let (code, stdout, stderr) = run_cmd_capture("codesign", &["-dv", "--verbose=2", path])?;
        let (_, xattr_out, _) = run_cmd_capture("xattr", &["-l", path]).unwrap_or((1, String::new(), String::new()));
        let combined = format!("{stdout}{stderr}");
        let out = Value::obj(vec![
            ("path", Value::str_val(path)),
            ("os", Value::str_val("macos")),
            ("signed", Value::Bool(code == 0)),
            ("details", Value::str_val(combined.trim())),
            ("xattrs", Value::str_val(xattr_out.trim())),
        ]);
        print_json(&out, !args.has("minify"));
        return Ok(());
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
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        print_json(
            &Value::obj(vec![
                ("path", Value::str_val(path)),
                ("os", Value::str_val(std::env::consts::OS)),
                ("note", Value::str_val("signature check is macOS/Windows specific")),
            ]),
            !args.has("minify"),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
