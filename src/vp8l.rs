//! Built-in lossless WebP (VP8L) decoder shared by Linux and Windows (when the OS has no WebP codec).

/// Decompression-bomb guard for decoded images.
pub const MAX_IMAGE_BYTES: usize = 512 * 1024 * 1024;

pub fn check_alloc_bytes(w: usize, h: usize, bpp: usize) -> Result<usize, String> {
    let bytes = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(bpp))
        .ok_or_else(|| format!("image dimensions {w}x{h} overflow allocation limits"))?;
    if bytes == 0 || bytes > MAX_IMAGE_BYTES {
        return Err(format!("image dimensions {w}x{h} exceed 512 MiB allocation limit"));
    }
    Ok(bytes)
}

/// Returns the VP8L chunk of a still RIFF/WEBP file, `None` for lossy or animated WebP.
pub fn find_vp8l_chunk(bytes: &[u8]) -> Result<Option<&[u8]>, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err("not a WebP file".to_string());
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let tag = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        let start = pos + 8;
        if start.saturating_add(len) > bytes.len() {
            return Err("truncated WebP chunk".to_string());
        }
        let end = start + len;
        if tag == b"VP8X" && end - start >= 1 && (bytes[start] & 0x02) != 0 {
            return Ok(None); // animated
        }
        if tag == b"VP8L" {
            return Ok(Some(&bytes[start..end]));
        }
        let step = len.saturating_add(len & 1);
        match start.checked_add(step) {
            Some(next) if next > pos => pos = next,
            _ => break,
        }
    }
    Ok(None)
}

struct Vp8lReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
    /// Set when a read consumed bits past the end of the data (truncated stream).
    overrun: bool,
}

impl<'a> Vp8lReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, acc: 0, bits: 0, overrun: false }
    }

    fn fill(&mut self) {
        while self.bits <= 56 && self.pos < self.data.len() {
            self.acc |= (self.data[self.pos] as u64) << self.bits;
            self.bits += 8;
            self.pos += 1;
        }
    }

    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        if n > self.bits {
            self.overrun = true;
        }
        let v = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.bits = self.bits.saturating_sub(n);
        v
    }

    fn peek(&mut self, n: u32) -> u32 {
        self.fill();
        (self.acc & ((1u64 << n) - 1)) as u32
    }

    fn drop_bits(&mut self, n: u32) {
        if n > self.bits {
            self.overrun = true;
        }
        self.acc >>= n;
        self.bits = self.bits.saturating_sub(n);
    }
}

enum Vp8lHuff {
    Single(u16),
    Table { max_bits: u32, entries: Vec<(u16, u8)> },
}

impl Vp8lHuff {
    fn from_lengths(lens: &[u8]) -> Result<Self, String> {
        let mut counts = [0usize; 16];
        let mut max_len = 0usize;
        let mut non_zero = 0usize;
        let mut single_sym = 0u16;
        for (sym, &l) in lens.iter().enumerate() {
            if l > 15 {
                return Err("VP8L Huffman code length > 15".to_string());
            }
            if l > 0 {
                counts[l as usize] += 1;
                max_len = max_len.max(l as usize);
                non_zero += 1;
                single_sym = sym as u16;
            }
        }
        if non_zero == 0 {
            return Ok(Self::Single(0));
        }
        if non_zero == 1 {
            return Ok(Self::Single(single_sym));
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for bits in 1..=max_len {
            code = (code + counts[bits - 1] as u32) << 1;
            next_code[bits] = code;
        }
        let size = 1usize << max_len;
        let mut entries = vec![(0u16, 0u8); size];
        for (sym, &l) in lens.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let len = l as usize;
            let c = next_code[len];
            next_code[len] += 1;
            // Reverse bits for LSB-first lookup
            let mut rev = 0usize;
            for b in 0..len {
                if ((c >> (len - 1 - b)) & 1) != 0 {
                    rev |= 1 << b;
                }
            }
            let step = 1usize << len;
            let mut idx = rev;
            while idx < size {
                entries[idx] = (sym as u16, l);
                idx += step;
            }
        }
        Ok(Self::Table { max_bits: max_len as u32, entries })
    }

