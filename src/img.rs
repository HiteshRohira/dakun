//! Domain 1: Visual QA & Image Toolkit built for AI agents.
//! Fast native PNG/JPEG/WebP/BMP/GIF/ICO ops: info, resize, convert, crop, diff, blank-check,
//! contact-sheet grid stitching, and box/crosshair/label annotation with built-in 5x7 bitmap font.

use crate::cli::{Args, print_json};
use crate::json::Value;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage, imageops};
use std::path::Path;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "info" => cmd_info(args),
        "resize" => cmd_resize(args),
        "crop" => cmd_crop(args),
        "diff" => cmd_diff(args),
        "blank" => cmd_blank(args),
        "grid" => cmd_grid(args),
        "annotate" => cmd_annotate(args),
        "raster" => cmd_raster(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun img <subcommand>
  info <img...>                Dimensions, aspect ratio, luma, variance, and file size
  resize <in> -o <out>         Downscale/convert (--max 1280 or --width W --height H; converts format by extension)
  crop <in> -o <out>           Crop region (--box x,y,w,h)
  diff <a> <b> [--out diff.png] Pixel diff score, changed %, bounding box, and optional diff heatmap
  blank <img...>               Detect blank, solid-color, black, or white screens
  grid <img...> -o <out.png>   Stitch before/after strips or labeled contact sheets (--cols N)
  annotate <in> -o <out.png>   Draw bounding boxes (--box x,y,w,h:label) or crosshairs (--point x,y)
  raster <svg|icns> -o out.png Rasterize SVG or app icon into a PNG for visual verification (--size 512)"
            );
            Ok(())
        }
        other => Err(format!("unknown img subcommand '{other}' (try 'dakun img help')")),
    }
}

fn load_img(path: &str) -> Result<DynamicImage, String> {
    image::open(path).map_err(|e| format!("failed opening image '{path}': {e}"))
}

fn save_img(img: &DynamicImage, out_path: &str) -> Result<(), String> {
    let ext = Path::new(out_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let fmt = match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::WebP,
        _ => ImageFormat::Png,
    };
    match fmt {
        ImageFormat::Jpeg => img
            .to_rgb8()
            .save_with_format(out_path, fmt)
            .map_err(|e| format!("failed saving '{out_path}': {e}")),
        _ => img
            .save_with_format(out_path, fmt)
            .map_err(|e| format!("failed saving '{out_path}': {e}")),
    }
}

fn image_stats(rgba: &RgbaImage) -> (f64, f64, [u8; 3], bool) {
    let total = (rgba.width() as usize) * (rgba.height() as usize);
    if total == 0 {
        return (0.0, 0.0, [0, 0, 0], true);
    }
    let step = (total / 50_000).max(1);
    let mut sum_luma = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut sum_rgb = [0u64; 3];
    let mut sampled = 0u64;
    let mut has_alpha = false;

    for (idx, px) in rgba.pixels().enumerate() {
        if idx % step != 0 {
            continue;
        }
        let [r, g, b, a] = px.0;
        if a < 255 {
            has_alpha = true;
        }
        let luma = 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64;
        sum_luma += luma;
        sum_sq += luma * luma;
        sum_rgb[0] += r as u64;
        sum_rgb[1] += g as u64;
        sum_rgb[2] += b as u64;
        sampled += 1;
    }
    let n = sampled.max(1) as f64;
    let mean = sum_luma / n;
    let var = (sum_sq / n - mean * mean).max(0.0);
    let avg = [
        (sum_rgb[0] / sampled.max(1)) as u8,
        (sum_rgb[1] / sampled.max(1)) as u8,
        (sum_rgb[2] / sampled.max(1)) as u8,
    ];
    (mean, var.sqrt(), avg, has_alpha)
}

