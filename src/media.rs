//! Domain 2: Media Probing, Frame Extraction, Synthetic Test Fixtures & Audio/Video QA.
//! Backed by system or ~/.dakun/tools cached ffmpeg/ffprobe + native img::make_grid.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::img;
use crate::json::{self, Value};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "probe" => cmd_probe(args),
        "frames" => cmd_frames(args),
        "fixture" => cmd_fixture(args),
        "analyze" => cmd_analyze(args),
        "trim" => cmd_trim(args),
        "transcode" => cmd_transcode(args),
        "help" | "--help" | "-h" => {
            crate::cli::print_help(
                "dakun media <subcommand>
  probe <file>                     Normalized JSON of streams, codecs, FPS, duration, tags
  frames <file> --at 0,2,5         Extract frames to dir and/or --grid contact.png
  fixture <video|audio|silence>    Generate deterministic test media (-o out.mp4 --duration 5)
  analyze <file> [--loudness|--silence|--black|--ssim ref] Audio/video QA metrics
  trim <in> -o <out> --start 2 --duration 5  Fast stream clip trim
  transcode <in> -o <out>          Compact H.264/WebM/GIF conversion (--crf 26 --width 1280 --fps 12)",
            );
            Ok(())
        }
        other => Err(format!("unknown media subcommand '{other}' (try 'dakun media help')")),
    }
}

fn require_ffmpeg() -> Result<String, String> {
    resolve_tool("ffmpeg").ok_or_else(|| {
        "ffmpeg not found on PATH or in ~/.dakun/tools (run 'dakun env ensure ffmpeg')".to_string()
    })
}

fn require_ffprobe() -> Result<String, String> {
    resolve_tool("ffprobe").ok_or_else(|| {
        "ffprobe not found on PATH or in ~/.dakun/tools (run 'dakun env ensure ffmpeg')".to_string()
    })
}