    fn decode(&self, r: &mut Vp8lReader) -> Result<u16, String> {
        match self {
            Self::Single(s) => Ok(*s),
            Self::Table { max_bits, entries } => {
                let idx = r.peek(*max_bits) as usize;
                let (sym, len) = entries[idx];
                if len == 0 {
                    return Err("invalid VP8L Huffman code".to_string());
                }
                r.drop_bits(len as u32);
                Ok(sym)
            }
        }
    }
}

fn read_vp8l_huff(r: &mut Vp8lReader, alphabet_size: usize) -> Result<Vp8lHuff, String> {
    if r.read(1) == 1 {
        // Simple prefix code (1 or 2 symbols)
        let num_sym = r.read(1) + 1;
        let is_first_8 = r.read(1);
        let sym0 = r.read(if is_first_8 == 1 { 8 } else { 1 }) as u16;
        if sym0 as usize >= alphabet_size {
            return Err("VP8L simple symbol out of range".to_string());
        }
        if num_sym == 1 {
            return Ok(Vp8lHuff::Single(sym0));
        }
        let sym1 = r.read(8) as u16;
        if sym1 as usize >= alphabet_size {
            return Err("VP8L simple symbol out of range".to_string());
        }
        return Ok(Vp8lHuff::Table { max_bits: 1, entries: vec![(sym0, 1), (sym1, 1)] });
    }
    // Normal canonical prefix code
    const ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let num_cl = (r.read(4) + 4) as usize;
    let mut cl_lens = [0u8; 19];
    for &idx in ORDER.iter().take(num_cl.min(19)) {
        cl_lens[idx] = r.read(3) as u8;
    }
    let cl_huff = Vp8lHuff::from_lengths(&cl_lens)?;
    let mut max_symbol = if r.read(1) == 1 {
        let len_nbits = 2 + 2 * r.read(3);
        let ms = 2 + r.read(len_nbits) as usize;
        if ms > alphabet_size {
            return Err("VP8L max_symbol exceeds alphabet size".to_string());
        }
        ms
    } else {
        alphabet_size
    };

    let mut lens = vec![0u8; alphabet_size];
    let mut sym = 0usize;
    let mut prev = 8u8;
    while sym < alphabet_size {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        let code = cl_huff.decode(r)?;
        match code {
            0..=15 => {
                lens[sym] = code as u8;
                if code > 0 {
                    prev = code as u8;
                }
                sym += 1;
            }
            16 => {
                let rep = (r.read(2) + 3) as usize;
                if sym + rep > alphabet_size {
                    return Err("VP8L code length repeat overflow".to_string());
                }
                for _ in 0..rep {
                    lens[sym] = prev;
                    sym += 1;
                }
            }
            17 => {
                let rep = (r.read(3) + 3) as usize;
                if sym + rep > alphabet_size {
                    return Err("VP8L zero repeat overflow".to_string());
                }
                sym += rep;
            }
            18 => {
                let rep = (r.read(7) + 11) as usize;
                if sym + rep > alphabet_size {
                    return Err("VP8L zero repeat overflow".to_string());
                }
                sym += rep;
            }
            _ => return Err("invalid VP8L code length symbol".to_string()),
        }
    }
    Vp8lHuff::from_lengths(&lens)
}

fn vp8l_prefix_val(r: &mut Vp8lReader, code: u32) -> u32 {
    if code < 4 {
        return code + 1;
    }
    let extra_bits = (code - 2) >> 1;
    let offset = (2 + (code & 1)) << extra_bits;
    offset + r.read(extra_bits) + 1
}