fn cmd_info(args: &Args) -> Result<(), String> {
    if args.positionals.is_empty() {
        return Err("usage: dakun img info <image...>".to_string());
    }
    let mut results = Vec::new();
    for p in &args.positionals {
        let img = load_img(p)?;
        let (w, h) = img.dimensions();
        let rgba = img.to_rgba8();
        let (luma, stddev, avg, has_alpha) = image_stats(&rgba);
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        results.push(Value::obj(vec![
            ("path", Value::str_val(p)),
            ("width", Value::uint(w as u64)),
            ("height", Value::uint(h as u64)),
            ("aspect_ratio", Value::num(((w as f64 / h.max(1) as f64) * 1000.0).round() / 1000.0)),
            ("size_bytes", Value::uint(size)),
            ("has_alpha", Value::Bool(has_alpha)),
            ("mean_luma", Value::num((luma * 100.0).round() / 100.0)),
            ("luma_stddev", Value::num((stddev * 100.0).round() / 100.0)),
            (
                "avg_hex",
                Value::str_val(format!("#{:02x}{:02x}{:02x}", avg[0], avg[1], avg[2])),
            ),
        ]));
    }
    let out = if results.len() == 1 {
        results.pop().unwrap()
    } else {
        Value::Array(results)
    };
    print_json(&out, !args.has("minify"));
    Ok(())
}

