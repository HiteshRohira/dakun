//! Domain 1: Visual QA & Image Toolkit built for AI agents.
//! Fast native PNG/JPEG/WebP/BMP/GIF/ICO ops: info, resize, convert, crop, diff, blank-check,
//! contact-sheet grid stitching, and box/crosshair/label annotation with built-in 5x7 bitmap font.

use crate::cli::{Args, print_json};
use crate::json::Value;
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
            crate::cli::print_help(
                "dakun img <subcommand>
  info <img...>                Dimensions, aspect ratio, luma, variance, and file size
  resize <in> -o <out>         Downscale/convert (--max 1280 or --width W --height H; converts format by extension)
  crop <in> -o <out>           Crop region (--box x,y,w,h)
  diff <a> <b> [--out diff.png] Pixel diff score, changed %, bounding box, and optional diff heatmap
  blank <img...>               Detect blank, solid-color, black, or white screens
  grid <img...> -o <out.png>   Stitch before/after strips or labeled contact sheets (--cols N)
  annotate <in> -o <out.png>   Draw bounding boxes (--box x,y,w,h:label) or crosshairs (--point x,y)
  raster <svg|icns> -o out.png Rasterize SVG or app icon into a PNG for visual verification (--size 512)",
            );
            Ok(())
        }
        other => Err(format!("unknown img subcommand '{other}' (try 'dakun img help')")),
    }
}

// --- Lean RGBA8 Image Representation ---

struct RgbaImg {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl RgbaImg {
    fn new(w: u32, h: u32, fill: [u8; 4]) -> Self {
        let count = w as usize * h as usize;
        let mut data = Vec::with_capacity(count * 4);
        if fill == [0, 0, 0, 0] {
            data.resize(count * 4, 0);
        } else {
            for _ in 0..count {
                data.extend_from_slice(&fill);
            }
        }
        Self { w, h, data }
    }

    #[inline]
    fn put_pixel(&mut self, x: u32, y: u32, px: [u8; 4]) {
        if x < self.w && y < self.h {
            let idx = (y as usize * self.w as usize + x as usize) * 4;
            self.data[idx..idx + 4].copy_from_slice(&px);
        }
    }

    fn crop(&self, x: u32, y: u32, cw: u32, ch: u32) -> Self {
        let mut out = vec![0u8; cw as usize * ch as usize * 4];
        let src_stride = self.w as usize * 4;
        let dst_stride = cw as usize * 4;
        for row in 0..ch as usize {
            let s_off = (y as usize + row) * src_stride + x as usize * 4;
            let d_off = row * dst_stride;
            out[d_off..d_off + dst_stride].copy_from_slice(&self.data[s_off..s_off + dst_stride]);
        }
        Self { w: cw, h: ch, data: out }
    }