#[rustfmt::skip]
const VP8L_DIST_MAP: [(i32, i32); 120] = [
    (0,1),(1,0),(1,1),(-1,1),(0,2),(2,0),(1,2),(-1,2),(2,1),(-2,1),(2,2),(-2,2),
    (0,3),(3,0),(1,3),(-1,3),(3,1),(-3,1),(2,3),(-2,3),(3,2),(-3,2),(0,4),(4,0),
    (1,4),(-1,4),(4,1),(-4,1),(3,3),(-3,3),(2,4),(-2,4),(4,2),(-4,2),(0,5),(3,4),
    (-3,4),(4,3),(-4,3),(5,0),(1,5),(-1,5),(5,1),(-5,1),(2,5),(-2,5),(5,2),(-5,2),
    (4,4),(-4,4),(3,5),(-3,5),(5,3),(-5,3),(0,6),(6,0),(1,6),(-1,6),(6,1),(-6,1),
    (2,6),(-2,6),(6,2),(-6,2),(4,5),(-4,5),(5,4),(-5,4),(3,6),(-3,6),(6,3),(-6,3),
    (0,7),(7,0),(1,7),(-1,7),(5,5),(-5,5),(7,1),(-7,1),(4,6),(-4,6),(6,4),(-6,4),
    (2,7),(-2,7),(7,2),(-7,2),(3,7),(-3,7),(7,3),(-7,3),(5,6),(-5,6),(6,5),(-6,5),
    (8,0),(4,7),(-4,7),(7,4),(-7,4),(8,1),(8,2),(6,6),(-6,6),(8,3),(5,7),(-5,7),
    (7,5),(-7,5),(8,4),(6,7),(-6,7),(7,6),(-7,6),(8,5),(7,7),(-7,7),(8,6),(8,7),
];

#[inline]
fn vp8l_sub_size(dim: usize, bits: u32) -> usize {
    (dim + (1usize << bits) - 1) >> bits
}

#[inline]
fn add_argb(a: u32, b: u32) -> u32 {
    let ag = (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00;
    let rb = (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF;
    ag | rb
}

#[inline]
fn avg2_argb(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xFEFE_FEFE) >> 1).wrapping_add(a & b)
}

#[inline]
fn select_argb(l: u32, t: u32, tl: u32) -> u32 {
    let mut pa_minus_pb = 0i32;
    for shift in [0, 8, 16, 24] {
        let lc = ((l >> shift) & 0xFF) as i32;
        let tc = ((t >> shift) & 0xFF) as i32;
        let tlc = ((tl >> shift) & 0xFF) as i32;
        pa_minus_pb += (tc - tlc).abs() - (lc - tlc).abs();
    }
    // VP8L spec: pL = sum|T-TL|, pT = sum|L-TL|; return L only when pL < pT (ties pick T).
    if pa_minus_pb < 0 { l } else { t }
}

#[inline]
fn clamp_add_sub_full(a: u32, b: u32, c: u32) -> u32 {
    let mut out = 0u32;
    for shift in [0, 8, 16, 24] {
        let ac = ((a >> shift) & 0xFF) as i32;
        let bc = ((b >> shift) & 0xFF) as i32;
        let cc = ((c >> shift) & 0xFF) as i32;
        let v = (ac + bc - cc).clamp(0, 255) as u32;
        out |= v << shift;
    }
    out
}

#[inline]
fn clamp_add_sub_half(a: u32, b: u32) -> u32 {
    let mut out = 0u32;
    for shift in [0, 8, 16, 24] {
        let ac = ((a >> shift) & 0xFF) as i32;
        let bc = ((b >> shift) & 0xFF) as i32;
        let v = (ac + (ac - bc) / 2).clamp(0, 255) as u32;
        out |= v << shift;
    }
    out
}

struct Vp8lHuffGroup {
    green: Vp8lHuff,
    red: Vp8lHuff,
    blue: Vp8lHuff,
    alpha: Vp8lHuff,
    dist: Vp8lHuff,
}

fn read_vp8l_group(r: &mut Vp8lReader, cache_size: usize) -> Result<Vp8lHuffGroup, String> {
    Ok(Vp8lHuffGroup {
        green: read_vp8l_huff(r, 256 + 24 + cache_size)?,
        red: read_vp8l_huff(r, 256)?,
        blue: read_vp8l_huff(r, 256)?,
        alpha: read_vp8l_huff(r, 256)?,
        dist: read_vp8l_huff(r, 40)?,
    })
}

