//! Domain 2: Media Probing, Frame Extraction, Synthetic Test Fixtures & Audio/Video QA.
//! Backed by system or ~/.dakun/tools cached ffmpeg/ffprobe + native img::make_grid.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::envmgr::resolve_tool;
use crate::img;
use crate::json::{self, Value};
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

    let out = Value::obj(vec![
        ("path", Value::str_val(path)),
        ("format", Value::str_val(fmt_name)),
        ("duration_sec", Value::num((duration * 1000.0).round() / 1000.0)),
        ("size_bytes", Value::uint(size)),
        ("bit_rate", Value::uint(bit_rate)),
        ("streams", Value::Array(streams_summary)),
        ("tags", fmt.and_then(|f| f.get("tags")).cloned().unwrap_or(Value::Null)),
    ]);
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