fn cmd_probe(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "media_file")?;
    if !args.has("raw") {
        match probe_native(path) {
            Ok(Some(out)) => {
                print_json(&out, !args.has("minify"));
                return Ok(());
            }
            Err(e) => return Err(e),
            Ok(None) => {}
        }
    }
    let ffprobe = require_ffprobe()?;
    let (code, stdout, stderr) = run_cmd_capture(
        &ffprobe,
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            path,
        ],
    )?;
    if code != 0 {
        return Err(format!("ffprobe failed: {}", stderr.trim()));
    }
    let raw = json::parse(&stdout)?;
    if args.has("raw") {
        print_json(&raw, !args.has("minify"));
        return Ok(());
    }

    let fmt = raw.get("format");
    let duration = fmt
        .and_then(|f| f.get("duration"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let size = fmt
        .and_then(|f| f.get("size"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let bit_rate = fmt
        .and_then(|f| f.get("bit_rate"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let fmt_name = fmt
        .and_then(|f| f.get("format_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let mut streams_summary = Vec::new();
    if let Some(streams) = raw.get("streams").and_then(|v| v.as_array()) {
        for s in streams {
            let kind = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("other");
            let codec = s.get("codec_name").and_then(|v| v.as_str()).unwrap_or("");
            let mut item = vec![
                ("type", Value::str_val(kind)),
                ("codec", Value::str_val(codec)),
            ];
            if kind == "video" {
                if let Some(w) = s.get("width") {
                    item.push(("width", w.clone()));
                }
                if let Some(h) = s.get("height") {
                    item.push(("height", h.clone()));
                }
                if let Some(fps) = s.get("r_frame_rate") {
                    item.push(("fps", fps.clone()));
                }
                if let Some(pf) = s.get("pix_fmt") {
                    item.push(("pix_fmt", pf.clone()));
                }
            } else if kind == "audio" {
                if let Some(sr) = s.get("sample_rate") {
                    item.push(("sample_rate", sr.clone()));
                }
                if let Some(ch) = s.get("channels") {
                    item.push(("channels", ch.clone()));
                }
            }
            streams_summary.push(Value::obj(item));
        }
    }

    let out = build_probe_json(
        path,
        fmt_name,
        duration,
        size,
        bit_rate,
        streams_summary,
        fmt.and_then(|f| f.get("tags")).cloned().unwrap_or(Value::Null),
    );
    print_json(&out, !args.has("minify"));
    Ok(())
}

fn cmd_frames(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "video")?;
    let ffmpeg = require_ffmpeg()?;
    let out_dir = args
        .opt("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(windows)]
            return crate::cli::temp_dir().join("dakun_frames");
            #[cfg(not(windows))]
            return std::path::PathBuf::from("/tmp/dakun_frames");
        });
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create frame dir: {e}"))?;

    let mut extracted: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();

    if let Some(at_list) = args.opt("at") {
        let timestamps: Vec<&str> = at_list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !timestamps.is_empty() {
            // Extract all requested timestamps in a single ffmpeg process (avoids N process startups).
            let mut ff_args: Vec<String> = vec!["-v".into(), "error".into(), "-y".into()];
            for ts in &timestamps {
                ff_args.push("-ss".into());
                ff_args.push((*ts).to_string());
                ff_args.push("-i".into());
                ff_args.push(path.to_string());
            }
            let mut out_paths: Vec<(PathBuf, String, &str)> = Vec::with_capacity(timestamps.len());
            for (idx, ts) in timestamps.iter().enumerate() {
                let frame_path = out_dir.join(format!("frame_{idx:03}.png"));
                let frame_str = frame_path.to_string_lossy().into_owned();
                ff_args.push("-map".into());
                ff_args.push(format!("{idx}:v:0"));
                ff_args.push("-an".into());
                ff_args.push("-sn".into());
                ff_args.push("-dn".into());
                ff_args.push("-frames:v".into());
                ff_args.push("1".into());
                ff_args.push("-q:v".into());
                ff_args.push("2".into());
                ff_args.push(frame_str.clone());
                out_paths.push((frame_path, frame_str, *ts));
            }
            let refs: Vec<&str> = ff_args.iter().map(String::as_str).collect();
            let (code, _, stderr) = run_cmd_capture(&ffmpeg, &refs)?;
            if code != 0 {
                return Err(format!("ffmpeg frame extract failed: {}", stderr.trim()));
            }
            for (frame_path, frame_str, ts) in out_paths {
                if frame_path.exists() {
                    extracted.push(frame_str);
                    labels.push(format!("T={ts}S"));
                } else {
                    return Err(format!("ffmpeg frame extract produced no output at {ts}"));
                }
            }
        }
    } else {
        let count = args.opt_u32("count", 6)?;
        let fps_expr = args.opt("fps").unwrap_or("1");
        let pattern = out_dir.join("frame_%03d.png").to_string_lossy().into_owned();
        let vf = format!("fps={fps_expr}");
        let max_s = count.to_string();
        let (code, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &["-v", "error", "-y", "-i", path, "-an", "-sn", "-dn", "-vf", &vf, "-frames:v", &max_s, &pattern],
        )?;
        if code != 0 {
            return Err(format!("ffmpeg frames failed: {}", stderr.trim()));
        }
        for i in 1..=count {
            let p = out_dir.join(format!("frame_{i:03}.png"));
            if p.exists() {
                extracted.push(p.to_string_lossy().into_owned());
                labels.push(format!("#{i}"));
            }
        }
    }

    let grid_out = if let Some(grid_path) = args.opt("grid") {
        if !extracted.is_empty() {
            img::make_grid(&extracted, &labels, args.opt_u32("cols", 3)?, args.opt_u32("width", 420)?, grid_path)?;
        }
        Value::str_val(grid_path)
    } else {
        Value::Null
    };

    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("count", Value::uint(extracted.len() as u64)),
            ("frames", Value::Array(extracted.into_iter().map(Value::String).collect())),
            ("grid", grid_out),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_fixture(args: &Args) -> Result<(), String> {
    let kind = args.req_pos(0, "video|audio|silence")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <file>".to_string())?;
    let dur = args.opt("duration").unwrap_or("3");
    let ffmpeg = require_ffmpeg()?;

    let (code, _, stderr) = match kind {
        "video" => {
            let res = args.opt("size").unwrap_or("1280x720");
            let fps = args.opt("fps").unwrap_or("30");
            let src_v = format!("testsrc2=size={res}:rate={fps}:duration={dur}");
            let src_a = format!("sine=frequency=440:duration={dur}");
            run_cmd_capture(
                &ffmpeg,
                &[
                    "-v", "error", "-y", "-f", "lavfi", "-i", &src_v, "-f", "lavfi", "-i", &src_a,
                    "-c:v", "libx264", "-preset", "fast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", out_path,
                ],
            )?
        }
        "audio" => {
            let freq = args.opt("freq").unwrap_or("440");
            let src_a = format!("sine=frequency={freq}:sample_rate=48000:duration={dur}");
            run_cmd_capture(&ffmpeg, &["-v", "error", "-y", "-f", "lavfi", "-i", &src_a, out_path])?
        }
        "silence" => {
            let src_a = "anullsrc=r=48000:cl=stereo".to_string();
            run_cmd_capture(&ffmpeg, &["-v", "error", "-y", "-f", "lavfi", "-i", &src_a, "-t", dur, out_path])?
        }
        other => return Err(format!("unknown fixture kind '{other}' (use video, audio, silence)")),
    };

    if code != 0 {
        return Err(format!("ffmpeg fixture failed: {}", stderr.trim()));
    }
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("kind", Value::str_val(kind)),
            ("duration_sec", Value::str_val(dur)),
            ("out", Value::str_val(out_path)),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_analyze(args: &Args) -> Result<(), String> {
    let path = args.req_pos(0, "media_file")?;
    let ffmpeg = require_ffmpeg()?;

    if let Some(ref_path) = args.opt("ssim") {
        let (_, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &["-i", path, "-i", ref_path, "-lavfi", "ssim", "-f", "null", "-"],
        )?;
        let line = stderr
            .lines()
            .rfind(|l| l.contains("SSIM"))
            .unwrap_or("")
            .trim()
            .to_string();
        print_json(
            &Value::obj(vec![
                ("metric", Value::str_val("ssim")),
                ("summary", Value::str_val(line)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }

    if args.has("black") {
        let (_, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &["-i", path, "-vf", "blackdetect=d=0.1:pix_th=0.10", "-an", "-f", "null", "-"],
        )?;
        let events: Vec<Value> = stderr
            .lines()
            .filter(|l| l.contains("black_start"))
            .map(|l| Value::str_val(l.trim()))
            .collect();
        print_json(
            &Value::obj(vec![
                ("metric", Value::str_val("blackdetect")),
                ("count", Value::uint(events.len() as u64)),
                ("events", Value::Array(events)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }

    if args.has("silence") {
        let (_, _, stderr) = run_cmd_capture(
            &ffmpeg,
            &["-i", path, "-af", "silencedetect=noise=-40dB:d=0.3", "-vn", "-f", "null", "-"],
        )?;
        let events: Vec<Value> = stderr
            .lines()
            .filter(|l| l.contains("silence_start") || l.contains("silence_end"))
            .map(|l| Value::str_val(l.trim()))
            .collect();
        print_json(
            &Value::obj(vec![
                ("metric", Value::str_val("silencedetect")),
                ("count", Value::uint(events.len() as u64)),
                ("events", Value::Array(events)),
            ]),
            !args.has("minify"),
        );
        return Ok(());
    }

    // Default: audio volume / loudness summary
    let (_, _, stderr) = run_cmd_capture(
        &ffmpeg,
        &["-i", path, "-af", "volumedetect", "-vn", "-f", "null", "-"],
    )?;
    let mut mean_db = Value::Null;
    let mut max_db = Value::Null;
    for l in stderr.lines() {
        if let Some(rest) = l.split("mean_volume:").nth(1) {
            mean_db = Value::str_val(rest.trim());
        }
        if let Some(rest) = l.split("max_volume:").nth(1) {
            max_db = Value::str_val(rest.trim());
        }
    }
    print_json(
        &Value::obj(vec![
            ("metric", Value::str_val("volumedetect")),
            ("mean_volume", mean_db),
            ("max_volume", max_db),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_trim(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <file>".to_string())?;
    let start = args.opt("start").unwrap_or("0");
    let dur = args.opt("duration").unwrap_or("5");
    let ffmpeg = require_ffmpeg()?;
    let (code, _, stderr) = run_cmd_capture(
        &ffmpeg,
        &["-v", "error", "-y", "-ss", start, "-i", inp, "-t", dur, "-c", "copy", out_path],
    )?;
    if code != 0 {
        return Err(format!("ffmpeg trim failed: {}", stderr.trim()));
    }
    print_json(
        &Value::obj(vec![("ok", Value::Bool(true)), ("out", Value::str_val(out_path))]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_transcode(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <file>".to_string())?;
    let ffmpeg = require_ffmpeg()?;

    let (code, _, stderr) = if out_path.to_ascii_lowercase().ends_with(".gif") {
        let fps = args.opt("fps").unwrap_or("12");
        let width = args.opt("width").unwrap_or("720");
        let vf = format!(
            "fps={fps},scale={width}:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse"
        );
        run_cmd_capture(&ffmpeg, &["-v", "error", "-y", "-i", inp, "-vf", &vf, out_path])?
    } else {
        let crf = args.opt("crf").unwrap_or("26");
        let mut ff_args = vec![
            "-v", "error", "-y", "-i", inp, "-c:v", "libx264", "-crf", crf, "-pix_fmt", "yuv420p", "-c:a", "aac",
        ];
        // libx264's own default preset (medium) unless the caller asks for another.
        if let Some(preset) = args.opt("preset") {
            ff_args.push("-preset");
            ff_args.push(preset);
        }
        let scale_vf;
        if let Some(w) = args.opt("width") {
            scale_vf = format!("scale={w}:-2");
            ff_args.push("-vf");
            ff_args.push(&scale_vf);
        }
        ff_args.push(out_path);
        run_cmd_capture(&ffmpeg, &ff_args)?
    };
    if code != 0 {
        return Err(format!("ffmpeg transcode failed: {}", stderr.trim()));
    }
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

// --- Lean native container prober (WAV + ISO-BMFF MP4/MOV) ---

fn probe_native(path: &str) -> Result<Option<Value>, String> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            if path != "-" && !path.contains("://") && !path.starts_with("pipe:") {
                return Err(format!("cannot open '{path}': {e}"));
            }
            return Ok(None);
        }
    };
    let file_size = match file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        _ => return Ok(None),
    };
    if file_size < 12 {
        return Ok(None);
    }
    let mut hdr = [0u8; 12];
    if file.read_exact(&mut hdr).is_err() {
        return Ok(None);
    }
    if &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
        return Ok(probe_wav(&mut file, path, file_size));
    }
    if matches!(&hdr[4..8], b"ftyp" | b"free" | b"skip" | b"wide") {
        return Ok(probe_mp4(&mut file, path, file_size));
    }
    Ok(None)
}

#[inline(never)]
fn build_probe_json(
    path: &str,
    format: &str,
    duration: f64,
    size_bytes: u64,
    bit_rate: u64,
    streams: Vec<Value>,
    tags: Value,
) -> Value {
    Value::obj(vec![
        ("path", Value::str_val(path)),
        ("format", Value::str_val(format)),
        ("duration_sec", Value::num((duration * 1000.0).round() / 1000.0)),
        ("size_bytes", Value::uint(size_bytes)),
        ("bit_rate", Value::uint(bit_rate)),
        ("streams", Value::Array(streams)),
        ("tags", tags),
    ])
}

fn u16_le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u16_be(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

fn u32_be(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u64_be(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
    ])
}

fn read_exact_vec(file: &mut File, len: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn probe_wav(file: &mut File, path: &str, file_size: u64) -> Option<Value> {
    const KSDATAFORMAT_TAIL: [u8; 14] = [
        0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ];
    let mut pos = 12u64;
    let mut codec: Option<&'static str> = None;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut byte_rate = 0u32;
    let mut block_align = 0u16;
    let mut data_size = 0u64;
    let mut tags: Vec<(&'static str, Value)> = Vec::new();

    for _ in 0..1024 {
        if pos.checked_add(8)? > file_size {
            break;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut ch = [0u8; 8];
        file.read_exact(&mut ch).ok()?;
        let sz = u32_le(&ch, 4) as u64;
        let data_end = pos.checked_add(8)?.checked_add(sz)?;
        if data_end > file_size {
            return None;
        }
        match &ch[0..4] {
            b"fmt " => {
                if !(16..=4096).contains(&sz) {
                    return None;
                }
                let buf = read_exact_vec(file, sz as usize)?;
                let tag = u16_le(&buf, 0);
                channels = u16_le(&buf, 2);
                sample_rate = u32_le(&buf, 4);
                byte_rate = u32_le(&buf, 8);
                block_align = u16_le(&buf, 12);
                let bps = u16_le(&buf, 14);
                let eff_tag = if tag == 0xFFFE
                    && buf.len() >= 40
                    && buf[26..40] == KSDATAFORMAT_TAIL
                {
                    u16_le(&buf, 24)
                } else {
                    tag
                };
                codec = Some(match (eff_tag, bps) {
                    (1, 8) => "pcm_u8",
                    (1, 16) => "pcm_s16le",
                    (1, 24) => "pcm_s24le",
                    (1, 32) => "pcm_s32le",
                    (3, 32) => "pcm_f32le",
                    (3, 64) => "pcm_f64le",
                    (6, 8) => "pcm_alaw",
                    (7, 8) => "pcm_mulaw",
                    _ => return None,
                });
            }
            b"data" => {
                data_size = sz;
            }
            b"LIST" if (4..=4096).contains(&sz) => {
                let buf = read_exact_vec(file, sz as usize)?;
                if &buf[0..4] == b"INFO" {
                    let mut i = 4usize;
                    while i + 8 <= buf.len() {
                        let sub_sz = u32_le(&buf, i + 4) as usize;
                        let Some(end) = i.checked_add(8).and_then(|v| v.checked_add(sub_sz)) else {
                            break;
                        };
                        if end > buf.len() {
                            break;
                        }
                        let key = match &buf[i..i + 4] {
                            b"ISFT" => Some("encoder"),
                            b"INAM" => Some("title"),
                            b"IART" => Some("artist"),
                            b"ICMT" => Some("comment"),
                            _ => None,
                        };
                        if let Some(k) = key
                            && let Ok(s) = std::str::from_utf8(&buf[i + 8..end])
                        {
                            let trimmed = s.trim_end_matches('\0');
                            if !trimmed.is_empty() {
                                tags.push((k, Value::str_val(trimmed)));
                            }
                        }
                        i = end.saturating_add(sub_sz & 1);
                    }
                }
            }
            _ => {}
        }
        pos = data_end.saturating_add(sz & 1);
    }

    let codec = codec?;
    if channels == 0 || sample_rate == 0 || data_size == 0 {
        return None;
    }
    let bytes_per_sec = if block_align > 0 {
        (sample_rate as u64).checked_mul(block_align as u64)?
    } else {
        byte_rate as u64
    };
    if bytes_per_sec == 0 {
        return None;
    }
    let duration = data_size as f64 / bytes_per_sec as f64;
    if !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let stream = Value::obj(vec![
        ("type", Value::str_val("audio")),
        ("codec", Value::str_val(codec)),
        ("sample_rate", Value::String(sample_rate.to_string())),
        ("channels", Value::uint(channels as u64)),
    ]);
    let tags_val = if tags.is_empty() {
        Value::Null
    } else {
        Value::obj(tags)
    };
    let bit_rate = ((file_size as f64) * 8.0 / duration) as u64;
    Some(build_probe_json(
        path,
        "wav",
        duration,
        file_size,
        bit_rate,
        vec![stream],
        tags_val,
    ))
}

fn next_box<'a>(buf: &'a [u8], pos: &mut usize) -> Option<([u8; 4], &'a [u8])> {
    let start = *pos;
    if start.checked_add(8)? > buf.len() {
        return None;
    }
    let size32 = u32_be(buf, start);
    let kind = [buf[start + 4], buf[start + 5], buf[start + 6], buf[start + 7]];
    let (size, hdr_len) = match size32 {
        0 => (buf.len() - start, 8usize),
        1 => {
            if start.checked_add(16)? > buf.len() {
                return None;
            }
            let s = usize::try_from(u64_be(buf, start + 8)).ok()?;
            if s < 16 {
                return None;
            }
            (s, 16usize)
        }
        s if s >= 8 => (s as usize, 8usize),
        _ => return None,
    };
    let end = start.checked_add(size)?;
    if end > buf.len() {
        return None;
    }
    *pos = end;
    Some((kind, &buf[start + hdr_len..end]))
}

fn find_box<'a>(buf: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
    let mut pos = 0;
    while let Some((kind, body)) = next_box(buf, &mut pos) {
        if &kind == target {
            return Some(body);
        }
    }
    None
}

fn parse_mvhd_or_mdhd(body: &[u8]) -> Option<(u32, u64)> {
    let ver = *body.first()?;
    match ver {
        0 if body.len() >= 20 => Some((u32_be(body, 12), u32_be(body, 16) as u64)),
        1 if body.len() >= 32 => Some((u32_be(body, 20), u64_be(body, 24))),
        _ => None,
    }
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn format_fps(num: u64, den: u64) -> String {
    let g = gcd_u64(num, den);
    let (n, d) = (num / g, den / g);
    let (n, d) = if d <= 1001 {
        (n, d)
    } else {
        let scaled = (((num as f64) * 1000.0) / (den as f64)).round() as u64;
        let g2 = gcd_u64(scaled, 1000);
        (scaled / g2, 1000 / g2)
    };
    let mut s = n.to_string();
    s.push('/');
    s.push_str(&d.to_string());
    s
}

fn read_desc_len(b: &[u8], i: &mut usize) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        let byte = *b.get(*i)?;
        *i += 1;
        len = (len << 7) | (byte & 0x7F) as usize;
        if (byte & 0x80) == 0 {
            return Some(len);
        }
    }
    Some(len)
}

fn parse_esds(body: &[u8]) -> (Option<&'static str>, Option<u32>, Option<u32>) {
    const AAC_RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    if body.len() < 8 {
        return (None, None, None);
    }
    let mut i = 4usize; // version + flags
    if body.get(i) == Some(&0x03) {
        i += 1;
        if read_desc_len(body, &mut i).is_none() || i + 3 > body.len() {
            return (None, None, None);
        }
        let flags = body[i + 2];
        i += 3;
        if (flags & 0x80) != 0 {
            i += 2;
        }
        if (flags & 0x40) != 0 {
            let Some(&ulen) = body.get(i) else {
                return (None, None, None);
            };
            i += 1 + ulen as usize;
        }
        if (flags & 0x20) != 0 {
            i += 2;
        }
    }
    if body.get(i) != Some(&0x04) {
        return (None, None, None);
    }
    i += 1;
    if read_desc_len(body, &mut i).is_none() || i + 13 > body.len() {
        return (None, None, None);
    }
    let codec = match body[i] {
        0x40 | 0x66 | 0x67 | 0x68 => Some("aac"),
        0x69 | 0x6B => Some("mp3"),
        0xA5 => Some("ac3"),
        0xA6 => Some("eac3"),
        0xAD => Some("opus"),
        _ => None,
    };
    i += 13;
    let (mut asc_sr, mut asc_ch) = (None, None);
    if codec == Some("aac") && body.get(i) == Some(&0x05) {
        i += 1;
        if let Some(dlen) = read_desc_len(body, &mut i)
            && dlen >= 2
            && i + 2 <= body.len()
        {
            let bits = ((body[i] as u32) << 8) | (body[i + 1] as u32);
            let aot = bits >> 11;
            if aot == 2 {
                let sf_idx = ((bits >> 7) & 0x0F) as usize;
                if let Some(&r) = AAC_RATES.get(sf_idx) {
                    asc_sr = Some(r);
                }
                asc_ch = match (bits >> 3) & 0x0F {
                    c @ 1..=6 => Some(c),
                    7 => Some(8),
                    _ => None,
                };
            }
        }
    }
    (codec, asc_sr, asc_ch)
}

fn find_esds(children: &[u8]) -> Option<&[u8]> {
    let mut pos = 0;
    while let Some((kind, body)) = next_box(children, &mut pos) {
        if &kind == b"esds" {
            return Some(body);
        }
        if &kind == b"wave"
            && let Some(esds) = find_box(body, b"esds")
        {
            return Some(esds);
        }
    }
    None
}

fn map_video_fourcc(fourcc: &[u8; 4]) -> Option<&'static str> {
    Some(match fourcc {
        b"avc1" | b"avc3" => "h264",
        b"hvc1" | b"hev1" => "hevc",
        b"vp09" => "vp9",
        b"vp08" => "vp8",
        b"av01" => "av1",
        b"mp4v" => "mpeg4",
        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => "prores",
        b"jpeg" | b"mjpa" | b"mjpb" => "mjpeg",
        _ => return None,
    })
}

fn map_audio_fourcc(fourcc: &[u8; 4]) -> Option<&'static str> {
    Some(match fourcc {
        b"mp4a" => "aac",
        b".mp3" => "mp3",
        b"Opus" => "opus",
        b"fLaC" => "flac",
        b"ac-3" => "ac3",
        b"ec-3" => "eac3",
        b"alac" => "alac",
        b"sowt" => "pcm_s16le",
        b"twos" => "pcm_s16be",
        b"raw " => "pcm_u8",
        b"fl32" => "pcm_f32be",
        b"in24" => "pcm_s24be",
        b"in32" => "pcm_s32be",
        b"ulaw" => "pcm_mulaw",
        b"alaw" => "pcm_alaw",
        _ => return None,
    })
}

fn parse_mp4_trak(trak: &[u8]) -> Option<Value> {
    let mdia = find_box(trak, b"mdia")?;
    let mut mdhd_timescale = 0u32;
    let mut mdhd_duration = 0u64;
    let mut handler: Option<[u8; 4]> = None;
    let mut minf: Option<&[u8]> = None;

    let mut pos = 0;
    while let Some((kind, body)) = next_box(mdia, &mut pos) {
        match &kind {
            b"mdhd" => {
                let (ts, dur) = parse_mvhd_or_mdhd(body)?;
                mdhd_timescale = ts;
                mdhd_duration = dur;
            }
            b"hdlr" if body.len() >= 12 => {
                handler = Some([body[8], body[9], body[10], body[11]]);
            }
            b"minf" => minf = Some(body),
            _ => {}
        }
    }

    let kind = match &handler? {
        b"vide" => "video",
        b"soun" => "audio",
        b"subt" | b"sbtl" | b"text" => "subtitle",
        b"tmcd" | b"meta" | b"hint" | b"data" => "data",
        _ => return None,
    };

    let stbl = find_box(minf?, b"stbl")?;
    let mut stsd: Option<&[u8]> = None;
    let mut stts: Option<&[u8]> = None;
    let mut stsz: Option<&[u8]> = None;

    let mut spos = 0;
    while let Some((bkind, body)) = next_box(stbl, &mut spos) {
        match &bkind {
            b"stsd" => stsd = Some(body),
            b"stts" => stts = Some(body),
            b"stsz" => stsz = Some(body),
            _ => {}
        }
    }

    let stsd = stsd?;
    if stsd.len() < 8 {
        return None;
    }
    let entry_count = u32_be(stsd, 4);
    if entry_count == 0 {
        if kind == "video" || kind == "audio" {
            return None;
        }
        return Some(Value::obj(vec![
            ("type", Value::str_val(kind)),
            ("codec", Value::str_val("")),
        ]));
    }
    if stsd.len() < 16 {
        return None;
    }
    let entry_size = u32_be(stsd, 8) as usize;
    if entry_size < 8 || 8usize.checked_add(entry_size)? > stsd.len() {
        return None;
    }
    let entry = &stsd[8..8 + entry_size];
    let fourcc = [entry[4], entry[5], entry[6], entry[7]];

    match kind {
        "video" => {
            let codec = map_video_fourcc(&fourcc)?;
            if entry.len() < 36 {
                return None;
            }
            let width = u16_be(entry, 32) as u64;
            let height = u16_be(entry, 34) as u64;
            if width == 0 || height == 0 {
                return None;
            }

            let mut fps: Option<String> = None;
            if mdhd_timescale > 0 {
                if let Some(sb) = stts
                    && sb.len() >= 8
                {
                    let cnt = u32_be(sb, 4) as usize;
                    if cnt > 0 && cnt <= 1_000_000 && sb.len() >= 8 + cnt * 8 {
                        let mut total_samples = 0u64;
                        let mut total_delta = 0u64;
                        let mut ok = true;
                        for idx in 0..cnt {
                            let sc = u32_be(sb, 8 + idx * 8) as u64;
                            let sd = u32_be(sb, 12 + idx * 8) as u64;
                            match total_samples
                                .checked_add(sc)
                                .zip(sc.checked_mul(sd).and_then(|p| total_delta.checked_add(p)))
                            {
                                Some((ts, td)) => {
                                    total_samples = ts;
                                    total_delta = td;
                                }
                                None => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if ok
                            && total_samples > 0
                            && total_delta > 0
                            && let Some(num) = (mdhd_timescale as u64).checked_mul(total_samples)
                        {
                            fps = Some(format_fps(num, total_delta));
                        }
                    }
                }
                if fps.is_none()
                    && let Some(szb) = stsz
                    && szb.len() >= 12
                {
                    let sample_count = u32_be(szb, 8) as u64;
                    if sample_count > 0
                        && mdhd_duration > 0
                        && let Some(num) = (mdhd_timescale as u64).checked_mul(sample_count)
                    {
                        fps = Some(format_fps(num, mdhd_duration));
                    }
                }
            }

            let mut item = vec![
                ("type", Value::str_val("video")),
                ("codec", Value::str_val(codec)),
                ("width", Value::uint(width)),
                ("height", Value::uint(height)),
            ];
            if let Some(f) = fps {
                item.push(("fps", Value::String(f)));
            }
            Some(Value::obj(item))
        }
        "audio" => {
            if entry.len() < 36 {
                return None;
            }
            let ver = u16_be(entry, 16);
            let (mut channels, mut sample_rate, child_off) = match ver {
                0 => (u16_be(entry, 24) as u32, u16_be(entry, 32) as u32, 36usize),
                1 if entry.len() >= 52 => (u16_be(entry, 24) as u32, u16_be(entry, 32) as u32, 52usize),
                2 if entry.len() >= 72 => {
                    let sr = f64::from_be_bytes(entry[40..48].try_into().ok()?) as u32;
                    let ch = u32_be(entry, 48);
                    (ch, sr, 72usize)
                }
                _ => return None,
            };
            let mut codec = map_audio_fourcc(&fourcc)?;
            if &fourcc == b"mp4a"
                && child_off < entry.len()
                && let Some(esds) = find_esds(&entry[child_off..])
            {
                let (es_codec, asc_sr, asc_ch) = parse_esds(esds);
                if let Some(c) = es_codec {
                    codec = c;
                }
                if sample_rate == 0
                    && let Some(r) = asc_sr
                {
                    sample_rate = r;
                }
                if let Some(c) = asc_ch {
                    channels = c;
                }
            }
            if sample_rate == 0 && mdhd_timescale > 0 {
                sample_rate = mdhd_timescale;
            }
            if sample_rate == 0 || channels == 0 {
                return None;
            }
            Some(Value::obj(vec![
                ("type", Value::str_val("audio")),
                ("codec", Value::str_val(codec)),
                ("sample_rate", Value::String(sample_rate.to_string())),
                ("channels", Value::uint(channels as u64)),
            ]))
        }
        _ => {
            let codec = match &fourcc {
                b"tx3g" => "mov_text".to_string(),
                b"wvtt" => "webvtt".to_string(),
                _ => std::str::from_utf8(&fourcc).unwrap_or("").trim().to_string(),
            };
            Some(Value::obj(vec![
                ("type", Value::str_val(kind)),
                ("codec", Value::String(codec)),
            ]))
        }
    }
}

fn probe_mp4(file: &mut File, path: &str, file_size: u64) -> Option<Value> {
    let mut pos = 0u64;
    let mut saw_ftyp = false;
    let mut moov_buf: Option<Vec<u8>> = None;
    let mut tags: Vec<(&'static str, Value)> = Vec::new();

    for _ in 0..1024 {
        if pos.checked_add(8)? > file_size {
            break;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 8];
        file.read_exact(&mut h).ok()?;
        let size32 = u32_be(&h, 0);
        let kind = [h[4], h[5], h[6], h[7]];
        let (box_size, hdr_len) = match size32 {
            0 => (file_size - pos, 8u64),
            1 => {
                if pos.checked_add(16)? > file_size {
                    return None;
                }
                let mut ext = [0u8; 8];
                file.read_exact(&mut ext).ok()?;
                let s = u64_be(&ext, 0);
                if s < 16 {
                    return None;
                }
                (s, 16u64)
            }
            s if s >= 8 => (s as u64, 8u64),
            _ => return None,
        };
        let next = pos.checked_add(box_size)?;
        if next > file_size {
            return None;
        }
        let body_len = box_size - hdr_len;
        match &kind {
            b"ftyp" => {
                if !(8..=4096).contains(&body_len) {
                    return None;
                }
                let buf = read_exact_vec(file, body_len as usize)?;
                if !buf[0..4].iter().all(|&b| (0x20..=0x7E).contains(&b)) {
                    return None;
                }
                let major = std::str::from_utf8(&buf[0..4]).ok()?;
                let minor = u32_be(&buf, 4);
                tags.push(("major_brand", Value::str_val(major)));
                tags.push(("minor_version", Value::String(minor.to_string())));
                if buf.len() > 8 {
                    let mut compat = String::new();
                    let mut i = 8;
                    while i + 4 <= buf.len() {
                        if let Ok(s) = std::str::from_utf8(&buf[i..i + 4])
                            && s.bytes().all(|b| (0x20..=0x7E).contains(&b))
                        {
                            compat.push_str(s);
                        }
                        i += 4;
                    }
                    if !compat.is_empty() {
                        tags.push(("compatible_brands", Value::String(compat)));
                    }
                }
                saw_ftyp = true;
            }
            b"moov" => {
                if body_len > 16 * 1024 * 1024 {
                    return None;
                }
                moov_buf = Some(read_exact_vec(file, body_len as usize)?);
            }
            b"moof" => return None,
            _ => {}
        }
        pos = next;
    }

    if !saw_ftyp {
        return None;
    }
    let moov = moov_buf?;
    let mut duration_sec: Option<f64> = None;
    let mut streams: Vec<Value> = Vec::new();
    let mut mpos = 0usize;
    while let Some((kind, body)) = next_box(&moov, &mut mpos) {
        match &kind {
            b"mvex" => return None,
            b"mvhd" => {
                let (ts, dur) = parse_mvhd_or_mdhd(body)?;
                if ts == 0 || dur == 0 {
                    return None;
                }
                duration_sec = Some(dur as f64 / ts as f64);
            }
            b"trak" => {
                streams.push(parse_mp4_trak(body)?);
            }
            _ => {}
        }
    }

    let duration = duration_sec?;
    if !duration.is_finite() || duration <= 0.0 || streams.is_empty() {
        return None;
    }
    let tags_val = if tags.is_empty() {
        Value::Null
    } else {
        Value::obj(tags)
    };
    let bit_rate = ((file_size as f64) * 8.0 / duration) as u64;
    Some(build_probe_json(
        path,
        "mov,mp4,m4a,3gp,3g2,mj2",
        duration,
        file_size,
        bit_rate,
        streams,
        tags_val,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_file(ext: &str, bytes: &[u8]) -> PathBuf {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "dakun_media_test_{}_{}.{}",
            std::process::id(),
            id,
            ext
        ));
        let mut f = File::create(&p).unwrap();
        f.write_all(bytes).unwrap();
        p
    }

    fn make_wav(tag: u16, channels: u16, sample_rate: u32, bps: u16, frames: u32) -> Vec<u8> {
        let block_align = channels * (bps / 8);
        let byte_rate = sample_rate * block_align as u32;
        let data_sz = frames * block_align as u32;
        let riff_sz = 4 + 24 + 8 + data_sz;
        let mut out = Vec::with_capacity((riff_sz + 8) as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_sz.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bps.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_sz.to_le_bytes());
        out.resize(out.len() + data_sz as usize, 0);
        out
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let sz = (8 + body.len()) as u32;
        let mut out = Vec::with_capacity(sz as usize);
        out.extend_from_slice(&sz.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn make_minimal_mp4(width: u16, height: u16, mdat_len: usize) -> Vec<u8> {
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(b"isom");
        ftyp.extend_from_slice(&512u32.to_be_bytes());
        ftyp.extend_from_slice(b"isomiso2avc1mp41");

        // mvhd v0: timescale 1000, duration 2000 (2.0s)
        let mut mvhd = vec![0u8; 20];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&2000u32.to_be_bytes());

        // Video track: 30 fps (timescale 30000, delta 1000, 60 samples)
        let mut v_mdhd = vec![0u8; 20];
        v_mdhd[12..16].copy_from_slice(&30000u32.to_be_bytes());
        v_mdhd[16..20].copy_from_slice(&60000u32.to_be_bytes());
        let mut v_hdlr = vec![0u8; 16];
        v_hdlr[8..12].copy_from_slice(b"vide");
        let mut v_entry = vec![0u8; 36];
        v_entry[0..4].copy_from_slice(&36u32.to_be_bytes());
        v_entry[4..8].copy_from_slice(b"avc1");
        v_entry[32..34].copy_from_slice(&width.to_be_bytes());
        v_entry[34..36].copy_from_slice(&height.to_be_bytes());
        let mut v_stsd = vec![0u8; 8];
        v_stsd[4..8].copy_from_slice(&1u32.to_be_bytes());
        v_stsd.extend_from_slice(&v_entry);
        let mut v_stts = vec![0u8; 16];
        v_stts[4..8].copy_from_slice(&1u32.to_be_bytes());
        v_stts[8..12].copy_from_slice(&60u32.to_be_bytes());
        v_stts[12..16].copy_from_slice(&1000u32.to_be_bytes());
        let mut v_stbl = Vec::new();
        v_stbl.extend_from_slice(&mp4_box(b"stsd", &v_stsd));
        v_stbl.extend_from_slice(&mp4_box(b"stts", &v_stts));
        let v_minf = mp4_box(b"minf", &mp4_box(b"stbl", &v_stbl));
        let mut v_mdia = Vec::new();
        v_mdia.extend_from_slice(&mp4_box(b"mdhd", &v_mdhd));
        v_mdia.extend_from_slice(&mp4_box(b"hdlr", &v_hdlr));
        v_mdia.extend_from_slice(&v_minf);
        let v_trak = mp4_box(b"trak", &mp4_box(b"mdia", &v_mdia));

        // Audio track: AAC 48000Hz stereo
        let mut a_mdhd = vec![0u8; 20];
        a_mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        a_mdhd[16..20].copy_from_slice(&96000u32.to_be_bytes());
        let mut a_hdlr = vec![0u8; 16];
        a_hdlr[8..12].copy_from_slice(b"soun");
        let mut a_entry = vec![0u8; 36];
        a_entry[0..4].copy_from_slice(&36u32.to_be_bytes());
        a_entry[4..8].copy_from_slice(b"mp4a");
        a_entry[24..26].copy_from_slice(&2u16.to_be_bytes());
        a_entry[32..34].copy_from_slice(&48000u16.to_be_bytes());
        let mut a_stsd = vec![0u8; 8];
        a_stsd[4..8].copy_from_slice(&1u32.to_be_bytes());
        a_stsd.extend_from_slice(&a_entry);
        let a_stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &a_stsd));
        let a_minf = mp4_box(b"minf", &a_stbl);
        let mut a_mdia = Vec::new();
        a_mdia.extend_from_slice(&mp4_box(b"mdhd", &a_mdhd));
        a_mdia.extend_from_slice(&mp4_box(b"hdlr", &a_hdlr));
        a_mdia.extend_from_slice(&a_minf);
        let a_trak = mp4_box(b"trak", &mp4_box(b"mdia", &a_mdia));

        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&mp4_box(b"mvhd", &mvhd));
        moov_body.extend_from_slice(&v_trak);
        moov_body.extend_from_slice(&a_trak);

        let mut out = Vec::new();
        out.extend_from_slice(&mp4_box(b"ftyp", &ftyp));
        out.extend_from_slice(&mp4_box(b"mdat", &vec![0u8; mdat_len]));
        out.extend_from_slice(&mp4_box(b"moov", &moov_body));
        out
    }

    #[test]
    fn probe_wav_pcm_and_float() {
        let p1 = temp_file("wav", &make_wav(1, 2, 48000, 16, 24000));
        let v = probe_native(p1.to_str().unwrap()).unwrap().unwrap();
        let _ = std::fs::remove_file(&p1);
        assert_eq!(v.get("format").and_then(Value::as_str), Some("wav"));
        assert_eq!(v.get("duration_sec").and_then(Value::as_f64), Some(0.5));
        let s = &v.get("streams").and_then(Value::as_array).unwrap()[0];
        assert_eq!(s.get("type").and_then(Value::as_str), Some("audio"));
        assert_eq!(s.get("codec").and_then(Value::as_str), Some("pcm_s16le"));
        assert_eq!(s.get("sample_rate").and_then(Value::as_str), Some("48000"));
        assert_eq!(s.get("channels").and_then(Value::as_f64), Some(2.0));

        let p2 = temp_file("wav", &make_wav(3, 1, 44100, 32, 44100));
        let v2 = probe_native(p2.to_str().unwrap()).unwrap().unwrap();
        let _ = std::fs::remove_file(&p2);
        assert_eq!(v2.get("duration_sec").and_then(Value::as_f64), Some(1.0));
        let s2 = &v2.get("streams").and_then(Value::as_array).unwrap()[0];
        assert_eq!(s2.get("codec").and_then(Value::as_str), Some("pcm_f32le"));
        assert_eq!(s2.get("sample_rate").and_then(Value::as_str), Some("44100"));
        assert_eq!(s2.get("channels").and_then(Value::as_f64), Some(1.0));
    }

    #[test]
    fn probe_mp4_skips_mdat_and_extracts_streams() {
        let bytes = make_minimal_mp4(1920, 1080, 65536);
        let p = temp_file("mp4", &bytes);
        let v = probe_native(p.to_str().unwrap()).unwrap().unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(
            v.get("format").and_then(Value::as_str),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        assert_eq!(v.get("duration_sec").and_then(Value::as_f64), Some(2.0));
        assert_eq!(
            v.get("size_bytes").and_then(Value::as_f64),
            Some(bytes.len() as f64)
        );
        let streams = v.get("streams").and_then(Value::as_array).unwrap();
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].get("type").and_then(Value::as_str), Some("video"));
        assert_eq!(streams[0].get("codec").and_then(Value::as_str), Some("h264"));
        assert_eq!(streams[0].get("width").and_then(Value::as_f64), Some(1920.0));
        assert_eq!(streams[0].get("height").and_then(Value::as_f64), Some(1080.0));
        assert_eq!(streams[0].get("fps").and_then(Value::as_str), Some("30/1"));
        assert_eq!(streams[1].get("type").and_then(Value::as_str), Some("audio"));
        assert_eq!(streams[1].get("codec").and_then(Value::as_str), Some("aac"));
        assert_eq!(
            streams[1].get("sample_rate").and_then(Value::as_str),
            Some("48000")
        );
        assert_eq!(streams[1].get("channels").and_then(Value::as_f64), Some(2.0));
        assert_eq!(
            v.get("tags")
                .and_then(|t| t.get("major_brand"))
                .and_then(Value::as_str),
            Some("isom")
        );
    }

    #[test]
    fn probe_native_fallback_and_errors() {
        // Unsupported format (WebM/EBML magic) returns Ok(None) -> fallback to ffprobe.
        let p_ebml = temp_file("webm", &[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(probe_native(p_ebml.to_str().unwrap()).unwrap().is_none());
        let _ = std::fs::remove_file(&p_ebml);

        // Truncated WAV returns Ok(None) -> fallback.
        let mut trunc_wav = make_wav(1, 1, 48000, 16, 4800);
        trunc_wav.truncate(60);
        let p_tw = temp_file("wav", &trunc_wav);
        assert!(probe_native(p_tw.to_str().unwrap()).unwrap().is_none());
        let _ = std::fs::remove_file(&p_tw);

        // Fragmented MP4 (with moof) returns Ok(None) -> fallback.
        let mut frag = make_minimal_mp4(320, 240, 16);
        frag.extend_from_slice(&mp4_box(b"moof", &[0u8; 8]));
        let p_frag = temp_file("mp4", &frag);
        assert!(probe_native(p_frag.to_str().unwrap()).unwrap().is_none());
        let _ = std::fs::remove_file(&p_frag);

        // Missing local file returns Err directly.
        let missing = std::env::temp_dir().join("dakun_definitely_missing_media_file_999.mp4");
        assert!(probe_native(missing.to_str().unwrap()).is_err());
    }
}