fn decode_vp8l_image(r: &mut Vp8lReader, w: usize, h: usize, top_level: bool) -> Result<Vec<u32>, String> {
    check_alloc_bytes(w, h, 4)?;
    let color_cache_bits = if r.read(1) == 1 { r.read(4) } else { 0 };
    if color_cache_bits > 11 {
        return Err("invalid VP8L color cache bits".to_string());
    }
    let cache_size = if color_cache_bits > 0 { 1usize << color_cache_bits } else { 0 };
    let mut cache = vec![0u32; cache_size];

    let mut huff_bits = 0u32;
    let mut huff_w = 0usize;
    let mut huff_img: Vec<u32> = Vec::new();
    let mut num_groups = 1usize;

    if top_level && r.read(1) == 1 {
        huff_bits = r.read(3) + 2;
        huff_w = vp8l_sub_size(w, huff_bits);
        let huff_h = vp8l_sub_size(h, huff_bits);
        huff_img = decode_vp8l_image(r, huff_w, huff_h, false)?;
        let mut max_gid = 0usize;
        for &px in &huff_img {
            let gid = ((px >> 8) & 0xFFFF) as usize;
            if gid > max_gid {
                max_gid = gid;
            }
        }
        num_groups = max_gid + 1;
    }

    let mut groups = Vec::with_capacity(num_groups);
    for _ in 0..num_groups {
        groups.push(read_vp8l_group(r, cache_size)?);
    }

    let total = w * h;
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        let g = if huff_img.is_empty() {
            &groups[0]
        } else {
            let pos = out.len();
            let y = pos / w;
            let x = pos - y * w;
            let gid = ((huff_img[(y >> huff_bits) * huff_w + (x >> huff_bits)] >> 8) & 0xFFFF) as usize;
            &groups[gid]
        };

        let sym = g.green.decode(r)? as usize;
        if sym < 256 {
            let rv = g.red.decode(r)? as u32;
            let bv = g.blue.decode(r)? as u32;
            let av = g.alpha.decode(r)? as u32;
            let argb = (av << 24) | (rv << 16) | ((sym as u32) << 8) | bv;
            out.push(argb);
            if color_cache_bits > 0 {
                let hash = ((0x1e35a7bdu32.wrapping_mul(argb)) >> (32 - color_cache_bits)) as usize;
                cache[hash] = argb;
            }
        } else if sym < 280 {
            let length = vp8l_prefix_val(r, (sym - 256) as u32) as usize;
            let dcode = g.dist.decode(r)? as u32;
            let dval = vp8l_prefix_val(r, dcode) as usize;
            let dist = if dval <= 120 {
                let (dx, dy) = VP8L_DIST_MAP[dval - 1];
                let d = dy * w as i32 + dx;
                if d < 1 { 1 } else { d as usize }
            } else {
                dval - 120
            };
            if dist > out.len() {
                return Err("corrupt VP8L backward reference".to_string());
            }
            for _ in 0..length {
                if out.len() >= total {
                    break;
                }
                let px = out[out.len() - dist];
                out.push(px);
                if color_cache_bits > 0 {
                    let hash = ((0x1e35a7bdu32.wrapping_mul(px)) >> (32 - color_cache_bits)) as usize;
                    cache[hash] = px;
                }
            }
        } else {
            let ci = sym - 280;
            let argb = *cache.get(ci).ok_or_else(|| "VP8L color cache out of bounds".to_string())?;
            out.push(argb);
        }
    }
    Ok(out)
}