    fn resize_bilinear(&self, nw: u32, nh: u32) -> Self {
        if (nw, nh) == (self.w, self.h) {
            return Self {
                w: self.w,
                h: self.h,
                data: self.data.clone(),
            };
        }
        let mut out = vec![0u8; nw as usize * nh as usize * 4];
        let sw = self.w as usize;
        let sh = self.h as usize;
        let x_ratio = self.w as f64 / nw.max(1) as f64;
        let y_ratio = self.h as f64 / nh.max(1) as f64;

        for dy in 0..nh as usize {
            let sy = ((dy as f64 + 0.5) * y_ratio - 0.5).clamp(0.0, (sh.saturating_sub(1)) as f64);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(sh.saturating_sub(1));
            let fy = sy - y0 as f64;
            let row0 = y0 * sw * 4;
            let row1 = y1 * sw * 4;
            let dst_row = dy * nw as usize * 4;

            for dx in 0..nw as usize {
                let sx = ((dx as f64 + 0.5) * x_ratio - 0.5).clamp(0.0, (sw.saturating_sub(1)) as f64);
                let x0 = sx.floor() as usize;
                let x1 = (x0 + 1).min(sw.saturating_sub(1));
                let fx = sx - x0 as f64;

                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;

                let i00 = row0 + x0 * 4;
                let i10 = row0 + x1 * 4;
                let i01 = row1 + x0 * 4;
                let i11 = row1 + x1 * 4;
                let di = dst_row + dx * 4;

                for c in 0..4 {
                    let v = self.data[i00 + c] as f64 * w00
                        + self.data[i10 + c] as f64 * w10
                        + self.data[i01 + c] as f64 * w01
                        + self.data[i11 + c] as f64 * w11;
                    out[di + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Self { w: nw, h: nh, data: out }
    }

    fn overlay(&mut self, tile: &RgbaImg, ox: u32, oy: u32) {
        let max_y = (oy + tile.h).min(self.h);
        let max_x = (ox + tile.w).min(self.w);
        if ox >= max_x || oy >= max_y {
            return;
        }
        let copy_w = (max_x - ox) as usize;
        for y in 0..(max_y - oy) as usize {
            let s_row = y * tile.w as usize * 4;
            let d_row = (oy as usize + y) * self.w as usize * 4 + ox as usize * 4;
            for x in 0..copy_w {
                let si = s_row + x * 4;
                let di = d_row + x * 4;
                let sa = tile.data[si + 3] as u32;
                if sa == 255 {
                    self.data[di..di + 4].copy_from_slice(&tile.data[si..si + 4]);
                } else if sa > 0 {
                    let inv = 255 - sa;
                    self.data[di] = ((tile.data[si] as u32 * sa + self.data[di] as u32 * inv + 127) / 255) as u8;
                    self.data[di + 1] = ((tile.data[si + 1] as u32 * sa + self.data[di + 1] as u32 * inv + 127) / 255) as u8;
                    self.data[di + 2] = ((tile.data[si + 2] as u32 * sa + self.data[di + 2] as u32 * inv + 127) / 255) as u8;
                    self.data[di + 3] = (sa + (self.data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
        }
    }
}

// --- Codec Backend: Fast Pure-Rust PNG + Lossless WebP + macOS Lazy ImageIO ---

#[cfg(target_os = "macos")]
fn load_img(path: &str) -> Result<RgbaImg, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("failed opening image '{path}': {e}"))?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if let Ok(img) = decode_png_fast(&bytes) {
            return Ok(img);
        }
    }
    let (w, h, data) = crate::dylib::imageio_decode(&bytes)
        .map_err(|e| format!("failed opening image '{path}': {e}"))?;
    Ok(RgbaImg { w, h, data })
}

#[cfg(target_os = "macos")]
fn save_img(img: &RgbaImg, out_path: &str) -> Result<(), String> {
    let ext = Path::new(out_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let encoded = match ext.as_str() {
        "jpg" | "jpeg" => crate::dylib::imageio_encode(img.w, img.h, &img.data, "public.jpeg", true)?,
        "webp" => encode_webp_lossless(img.w, img.h, &img.data),
        "gif" => crate::dylib::imageio_encode(img.w, img.h, &img.data, "com.compuserve.gif", false)?,
        "bmp" => crate::dylib::imageio_encode(img.w, img.h, &img.data, "com.microsoft.bmp", true)?,
        "tif" | "tiff" => crate::dylib::imageio_encode(img.w, img.h, &img.data, "public.tiff", false)?,
        _ => encode_png_fast(img.w, img.h, &img.data)?,
    };
    std::fs::write(out_path, &encoded).map_err(|e| format!("failed saving '{out_path}': {e}"))
}

#[cfg(target_os = "windows")]
fn load_img(path: &str) -> Result<RgbaImg, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("failed opening image '{path}': {e}"))?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if let Ok(img) = decode_png_fast(&bytes) {
            return Ok(img);
        }
    }
    match crate::winapi::wic_decode(&bytes) {
        Ok((w, h, data)) => Ok(RgbaImg { w, h, data }),
        Err(wic_err) => {
            // No WebP WIC codec installed: use the shared built-in lossless decoder.
            if let Ok(Some(chunk)) = crate::vp8l::find_vp8l_chunk(&bytes) {
                let (w, h, data) = crate::vp8l::decode_vp8l_chunk(chunk)
                    .map_err(|e| format!("failed opening image '{path}': {e}"))?;
                return Ok(RgbaImg { w, h, data });
            }
            Err(format!("failed opening image '{path}': {wic_err}"))
        }
    }
}

#[cfg(target_os = "windows")]
fn save_img(img: &RgbaImg, out_path: &str) -> Result<(), String> {
    let ext = Path::new(out_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let encoded = match ext.as_str() {
        "jpg" | "jpeg" => crate::winapi::wic_encode(img.w, img.h, &img.data, "jpg")?,
        "webp" => encode_webp_lossless(img.w, img.h, &img.data),
        "gif" => crate::winapi::wic_encode(img.w, img.h, &img.data, "gif")?,
        "bmp" => crate::winapi::wic_encode(img.w, img.h, &img.data, "bmp")?,
        "tif" | "tiff" => crate::winapi::wic_encode(img.w, img.h, &img.data, "tiff")?,
        _ => encode_png_fast(img.w, img.h, &img.data)?,
    };
    std::fs::write(out_path, &encoded).map_err(|e| format!("failed saving '{out_path}': {e}"))
}

#[cfg(target_os = "linux")]
fn load_img(path: &str) -> Result<RgbaImg, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("failed opening image '{path}': {e}"))?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return decode_png_fast(&bytes).map_err(|e| format!("failed opening image '{path}': {e}"));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let (w, h, data) = crate::linux_img::decode_jpeg_baseline(&bytes)
            .map_err(|e| format!("failed opening image '{path}': {e}"))?;
        return Ok(RgbaImg { w, h, data });
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let (w, h, data) = crate::linux_img::decode_webp(&bytes)
            .map_err(|e| format!("failed opening image '{path}': {e}"))?;
        return Ok(RgbaImg { w, h, data });
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let (w, h, data) = crate::linux_img::decode_gif(&bytes)
            .map_err(|e| format!("failed opening image '{path}': {e}"))?;
        return Ok(RgbaImg { w, h, data });
    }
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let (w, h, data) = crate::linux_img::decode_bmp(&bytes)
            .map_err(|e| format!("failed opening image '{path}': {e}"))?;
        return Ok(RgbaImg { w, h, data });
    }
    if bytes.len() >= 8 && (&bytes[0..4] == b"II\x2A\x00" || &bytes[0..4] == b"MM\x00\x2A") {
        let (w, h, data) = crate::linux_img::decode_tiff(&bytes)
            .map_err(|e| format!("failed opening image '{path}': {e}"))?;
        return Ok(RgbaImg { w, h, data });
    }
    Err(format!(
        "failed opening image '{path}': unsupported image format on Linux (supported: PNG, JPEG, WebP, GIF, BMP, TIFF)"
    ))
}

#[cfg(target_os = "linux")]
fn save_img(img: &RgbaImg, out_path: &str) -> Result<(), String> {
    let ext = Path::new(out_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let encoded = match ext.as_str() {
        "jpg" | "jpeg" => crate::linux_img::encode_jpeg_baseline(img.w, img.h, &img.data, 85)?,
        "webp" => encode_webp_lossless(img.w, img.h, &img.data),
        "gif" => crate::linux_img::encode_gif(img.w, img.h, &img.data)?,
        "bmp" => crate::linux_img::encode_bmp(img.w, img.h, &img.data)?,
        "tif" | "tiff" => crate::linux_img::encode_tiff(img.w, img.h, &img.data)?,
        _ => encode_png_fast(img.w, img.h, &img.data)?,
    };
    std::fs::write(out_path, &encoded).map_err(|e| format!("failed saving '{out_path}': {e}"))
}

#[cfg(target_os = "windows")]
pub fn save_rgba_png(w: u32, h: u32, rgba: &[u8], out_path: &str) -> Result<(), String> {
    let encoded = encode_png_fast(w, h, rgba)?;
    std::fs::write(out_path, &encoded).map_err(|e| format!("failed saving '{out_path}': {e}"))
}

#[cfg(target_os = "linux")]
pub fn save_rgba_path(w: u32, h: u32, data: Vec<u8>, out_path: &str) -> Result<(), String> {
    save_img(&RgbaImg { w, h, data }, out_path)
}


#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn load_img(path: &str) -> Result<RgbaImg, String> {
    let img = image::open(path).map_err(|e| format!("failed opening image '{path}': {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(RgbaImg {
        w,
        h,
        data: rgba.into_raw(),
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn save_img(img: &RgbaImg, out_path: &str) -> Result<(), String> {
    use image::{DynamicImage, ImageFormat, RgbaImage};
    let rgba = RgbaImage::from_raw(img.w, img.h, img.data.clone())
        .ok_or_else(|| "invalid image buffer".to_string())?;
    let dyn_img = DynamicImage::ImageRgba8(rgba);
    let ext = Path::new(out_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let fmt = match ext.as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::WebP,
        // These encoders are only bundled on macOS (ImageIO). Refuse rather than write PNG bytes under the wrong name.
        "gif" | "bmp" | "tif" | "tiff" => {
            return Err(format!(
                "cannot write .{ext} on this platform; use .png, .jpg or .webp"
            ));
        }
        _ => ImageFormat::Png,
    };
    match fmt {
        ImageFormat::Jpeg => dyn_img
            .to_rgb8()
            .save_with_format(out_path, fmt)
            .map_err(|e| format!("failed saving '{out_path}': {e}")),
        _ => dyn_img
            .save_with_format(out_path, fmt)
            .map_err(|e| format!("failed saving '{out_path}': {e}")),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn img_zlib_inflate(input: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        crate::dylib::zlib_inflate(input, 15)
    }
    #[cfg(target_os = "windows")]
    {
        crate::winapi::zlib_inflate(input)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn img_zlib_deflate(input: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        crate::dylib::zlib_deflate(input, 1, 15)
    }
    #[cfg(target_os = "windows")]
    {
        Ok(crate::winapi::zlib_deflate(input))
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_dylib::zlib_deflate(input, 1, 15)
    }
}

/// Pure-Rust PNG decoder: 1/2/4/8/16-bit, all color types, tRNS, and Adam7 interlacing.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn decode_png_fast(bytes: &[u8]) -> Result<RgbaImg, String> {
    const MAX_PNG_BYTES: usize = 512 * 1024 * 1024;
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("not a PNG".to_string());
    }
    let mut pos = 8usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut plte: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let tag = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(len) else {
            return Err("invalid PNG chunk length".to_string());
        };
        if data_end + 4 > bytes.len() {
            break;
        }
        let chunk = &bytes[data_start..data_end];
        match tag {
            b"IHDR" if chunk.len() >= 13 => {
                w = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                h = u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                bit_depth = chunk[8];
                color_type = chunk[9];
                interlace = chunk[12];
            }
            b"PLTE" => {
                for rgb in chunk.chunks_exact(3) {
                    plte.push([rgb[0], rgb[1], rgb[2]]);
                }
            }
            b"tRNS" => trns.extend_from_slice(chunk),
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos = data_end + 4;
    }

    if w == 0 || h == 0 {
        return Err("invalid PNG dimensions".to_string());
    }
    if interlace > 1 {
        return Err(format!("unsupported PNG interlace method {interlace}"));
    }
    let channels: usize = match (color_type, bit_depth) {
        (0, 1 | 2 | 4 | 8 | 16) => 1,
        (2, 8 | 16) => 3,
        (3, 1 | 2 | 4 | 8) => 1,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return Err(format!("unsupported PNG color_type={color_type} bit_depth={bit_depth}")),
    };
    let rgba_bytes = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .filter(|&n| n <= MAX_PNG_BYTES)
        .ok_or_else(|| format!("PNG dimensions {w}x{h} exceed 512 MiB allocation limit"))?;

    let bits_per_pixel = channels * bit_depth as usize;
    let filter_bpp = bits_per_pixel.div_ceil(8).max(1);
    let wu = w as usize;
    let hu = h as usize;

    let passes: &[(usize, usize, usize, usize)] = if interlace == 0 {
        &[(0, 0, 1, 1)]
    } else {
        &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
    };

    // Pre-calculate exact uncompressed IDAT byte count to guard against decompression bombs.
    let mut expected_raw = 0usize;
    for &(x0, y0, dx, dy) in passes {
        if x0 >= wu || y0 >= hu {
            continue;
        }
        let pw = (wu - x0).div_ceil(dx);
        let ph = (hu - y0).div_ceil(dy);
        let row_bytes = pw
            .checked_mul(bits_per_pixel)
            .map(|b| b.div_ceil(8))
            .ok_or_else(|| "PNG row size overflow".to_string())?;
        let pass_bytes = ph
            .checked_mul(row_bytes + 1)
            .ok_or_else(|| "PNG pass size overflow".to_string())?;
        expected_raw = expected_raw
            .checked_add(pass_bytes)
            .filter(|&n| n <= MAX_PNG_BYTES)
            .ok_or_else(|| "PNG raw image size exceeds 512 MiB limit".to_string())?;
    }

    #[cfg(target_os = "linux")]
    let raw = crate::linux_dylib::zlib_inflate_capped(&idat, 15, expected_raw.max(1024))?;
    #[cfg(not(target_os = "linux"))]
    let raw = img_zlib_inflate(&idat)?;
    if raw.len() < expected_raw {
        return Err("truncated PNG IDAT".to_string());
    }

    let trns_gray: Option<u16> = if color_type == 0 && trns.len() >= 2 {
        Some(u16::from_be_bytes([trns[0], trns[1]]))
    } else {
        None
    };
    let trns_rgb: Option<[u16; 3]> = if color_type == 2 && trns.len() >= 6 {
        Some([
            u16::from_be_bytes([trns[0], trns[1]]),
            u16::from_be_bytes([trns[2], trns[3]]),
            u16::from_be_bytes([trns[4], trns[5]]),
        ])
    } else {
        None
    };

    let mut rgba = vec![0u8; rgba_bytes];
    let mut raw_off = 0usize;

    for &(x0, y0, dx, dy) in passes {
        if x0 >= wu || y0 >= hu {
            continue;
        }
        let pw = (wu - x0).div_ceil(dx);
        let ph = (hu - y0).div_ceil(dy);
        let row_bytes = (pw * bits_per_pixel).div_ceil(8);
        let mut prev = vec![0u8; row_bytes];
        let mut cur = vec![0u8; row_bytes];

        for py in 0..ph {
            let filter = raw[raw_off];
            let src = &raw[raw_off + 1..raw_off + 1 + row_bytes];
            raw_off += 1 + row_bytes;
            match filter {
                0 => cur.copy_from_slice(src),
                1 => {
                    for i in 0..row_bytes {
                        let a = if i >= filter_bpp { cur[i - filter_bpp] } else { 0 };
                        cur[i] = src[i].wrapping_add(a);
                    }
                }
                2 => {
                    for i in 0..row_bytes {
                        cur[i] = src[i].wrapping_add(prev[i]);
                    }
                }
                3 => {
                    for i in 0..row_bytes {
                        let a = if i >= filter_bpp { cur[i - filter_bpp] as u16 } else { 0 };
                        let b = prev[i] as u16;
                        cur[i] = src[i].wrapping_add(((a + b) >> 1) as u8);
                    }
                }
                4 => {
                    for i in 0..row_bytes {
                        let a = if i >= filter_bpp { cur[i - filter_bpp] } else { 0 };
                        let b = prev[i];
                        let c = if i >= filter_bpp { prev[i - filter_bpp] } else { 0 };
                        cur[i] = src[i].wrapping_add(paeth(a, b, c));
                    }
                }
                _ => return Err("invalid PNG filter".to_string()),
            }

            let dst_y = y0 + py * dy;
            if interlace == 0 && bit_depth == 8 && color_type == 6 {
                let dst_row = dst_y * wu * 4;
                rgba[dst_row..dst_row + row_bytes].copy_from_slice(&cur);
            } else {
                let row_base = dst_y * wu;
                for px in 0..pw {
                    let d = (row_base + x0 + px * dx) * 4;
                    let [r, g, b, a] = match (color_type, bit_depth) {
                        (6, 8) => [cur[px * 4], cur[px * 4 + 1], cur[px * 4 + 2], cur[px * 4 + 3]],
                        (6, 16) => [cur[px * 8], cur[px * 8 + 2], cur[px * 8 + 4], cur[px * 8 + 6]],
                        (2, 8) => {
                            let s = px * 3;
                            let (rv, gv, bv) = (cur[s], cur[s + 1], cur[s + 2]);
                            let a = if trns_rgb == Some([rv as u16, gv as u16, bv as u16]) { 0 } else { 255 };
                            [rv, gv, bv, a]
                        }
                        (2, 16) => {
                            let s = px * 6;
                            let r16 = u16::from_be_bytes([cur[s], cur[s + 1]]);
                            let g16 = u16::from_be_bytes([cur[s + 2], cur[s + 3]]);
                            let b16 = u16::from_be_bytes([cur[s + 4], cur[s + 5]]);
                            let a = if trns_rgb == Some([r16, g16, b16]) { 0 } else { 255 };
                            [cur[s], cur[s + 2], cur[s + 4], a]
                        }
                        (4, 8) => {
                            let g = cur[px * 2];
                            [g, g, g, cur[px * 2 + 1]]
                        }
                        (4, 16) => {
                            let g = cur[px * 4];
                            [g, g, g, cur[px * 4 + 2]]
                        }
                        (0, 8) => {
                            let g = cur[px];
                            let a = if trns_gray == Some(g as u16) { 0 } else { 255 };
                            [g, g, g, a]
                        }
                        (0, 16) => {
                            let g16 = u16::from_be_bytes([cur[px * 2], cur[px * 2 + 1]]);
                            let g = cur[px * 2];
                            let a = if trns_gray == Some(g16) { 0 } else { 255 };
                            [g, g, g, a]
                        }
                        (0, bd) => {
                            // 1, 2, or 4-bit grayscale
                            let bit_pos = px * bd as usize;
                            let shift = 8 - bd as usize - (bit_pos & 7);
                            let raw_v = (cur[bit_pos >> 3] >> shift) & ((1u8 << bd) - 1);
                            let g = match bd {
                                1 => raw_v * 255,
                                2 => raw_v * 85,
                                _ => raw_v * 17,
                            };
                            let a = if trns_gray == Some(raw_v as u16) { 0 } else { 255 };
                            [g, g, g, a]
                        }
                        (3, bd) => {
                            let idx = if bd == 8 {
                                cur[px] as usize
                            } else {
                                let bit_pos = px * bd as usize;
                                let shift = 8 - bd as usize - (bit_pos & 7);
                                ((cur[bit_pos >> 3] >> shift) & ((1u8 << bd) - 1)) as usize
                            };
                            let [rv, gv, bv] = plte.get(idx).copied().unwrap_or([0, 0, 0]);
                            let a = trns.get(idx).copied().unwrap_or(255);
                            [rv, gv, bv, a]
                        }
                        _ => [0, 0, 0, 255],
                    };
                    rgba[d] = r;
                    rgba[d + 1] = g;
                    rgba[d + 2] = b;
                    rgba[d + 3] = a;
                }
            }
            std::mem::swap(&mut prev, &mut cur);
        }
    }

    Ok(RgbaImg { w, h, data: rgba })
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
#[inline]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn encode_png_fast(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let row_bytes = w as usize * 4;
    let mut raw = Vec::with_capacity(h as usize * (row_bytes + 1));
    for y in 0..h as usize {
        raw.push(1); // Sub filter compresses screenshots/UI cleanly & fast
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            raw.push(row[i].wrapping_sub(left));
        }
    }
    let compressed = img_zlib_deflate(&raw)?;

    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &compressed);
    push_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = crate::crypto::crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Compact pure-Rust lossless WebP (RIFF + VP8L) encoder with zero dependencies.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn encode_webp_lossless(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    struct BitWriter {
        buf: Vec<u8>,
        acc: u64,
        bits: u32,
    }
    impl BitWriter {
        fn put(&mut self, val: u64, n: u32) {
            self.acc |= (val & ((1u64 << n) - 1)) << self.bits;
            self.bits += n;
            while self.bits >= 8 {
                self.buf.push((self.acc & 0xFF) as u8);
                self.acc >>= 8;
                self.bits -= 8;
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.bits > 0 {
                self.buf.push((self.acc & 0xFF) as u8);
            }
            self.buf
        }
    }

    let mut bw = BitWriter {
        buf: Vec::with_capacity(rgba.len() + 256),
        acc: 0,
        bits: 0,
    };
    bw.put(0x2F, 8); // VP8L signature
    bw.put((w.saturating_sub(1)) as u64, 14);
    bw.put((h.saturating_sub(1)) as u64, 14);
    bw.put(1, 1); // alpha_is_used
    bw.put(0, 3); // version 0
    bw.put(0, 1); // no transforms
    bw.put(0, 1); // no color cache
    bw.put(0, 1); // no meta huffman

    // Write uniform 8-bit Huffman prefix code for 256 literal symbols (total alphabet_size >= 256).
    // VP8L code-length order: [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, ...]; idx 2 = sym 0, idx 11 = sym 8.
    // Assign code-length-code lengths: sym 0 -> 1 bit (code 0), sym 8 -> 1 bit (code 1).
    let write_uniform_256 = |bw: &mut BitWriter, alpha_size: usize| {
        bw.put(0, 1); // normal Huffman code
        bw.put(8, 4); // num_code_lengths = 4 + 8 = 12 (covers indices 0..=11)
        for idx in 0..12 {
            let cl = if idx == 2 || idx == 11 { 1 } else { 0 };
            bw.put(cl, 3);
        }
        bw.put(0, 1); // use_max_symbol = false
        for sym in 0..alpha_size {
            bw.put(if sym < 256 { 1 } else { 0 }, 1); // sym < 256 -> len 8, else len 0
        }
    };

    write_uniform_256(&mut bw, 280); // Green (256 literals + 24 length codes)
    write_uniform_256(&mut bw, 256); // Red
    write_uniform_256(&mut bw, 256); // Blue
    write_uniform_256(&mut bw, 256); // Alpha
    // Distance table (unused): simple 1-symbol code with symbol 0
    bw.put(1, 1); // simple
    bw.put(0, 1); // num_symbols - 1 = 0
    bw.put(0, 1); // is_first_8bits = 0
    bw.put(0, 1); // sym 0

    // Emit pixels in VP8L G, R, B, A order (MSB-first 8-bit canonical code reversed into LSB-first stream)
    for px in rgba.chunks_exact(4) {
        bw.put(px[1].reverse_bits() as u64, 8);
        bw.put(px[0].reverse_bits() as u64, 8);
        bw.put(px[2].reverse_bits() as u64, 8);
        bw.put(px[3].reverse_bits() as u64, 8);
    }

    let vp8l = bw.finish();
    let pad = vp8l.len() & 1;
    let riff_size = (4 + 8 + vp8l.len() + pad) as u32;
    let mut out = Vec::with_capacity(12 + 8 + vp8l.len() + pad);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(b"VP8L");
    out.extend_from_slice(&(vp8l.len() as u32).to_le_bytes());
    out.extend_from_slice(&vp8l);
    if pad == 1 {
        out.push(0);
    }
    out
}

// --- Image Commands ---

fn image_stats(rgba: &RgbaImg) -> (f64, f64, [u8; 3], bool) {
    let total = (rgba.w as usize) * (rgba.h as usize);
    if total == 0 {
        return (0.0, 0.0, [0, 0, 0], true);
    }
    let step = (total / 50_000).max(1);
    let mut sum_luma = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut sum_rgb = [0u64; 3];
    let mut sampled = 0u64;
    let mut has_alpha = false;

    let mut idx = 0usize;
    while idx < total {
        let o = idx * 4;
        let r = rgba.data[o];
        let g = rgba.data[o + 1];
        let b = rgba.data[o + 2];
        let a = rgba.data[o + 3];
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
        idx += step;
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
        let (w, h) = (img.w, img.h);
        let (luma, stddev, avg, has_alpha) = image_stats(&img);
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
    let (w, h) = (img.w, img.h);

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
            (0, 0) => (w, h),
            (tw, 0) => (tw, ((h as f64 * tw as f64) / w.max(1) as f64).round().max(1.0) as u32),
            (0, th) => (((w as f64 * th as f64) / h.max(1) as f64).round().max(1.0) as u32, th),
            (tw, th) => (tw, th),
        }
    };

    let resized = if (nw, nh) == (w, h) {
        img
    } else {
        img.resize_bilinear(nw, nh)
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
    let (iw, ih) = (img.w, img.h);
    if cw == 0 || ch == 0 {
        return Err(format!("crop box {box_str} has zero width or height"));
    }
    if x >= iw || y >= ih {
        return Err(format!(
            "crop box {box_str} starts outside the {iw}x{ih} image"
        ));
    }
    let (rw, rh) = (cw, ch);
    let cw = cw.min(iw - x);
    let ch = ch.min(ih - y);
    let clipped = cw != rw || ch != rh;
    let cropped = img.crop(x, y, cw, ch);
    save_img(&cropped, out_path)?;
    let bx = |a: u32, b: u32, c: u32, d: u32| {
        Value::Array(vec![Value::uint(a as u64), Value::uint(b as u64), Value::uint(c as u64), Value::uint(d as u64)])
    };
    let mut pairs = vec![
        ("ok", Value::Bool(true)),
        ("out", Value::str_val(out_path)),
        ("box", bx(x, y, cw, ch)),
    ];
    if clipped {
        pairs.push(("clipped", Value::Bool(true)));
        pairs.push(("requested", bx(x, y, rw, rh)));
        pairs.push(("image_size", Value::Array(vec![Value::uint(iw as u64), Value::uint(ih as u64)])));
    }
    print_json(&Value::obj(pairs), !args.has("minify"));
    Ok(())
}

fn cmd_diff(args: &Args) -> Result<(), String> {
    let pa = args.req_pos(0, "image_a")?;
    let pb = args.req_pos(1, "image_b")?;
    let threshold = args.opt_u32("threshold", 10)? as i32;

    let ia = load_img(pa)?;
    let ib_raw = load_img(pb)?;
    let (w, h) = (ia.w, ia.h);
    let same_dims = (ib_raw.w, ib_raw.h) == (w, h);
    let ib = if !same_dims {
        ib_raw.resize_bilinear(w, h)
    } else {
        ib_raw
    };

    let mut diff_img = args.opt("out").map(|_| RgbaImg::new(w, h, [0, 0, 0, 255]));
    let mut changed_pixels = 0u64;
    let mut sum_abs = 0u64;
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..h {
        let row_off = y as usize * w as usize * 4;
        for x in 0..w {
            let o = row_off + x as usize * 4;
            let ar = ia.data[o];
            let ag = ia.data[o + 1];
            let ab = ia.data[o + 2];
            let dr = (ar as i32 - ib.data[o] as i32).abs();
            let dg = (ag as i32 - ib.data[o + 1] as i32).abs();
            let db = (ab as i32 - ib.data[o + 2] as i32).abs();
            let max_c = dr.max(dg).max(db);
            sum_abs += (dr + dg + db) as u64;
            if max_c > threshold {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                if let Some(ref mut d) = diff_img {
                    d.data[o..o + 4].copy_from_slice(&[255, 48, 64, 255]);
                }
            } else if let Some(ref mut d) = diff_img {
                d.data[o..o + 4].copy_from_slice(&[ar / 3, ag / 3, ab / 3, 255]);
            }
        }
    }

    if let (Some(out_path), Some(d)) = (args.opt("out"), diff_img) {
        save_img(&d, out_path)?;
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
            ("same_dimensions", Value::Bool(same_dims)),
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
        let rgba = load_img(p)?;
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
    let mut loaded: Vec<(RgbaImg, String)> = Vec::new();
    let mut max_tile_h = 1u32;

    for (idx, p) in paths.iter().enumerate() {
        let img = load_img(p)?;
        let nh = ((img.h as f64 * tile_w as f64) / img.w.max(1) as f64).round().max(1.0) as u32;
        let scaled = img.resize_bilinear(tile_w, nh);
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

    let mut canvas = RgbaImg::new(canvas_w, canvas_h, [18, 20, 24, 255]);
    for (idx, (tile, lbl)) in loaded.iter().enumerate() {
        let r = (idx as u32) / cols;
        let c = (idx as u32) % cols;
        let ox = pad + c * cell_w;
        let oy = pad + r * cell_h;
        fill_rect(&mut canvas, ox, oy, tile_w, label_h, [32, 36, 44, 255]);
        draw_text(&mut canvas, ox + 6, oy + 6, lbl, [235, 240, 248, 255], 1);
        canvas.overlay(tile, ox, oy + label_h);
    }

    save_img(&canvas, out_path)?;
    Ok((canvas_w, canvas_h))
}

fn cmd_annotate(args: &Args) -> Result<(), String> {
    let inp = args.req_pos(0, "input")?;
    let out_path = args.opt("out").ok_or_else(|| "missing --out <path>".to_string())?;
    let mut rgba = load_img(inp)?;
    let color = [255, 64, 64, 255];

    if let Some(boxes) = args.opt("box") {
        for spec in boxes.split(';') {
            let (coords, label) = spec.split_once(':').unwrap_or((spec, ""));
            let (x, y, w, h) = parse_box4(coords)?;
            draw_rect_outline(&mut rgba, x, y, w, h, 3, color);
            if !label.is_empty() {
                let lw = (label.len() as u32 * 6 + 8).min(rgba.w.saturating_sub(x));
                let ly = y.saturating_sub(14);
                fill_rect(&mut rgba, x, ly, lw, 14, color);
                draw_text(&mut rgba, x + 4, ly + 3, label, [255, 255, 255, 255], 1);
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

    save_img(&rgba, out_path)?;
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
        let tmp_dir = crate::cli::temp_dir().join(format!("dakun_ql_{}", crate::cli::get_pid()));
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
    let dims = load_img(out_path).map(|i| (i.w, i.h)).unwrap_or((0, 0));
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

fn fill_rect(img: &mut RgbaImg, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    let max_x = (x.saturating_add(w)).min(img.w);
    let max_y = (y.saturating_add(h)).min(img.h);
    for py in y..max_y {
        for px in x..max_x {
            img.put_pixel(px, py, color);
        }
    }
}

fn draw_rect_outline(img: &mut RgbaImg, x: u32, y: u32, w: u32, h: u32, t: u32, color: [u8; 4]) {
    fill_rect(img, x, y, w, t, color);
    fill_rect(img, x, y.saturating_add(h).saturating_sub(t), w, t, color);
    fill_rect(img, x, y, t, h, color);
    fill_rect(img, x.saturating_add(w).saturating_sub(t), y, t, h, color);
}

fn draw_text(img: &mut RgbaImg, mut x: u32, y: u32, text: &str, color: [u8; 4], scale: u32) {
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
        if x + 6 * scale >= img.w {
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

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    fn decode_webp_vp8l_simple(b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
        match crate::vp8l::find_vp8l_chunk(b)? {
            Some(chunk) => crate::vp8l::decode_vp8l_chunk(chunk),
            None => Err("no VP8L chunk".to_string()),
        }
    }

    #[test]
    fn webp_vp8l_roundtrip_and_truncation_rejected() {
        let (w, h) = (4u32, 4u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            rgba.extend_from_slice(&[(i * 15) as u8, (i * 7) as u8, (255 - i * 10) as u8, 255]);
        }
        let encoded = encode_webp_lossless(w, h, &rgba);
        let (dw, dh, decoded) = decode_webp_vp8l_simple(&encoded).expect("valid VP8L should decode");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, rgba);

        // Truncating at any point before the end must fail.
        for cut in [0usize, 12, 24, 30, encoded.len() / 2, encoded.len() - 4, encoded.len() - 1] {
            assert!(
                decode_webp_vp8l_simple(&encoded[..cut]).is_err(),
                "truncated WebP at {cut}/{} should fail",
                encoded.len()
            );
        }

        // Also test valid RIFF/VP8L chunk lengths that end mid-bitstream (missing pixel bytes).
        let mut short = encoded[..encoded.len() - 8].to_vec();
        let new_vp8l_len = (short.len() - 20) as u32;
        let new_riff_len = (short.len() - 8) as u32;
        short[4..8].copy_from_slice(&new_riff_len.to_le_bytes());
        short[16..20].copy_from_slice(&new_vp8l_len.to_le_bytes());
        assert!(
            decode_webp_vp8l_simple(&short).is_err(),
            "VP8L chunk with valid header length but missing pixel data must fail"
        );
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod png_tests {
    use super::*;

    fn mk_png(w: u32, h: u32, bd: u8, ct: u8, interlace: u8, plte: Option<&[u8]>, raw: &[u8]) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(data);
            let mut buf = Vec::with_capacity(4 + data.len());
            buf.extend_from_slice(tag);
            buf.extend_from_slice(data);
            out.extend_from_slice(&crate::crypto::crc32(&buf).to_be_bytes());
        }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[bd, ct, 0, 0, interlace]);
        chunk(&mut out, b"IHDR", &ihdr);
        if let Some(p) = plte {
            chunk(&mut out, b"PLTE", p);
        }
        let comp = img_zlib_deflate(raw).unwrap();
        chunk(&mut out, b"IDAT", &comp);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn png_16bit_subbyte_and_cap() {
        // 16-bit 2x1 RGBA
        let raw16 = [0u8, 0xAB, 0x00, 0xCD, 0x00, 0xEF, 0x00, 0xFF, 0xFF,
                          0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        let p = mk_png(2, 1, 16, 6, 0, None, &raw16);
        let img = decode_png_fast(&p).unwrap();
        assert_eq!((img.w, img.h), (2, 1));
        assert_eq!(&img.data[..8], &[0xAB, 0xCD, 0xEF, 0xFF, 0x12, 0x56, 0x9A, 0xDE]);

        // 1-bit grayscale 4x1: bits 1010 -> [255, 0, 255, 0]
        let p1 = mk_png(4, 1, 1, 0, 0, None, &[0, 0b1010_0000]);
        let img1 = decode_png_fast(&p1).unwrap();
        assert_eq!(img1.data[0], 255);
        assert_eq!(img1.data[4], 0);
        assert_eq!(img1.data[8], 255);
        assert_eq!(img1.data[12], 0);

        // 2-bit palette 4x1: indices 0,1,2,3 -> 0b00_01_10_11 = 0x1B
        let plte = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let p2 = mk_png(4, 1, 2, 3, 0, Some(&plte), &[0, 0x1B]);
        let img2 = decode_png_fast(&p2).unwrap();
        assert_eq!(&img2.data[0..4], &[10, 20, 30, 255]);
        assert_eq!(&img2.data[12..16], &[100, 110, 120, 255]);

        // 4-bit grayscale 2x1: 0x0F -> 0, 255
        let p4 = mk_png(2, 1, 4, 0, 0, None, &[0, 0x0F]);
        let img4 = decode_png_fast(&p4).unwrap();
        assert_eq!(img4.data[0], 0);
        assert_eq!(img4.data[4], 255);

        // Allocation cap: 20000x20000 IHDR rejected
        let bomb = mk_png(20000, 20000, 8, 6, 0, None, &[0]);
        let err = decode_png_fast(&bomb).err().expect("oversized PNG must fail");
        assert!(err.contains("512 MiB"), "unexpected error: {err}");
    }
}