fn cmd_resize(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <path>".to_string())?;
    let img = load_img(inp)?;
    let (w, h) = img.dimensions();

    let (nw, nh) = if let Some(max_dim) = args.opt("max") {
        let m: u32 = max_dim
            .parse()
            .map_err(|_| format!("invalid --max value: {max_dim}"))?;
        if w <= m && h <= m {
            (w, h)
        } else if w >= h {
            (m, ((h as f64 * m as f64) / w as f64).round().max(1.0) as u32)
        } else {
            (((w as f64 * m as f64) / h as f64).round().max(1.0) as u32, m)
        }
    } else {
        let rw = args.opt_u32("width", 0)?;
        let rh = args.opt_u32("height", 0)?;
        match (rw, rh) {
            (0, 0) => (w, h), // Pure format conversion when no dimensions given
            (tw, 0) => (tw, ((h as f64 * tw as f64) / w.max(1) as f64).round().max(1.0) as u32),
            (0, th) => (((w as f64 * th as f64) / h.max(1) as f64).round().max(1.0) as u32, th),
            (tw, th) => (tw, th),
        }
    };

    let resized = if (nw, nh) == (w, h) {
        img
    } else {
        img.resize_exact(nw, nh, imageops::FilterType::Triangle)
    };
    save_img(&resized, out_path)?;
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("in", Value::str_val(inp)),
            ("out", Value::str_val(out_path)),
            ("old_dims", Value::Array(vec![Value::uint(w as u64), Value::uint(h as u64)])),
            ("new_dims", Value::Array(vec![Value::uint(nw as u64), Value::uint(nh as u64)])),
            ("size_bytes", Value::uint(size)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_crop(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <path>".to_string())?;
    let box_str = args
        .opt("box")
        .or_else(|| args.pos(1))
        .ok_or_else(|| "missing --box x,y,w,h".to_string())?;
    let (x, y, cw, ch) = parse_box4(box_str)?;
    let img = load_img(inp)?;
    let (iw, ih) = img.dimensions();
    let x = x.min(iw.saturating_sub(1));
    let y = y.min(ih.saturating_sub(1));
    let cw = cw.min(iw - x).max(1);
    let ch = ch.min(ih - y).max(1);
    let cropped = img.crop_imm(x, y, cw, ch);
    save_img(&cropped, out_path)?;
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("box", Value::Array(vec![Value::uint(x as u64), Value::uint(y as u64), Value::uint(cw as u64), Value::uint(ch as u64)])),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_diff(args: &Args) -> Result<(), String> {
    let pa = args.req_pos(0, "image_a")?;
    let pb = args.req_pos(1, "image_b")?;
    let threshold = args.opt_u32("threshold", 10)? as i32;

    let ia = load_img(pa)?.to_rgba8();
    let ib_raw = load_img(pb)?;
    let (w, h) = ia.dimensions();
    let ib = if ib_raw.dimensions() != (w, h) {
        ib_raw.resize_exact(w, h, imageops::FilterType::Triangle).to_rgba8()
    } else {
        ib_raw.to_rgba8()
    };

    let mut diff_img = args.opt("out").map(|_| RgbaImage::new(w, h));
    let mut changed_pixels = 0u64;
    let mut sum_abs = 0u64;
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..h {
        for x in 0..w {
            let a = ia.get_pixel(x, y).0;
            let b = ib.get_pixel(x, y).0;
            let dr = (a[0] as i32 - b[0] as i32).abs();
            let dg = (a[1] as i32 - b[1] as i32).abs();
            let db = (a[2] as i32 - b[2] as i32).abs();
            let max_c = dr.max(dg).max(db);
            sum_abs += (dr + dg + db) as u64;
            if max_c > threshold {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                if let Some(ref mut d) = diff_img {
                    d.put_pixel(x, y, Rgba([255, 48, 64, 255]));
                }
            } else if let Some(ref mut d) = diff_img {
                // Dim unchanged background
                d.put_pixel(x, y, Rgba([a[0] / 3, a[1] / 3, a[2] / 3, 255]));
            }
        }
    }

    if let (Some(out_path), Some(d)) = (args.opt("out"), diff_img) {
        save_img(&DynamicImage::ImageRgba8(d), out_path)?;
    }

    let total = (w as u64 * h as u64).max(1);
    let pct = (changed_pixels as f64 / total as f64) * 100.0;
    let mae = sum_abs as f64 / (total as f64 * 3.0);
    let bbox = if changed_pixels > 0 {
        Value::Array(vec![
            Value::uint(min_x as u64),
            Value::uint(min_y as u64),
            Value::uint((max_x - min_x + 1) as u64),
            Value::uint((max_y - min_y + 1) as u64),
        ])
    } else {
        Value::Null
    };

    print_json(
        &Value::obj(vec![
            ("identical", Value::Bool(changed_pixels == 0)),
            ("same_dimensions", Value::Bool(ib_raw.dimensions() == (w, h))),
            ("changed_pixels", Value::uint(changed_pixels)),
            ("total_pixels", Value::uint(total)),
            ("changed_percent", Value::num((pct * 1000.0).round() / 1000.0)),
            ("mean_abs_error", Value::num((mae * 1000.0).round() / 1000.0)),
            ("diff_bbox", bbox),
            ("diff_image", args.opt("out").map(Value::str_val).unwrap_or(Value::Null)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_blank(args: &Args) -> Result<(), String> {
    if args.positionals.is_empty() {
        return Err("usage: dakun img blank <image...>".to_string());
    }
    let std_thresh = args.opt_f64("threshold", 4.0)?;
    let mut rows = Vec::new();
    for p in &args.positionals {
        let rgba = load_img(p)?.to_rgba8();
        let (luma, stddev, avg, _) = image_stats(&rgba);
        let is_solid = stddev <= std_thresh;
        let classification = if !is_solid {
            "content"
        } else if luma < 16.0 {
            "black"
        } else if luma > 240.0 {
            "white"
        } else {
            "solid_color"
        };
        rows.push(Value::obj(vec![
            ("path", Value::str_val(p)),
            ("is_blank", Value::Bool(is_solid)),
            ("classification", Value::str_val(classification)),
            ("mean_luma", Value::num((luma * 100.0).round() / 100.0)),
            ("luma_stddev", Value::num((stddev * 100.0).round() / 100.0)),
            ("avg_hex", Value::str_val(format!("#{:02x}{:02x}{:02x}", avg[0], avg[1], avg[2]))),
        ]));
    }
    let out = if rows.len() == 1 {
        rows.pop().unwrap()
    } else {
        Value::Array(rows)
    };
    print_json(&out, !args.has("minify"));
    Ok(())
}

fn cmd_grid(args: &Args) -> Result<(), String> {
    let out_path = args.opt("out").ok_or_else(|| "missing --out <grid.png>".to_string())?;
    if args.positionals.is_empty() {
        return Err("provide at least one input image".to_string());
    }
    let cols = args.opt_u32("cols", 0)?;
    let tile_w = args.opt_u32("width", 480)?;
    let paths: Vec<String> = args.positionals.clone();
    let labels: Vec<String> = paths
        .iter()
        .map(|p| {
            Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(p)
                .to_string()
        })
        .collect();
    let (gw, gh) = make_grid(&paths, &labels, cols, tile_w, out_path)?;
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("out", Value::str_val(out_path)),
            ("tiles", Value::uint(paths.len() as u64)),
            ("width", Value::uint(gw as u64)),
            ("height", Value::uint(gh as u64)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

pub fn make_grid(
    paths: &[String],
    labels: &[String],
    cols_opt: u32,
    tile_w: u32,
    out_path: &str,
) -> Result<(u32, u32), String> {
    let mut loaded: Vec<(RgbaImage, String)> = Vec::new();
    let mut max_tile_h = 1u32;

    for (idx, p) in paths.iter().enumerate() {
        let img = load_img(p)?;
        let (w, h) = img.dimensions();
        let nh = ((h as f64 * tile_w as f64) / w.max(1) as f64).round().max(1.0) as u32;
        let scaled = img
            .resize_exact(tile_w, nh, imageops::FilterType::Triangle)
            .to_rgba8();
        max_tile_h = max_tile_h.max(nh);
        let lbl = labels.get(idx).cloned().unwrap_or_else(|| format!("#{}", idx + 1));
        loaded.push((scaled, lbl));
    }

    let n = loaded.len() as u32;
    let cols = if cols_opt > 0 {
        cols_opt.min(n).max(1)
    } else if n <= 3 {
        n
    } else {
        (n as f64).sqrt().ceil() as u32
    };
    let rows = n.div_ceil(cols);
    let pad = 10u32;
    let label_h = 20u32;
    let cell_w = tile_w + pad;
    let cell_h = max_tile_h + label_h + pad;
    let canvas_w = cols * cell_w + pad;
    let canvas_h = rows * cell_h + pad;

    let mut canvas = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([18, 20, 24, 255]));
    for (idx, (tile, lbl)) in loaded.iter().enumerate() {
        let r = (idx as u32) / cols;
        let c = (idx as u32) % cols;
        let ox = pad + c * cell_w;
        let oy = pad + r * cell_h;
        // Draw header strip
        fill_rect(&mut canvas, ox, oy, tile_w, label_h, Rgba([32, 36, 44, 255]));
        draw_text(&mut canvas, ox + 6, oy + 6, lbl, Rgba([235, 240, 248, 255]), 1);
        // Blit tile
        imageops::overlay(&mut canvas, tile, ox as i64, (oy + label_h) as i64);
    }

    save_img(&DynamicImage::ImageRgba8(canvas), out_path)?;
    Ok((canvas_w, canvas_h))
}

fn cmd_annotate(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <path>".to_string())?;
    let mut rgba = load_img(inp)?.to_rgba8();
    let color = Rgba([255, 64, 64, 255]);

    if let Some(boxes) = args.opt("box") {
        for spec in boxes.split(';') {
            let (coords, label) = spec.split_once(':').unwrap_or((spec, ""));
            let (x, y, w, h) = parse_box4(coords)?;
            draw_rect_outline(&mut rgba, x, y, w, h, 3, color);
            if !label.is_empty() {
                let lw = (label.len() as u32 * 6 + 8).min(rgba.width().saturating_sub(x));
                let ly = y.saturating_sub(14);
                fill_rect(&mut rgba, x, ly, lw, 14, color);
                draw_text(&mut rgba, x + 4, ly + 3, label, Rgba([255, 255, 255, 255]), 1);
            }
        }
    }
    if let Some(pts) = args.opt("point") {
        for spec in pts.split(';') {
            let parts: Vec<&str> = spec.split(',').collect();
            if parts.len() >= 2 {
                let px: u32 = parts[0].trim().parse().map_err(|_| "invalid point x")?;
                let py: u32 = parts[1].trim().parse().map_err(|_| "invalid point y")?;
                fill_rect(&mut rgba, px.saturating_sub(12), py.saturating_sub(1), 25, 3, color);
                fill_rect(&mut rgba, px.saturating_sub(1), py.saturating_sub(12), 3, 25, color);
            }
        }
    }

    save_img(&DynamicImage::ImageRgba8(rgba), out_path)?;
    print_json(
        &Value::obj(vec![("ok", Value::Bool(true)), ("out", Value::str_val(out_path))]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_raster(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "svg_or_icon")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <out.png>".to_string())?;
    let size_px = args.opt_u32("size", 512)?;
    let size_s = size_px.to_string();

    // 1. Prefer resvg or rsvg-convert if available on PATH / cache
    if let Some(resvg) = crate::envmgr::resolve_tool("resvg") {
        let (code, _, err) = crate::cli::run_cmd_capture(&resvg, &["-w", &size_s, inp, out_path])?;
        if code == 0 {
            return finish_raster(inp, out_path, "resvg", args);
        }
        return Err(format!("resvg failed: {}", err.trim()));
    }
    if let Some(rsvg) = crate::envmgr::resolve_tool("rsvg-convert") {
        let (code, _, err) = crate::cli::run_cmd_capture(&rsvg, &["-w", &size_s, "-o", out_path, inp])?;
        if code == 0 {
            return finish_raster(inp, out_path, "rsvg-convert", args);
        }
        return Err(format!("rsvg-convert failed: {}", err.trim()));
    }

    // 2. macOS native zero-install fallback: sips for .icns/.pdf or qlmanage for .svg
    #[cfg(target_os = "macos")]
    {
        if inp.ends_with(".icns") || inp.ends_with(".pdf") {
            let (code, _, err) = crate::cli::run_cmd_capture(
                "sips",
                &["-s", "format", "png", "-Z", &size_s, inp, "--out", out_path],
            )?;
            if code == 0 {
                return finish_raster(inp, out_path, "sips", args);
            }
            return Err(format!("sips raster failed: {}", err.trim()));
        }
        let tmp_dir = std::env::temp_dir().join(format!("dakun_ql_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let tmp_s = tmp_dir.to_string_lossy().into_owned();
        let (code, _, err) = crate::cli::run_cmd_capture(
            "qlmanage",
            &["-t", "-s", &size_s, "-o", &tmp_s, inp],
        )?;
        let fname = Path::new(inp)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("input");
        let generated = tmp_dir.join(format!("{fname}.png"));
        if code == 0 && generated.exists() {
            std::fs::copy(&generated, out_path)
                .map_err(|e| format!("failed copying rasterized PNG: {e}"))?;
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return finish_raster(inp, out_path, "qlmanage", args);
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!("qlmanage raster failed: {}", err.trim()));
    }

    #[cfg(not(target_os = "macos"))]
    Err("SVG rasterization requires resvg or rsvg-convert on PATH".to_string())
}

fn finish_raster(inp: &str, out_path: &str, backend: &str, args: &Args) -> Result<(), String> {
    let bytes = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    let dims = load_img(out_path).map(|i| i.dimensions()).unwrap_or((0, 0));
    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("in", Value::str_val(inp)),
            ("out", Value::str_val(out_path)),
            ("backend", Value::str_val(backend)),
            ("width", Value::uint(dims.0 as u64)),
            ("height", Value::uint(dims.1 as u64)),
            ("size_bytes", Value::uint(bytes)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn parse_box4(s: &str) -> Result<(u32, u32, u32, u32), String> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 4 {
        return Err(format!("expected x,y,w,h box, got '{s}'"));
    }
    let p = |i: usize| -> Result<u32, String> {
        parts[i]
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("invalid box coordinate '{}'", parts[i]))
    };
    Ok((p(0)?, p(1)?, p(2)?, p(3)?))
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, color: Rgba<u8>) {
    let max_x = (x.saturating_add(w)).min(img.width());
    let max_y = (y.saturating_add(h)).min(img.height());
    for py in y..max_y {
        for px in x..max_x {
            img.put_pixel(px, py, color);
        }
    }
}

fn draw_rect_outline(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, t: u32, color: Rgba<u8>) {
    fill_rect(img, x, y, w, t, color);
    fill_rect(img, x, y.saturating_add(h).saturating_sub(t), w, t, color);
    fill_rect(img, x, y, t, h, color);
    fill_rect(img, x.saturating_add(w).saturating_sub(t), y, t, h, color);
}

/// Ultra-compact 5x7 ASCII bitmap font renderer (zero font file dependencies!).
fn draw_text(img: &mut RgbaImage, mut x: u32, y: u32, text: &str, color: Rgba<u8>, scale: u32) {
    for ch in text.chars() {
        let glyph = glyph_5x7(ch.to_ascii_uppercase());
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if (bits >> (4 - col)) & 1 == 1 {
                    fill_rect(
                        img,
                        x + col * scale,
                        y + row as u32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        x += 6 * scale;
        if x + 6 * scale >= img.width() {
            break;
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        _ => [0x00; 7],
    }
}