pub fn decode_vp8l_chunk(vp8l: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if vp8l.len() < 5 || vp8l[0] != 0x2F {
        return Err("invalid VP8L header".to_string());
    }
    let mut r = Vp8lReader::new(&vp8l[1..]);
    let orig_w = (r.read(14) + 1) as usize;
    let h = (r.read(14) + 1) as usize;
    check_alloc_bytes(orig_w, h, 4)?;
    let _alpha_used = r.read(1);
    let version = r.read(3);
    if version != 0 {
        return Err(format!("unsupported VP8L version {version}"));
    }

    enum Transform {
        Predictor { size_bits: u32, bw: usize, data: Vec<u32>, tw: usize },
        CrossColor { size_bits: u32, bw: usize, data: Vec<u32>, tw: usize },
        SubtractGreen,
        ColorIndexing { palette: Vec<u32>, width_bits: u32, packed_w: usize, out_w: usize },
    }

    let mut transforms = Vec::new();
    let mut seen = 0u8;
    let mut cur_w = orig_w;

    while r.read(1) == 1 {
        let kind = r.read(2);
        if (seen & (1 << kind)) != 0 {
            return Err("duplicate VP8L transform".to_string());
        }
        seen |= 1 << kind;
        match kind {
            0 => {
                let size_bits = r.read(3) + 2;
                let bw = vp8l_sub_size(cur_w, size_bits);
                let bh = vp8l_sub_size(h, size_bits);
                let data = decode_vp8l_image(&mut r, bw, bh, false)?;
                transforms.push(Transform::Predictor { size_bits, bw, data, tw: cur_w });
            }
            1 => {
                let size_bits = r.read(3) + 2;
                let bw = vp8l_sub_size(cur_w, size_bits);
                let bh = vp8l_sub_size(h, size_bits);
                let data = decode_vp8l_image(&mut r, bw, bh, false)?;
                transforms.push(Transform::CrossColor { size_bits, bw, data, tw: cur_w });
            }
            2 => transforms.push(Transform::SubtractGreen),
            3 => {
                let palette_size = (r.read(8) + 1) as usize;
                let mut palette = decode_vp8l_image(&mut r, palette_size, 1, false)?;
                for i in 1..palette.len() {
                    palette[i] = add_argb(palette[i], palette[i - 1]);
                }
                let width_bits = if palette_size <= 2 {
                    3
                } else if palette_size <= 4 {
                    2
                } else if palette_size <= 16 {
                    1
                } else {
                    0
                };
                let out_w = cur_w;
                cur_w = vp8l_sub_size(cur_w, width_bits);
                transforms.push(Transform::ColorIndexing {
                    palette,
                    width_bits,
                    packed_w: cur_w,
                    out_w,
                });
            }
            _ => unreachable!(),
        }
    }

    let mut argb = decode_vp8l_image(&mut r, cur_w, h, true)?;
    for t in transforms.into_iter().rev() {
        match t {
            Transform::SubtractGreen => {
                for px in &mut argb {
                    let g = (*px >> 8) & 0xFF;
                    let r_c = ((*px >> 16) + g) & 0xFF;
                    let b_c = (*px + g) & 0xFF;
                    *px = (*px & 0xFF00_FF00) | (r_c << 16) | b_c;
                }
            }
            Transform::CrossColor { size_bits, bw, data, tw } => {
                for y in 0..h {
                    let crow = (y >> size_bits) * bw;
                    let row = y * tw;
                    for x in 0..tw {
                        let ct = data[crow + (x >> size_bits)];
                        let g2r = (ct & 0xFF) as u8 as i8 as i32;
                        let g2b = ((ct >> 8) & 0xFF) as u8 as i8 as i32;
                        let r2b = ((ct >> 16) & 0xFF) as u8 as i8 as i32;
                        let px = argb[row + x];
                        let g = ((px >> 8) & 0xFF) as u8 as i8 as i32;
                        let mut rv = ((px >> 16) & 0xFF) as i32;
                        let mut bv = (px & 0xFF) as i32;
                        rv = (rv + ((g2r * g) >> 5)) & 0xFF;
                        bv = (bv + ((g2b * g) >> 5)) & 0xFF;
                        bv = (bv + ((r2b * (rv as u8 as i8 as i32)) >> 5)) & 0xFF;
                        argb[row + x] = (px & 0xFF00_FF00) | ((rv as u32) << 16) | (bv as u32);
                    }
                }
            }
            Transform::Predictor { size_bits, bw, data, tw } => {
                if !argb.is_empty() {
                    argb[0] = add_argb(argb[0], 0xFF00_0000);
                    for x in 1..tw {
                        argb[x] = add_argb(argb[x], argb[x - 1]);
                    }
                    for y in 1..h {
                        let row = y * tw;
                        argb[row] = add_argb(argb[row], argb[row - tw]);
                        let prow = (y >> size_bits) * bw;
                        for x in 1..tw {
                            let idx = row + x;
                            let mode = (data[prow + (x >> size_bits)] >> 8) & 0xFF;
                            let l = argb[idx - 1];
                            let top = argb[idx - tw];
                            let tl = argb[idx - tw - 1];
                            let tr = argb[idx - tw + 1];
                            let pred = match mode {
                                0 => 0xFF00_0000,
                                1 => l,
                                2 => top,
                                3 => tr,
                                4 => tl,
                                5 => avg2_argb(avg2_argb(l, tr), top),
                                6 => avg2_argb(l, tl),
                                7 => avg2_argb(l, top),
                                8 => avg2_argb(tl, top),
                                9 => avg2_argb(top, tr),
                                10 => avg2_argb(avg2_argb(l, tl), avg2_argb(top, tr)),
                                11 => select_argb(l, top, tl),
                                12 => clamp_add_sub_full(l, top, tl),
                                13 => clamp_add_sub_half(avg2_argb(l, top), tl),
                                _ => return Err(format!("invalid VP8L predictor mode {mode}")),
                            };
                            argb[idx] = add_argb(argb[idx], pred);
                        }
                    }
                }
            }
            Transform::ColorIndexing { palette, width_bits, packed_w, out_w } => {
                if width_bits == 0 {
                    for px in &mut argb {
                        let idx = ((*px >> 8) & 0xFF) as usize;
                        *px = palette.get(idx).copied().unwrap_or(0);
                    }
                } else {
                    let bits_per_px = 8u32 >> width_bits;
                    let mask = (1u32 << bits_per_px) - 1;
                    let unit_mask = (1usize << width_bits) - 1;
                    let mut expanded = vec![0u32; out_w * h];
                    for y in 0..h {
                        let srow = y * packed_w;
                        let drow = y * out_w;
                        for x in 0..out_w {
                            let packed = (argb[srow + (x >> width_bits)] >> 8) & 0xFF;
                            let idx = ((packed >> ((x & unit_mask) as u32 * bits_per_px)) & mask) as usize;
                            expanded[drow + x] = palette.get(idx).copied().unwrap_or(0);
                        }
                    }
                    argb = expanded;
                }
            }
        }
    }

    if r.overrun {
        return Err("truncated VP8L stream".to_string());
    }
    let mut rgba = Vec::with_capacity(orig_w * h * 4);
    for px in argb {
        rgba.push(((px >> 16) & 0xFF) as u8);
        rgba.push(((px >> 8) & 0xFF) as u8);
        rgba.push((px & 0xFF) as u8);
        rgba.push(((px >> 24) & 0xFF) as u8);
    }
    Ok((orig_w as u32, h as u32, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_streams() {
        let bytes = include_bytes!("../tests/fixtures/vp8l_cwebp_48x40.webp");
        for cut in [13usize, 20, 30, bytes.len() / 2, bytes.len() - 4, bytes.len() - 1] {
            let res = find_vp8l_chunk(&bytes[..cut]).and_then(|c| match c {
                Some(chunk) => decode_vp8l_chunk(chunk),
                None => Err("no chunk".to_string()),
            });
            assert!(res.is_err(), "truncated at {cut}/{} must fail", bytes.len());
        }
        // Chunk length intact but pixel data missing.
        let chunk = find_vp8l_chunk(bytes).unwrap().unwrap();
        assert!(decode_vp8l_chunk(&chunk[..chunk.len() / 2]).is_err());
    }

    #[test]
    fn rejects_oversized_header() {
        // VP8L claiming 16384x16384 (1 GiB RGBA)
        let bits: u32 = 16383 | (16383 << 14);
        let mut vp8l = vec![0x2F];
        vp8l.extend_from_slice(&bits.to_le_bytes());
        vp8l.extend_from_slice(&[0, 0, 0]);
        let err = decode_vp8l_chunk(&vp8l).unwrap_err();
        assert!(err.contains("512 MiB"), "unexpected VP8L cap error: {err}");
    }

    #[test]
    fn vp8l_max_symbol_counts_tokens_not_symbols() {
        // Build a synthetic VP8L Huffman table where:
        // - normal code (bit 0)
        // - num_code_lengths = 4 -> ORDER[0..4] = [17, 18, 0, 1]
        // - code lengths for cl_huff: sym 17 has len 1, sym 1 has len 1 -> single-bit codes:
        //   canonical: sym 1 -> code 0 (len 1), sym 17 -> code 1 (len 1)
        // - use_max_symbol = 1, length_nbits = 2 (bits=000 -> 2+2*0=2), max_symbol = 2 + 1 = 3 tokens!
        // - Token 1: sym 17 (code 1) + 3 bits (7 -> repeat 10 zeros) -> sym advances from 0 to 10!
        //   (If max_symbol were wrongly compared against `sym`, decoding would stop at sym=3!)
        // - Token 2: sym 1 (code 0) -> lens[10] = 1, sym = 11
        // - Token 3: sym 1 (code 0) -> lens[11] = 1, sym = 12
        struct BitW { out: Vec<u8>, acc: u64, bits: u32 }
        impl BitW {
            fn put(&mut self, v: u32, n: u32) {
                self.acc |= (v as u64) << self.bits;
                self.bits += n;
                while self.bits >= 8 {
                    self.out.push((self.acc & 0xFF) as u8);
                    self.acc >>= 8;
                    self.bits -= 8;
                }
            }
            fn finish(mut self) -> Vec<u8> {
                if self.bits > 0 { self.out.push((self.acc & 0xFF) as u8); }
                self.out
            }
        }
        let mut bw = BitW { out: Vec::new(), acc: 0, bits: 0 };
        bw.put(0, 1); // normal prefix code
        bw.put(0, 4); // num_cl = 4 (ORDER: 17, 18, 0, 1)
        bw.put(1, 3); // cl[17] = 1
        bw.put(0, 3); // cl[18] = 0
        bw.put(0, 3); // cl[0] = 0
        bw.put(1, 3); // cl[1] = 1
        bw.put(1, 1); // use_max_symbol = 1
        bw.put(0, 3); // len_nbits = 2
        bw.put(1, 2); // max_symbol = 2 + 1 = 3 tokens
        // Token 1: sym 17 (code 1), rep = 7 + 3 = 10 zeros -> sym=10
        bw.put(1, 1);
        bw.put(7, 3);
        // Token 2: sym 1 (code 0) -> lens[10] = 1
        bw.put(0, 1);
        // Token 3: sym 1 (code 0) -> lens[11] = 1
        bw.put(0, 1);
        // Now test decoding bit 0 -> sym 10, bit 1 -> sym 11
        bw.put(0, 1);
        bw.put(1, 1);
        let buf = bw.finish();
        let mut r = Vp8lReader::new(&buf);
        let h = read_vp8l_huff(&mut r, 16).expect("read_vp8l_huff should succeed");
        assert_eq!(h.decode(&mut r).unwrap(), 10);
        assert_eq!(h.decode(&mut r).unwrap(), 11);
    }


    /// 48x40 RGBA image encoded by `cwebp -lossless -z 9 -exact` (predictors include Select/mode 11,
    /// with many L/T ties). Reference hash is libwebp's own decode (`dwebp -pam`).
    #[test]
    fn decodes_cwebp_lossless_like_libwebp() {
        let bytes = include_bytes!("../tests/fixtures/vp8l_cwebp_48x40.webp");
        let chunk = find_vp8l_chunk(bytes).unwrap().expect("VP8L chunk");
        let (w, h, rgba) = decode_vp8l_chunk(chunk).unwrap();
        assert_eq!((w, h), (48, 40));
        assert_eq!(
            crate::crypto::to_hex(&crate::crypto::sha256(&rgba)),
            "26b1e3fdd8d8517467fea71743b8b6cbdf8f6d2a9c60696fafe467521ddd23e6"
        );
    }
}
