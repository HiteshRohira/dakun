//! Compact zero-dependency JPEG (baseline encode; baseline/progressive decode), BMP, GIF and TIFF
//! codecs for Linux. Lossless WebP uses the shared `vp8l` decoder; lossy/extended WebP uses lazy libwebp.

#![cfg(target_os = "linux")]

use crate::linux_dylib::MAX_IMAGE_BYTES;
pub use crate::vp8l::check_alloc_bytes;

// --- Shared JPEG tables (ITU-T T.81 Annex K) ---

#[rustfmt::skip]
const ZIGZAG: [usize; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

#[rustfmt::skip]
const STD_QUANT_Y: [u8; 64] = [
    16, 11, 10, 16,  24,  40,  51,  61,
    12, 12, 14, 19,  26,  58,  60,  55,
    14, 13, 16, 24,  40,  57,  69,  56,
    14, 17, 22, 29,  51,  87,  80,  62,
    18, 22, 37, 56,  68, 109, 103,  77,
    24, 35, 55, 64,  81, 104, 113,  92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103,  99,
];

#[rustfmt::skip]
const STD_QUANT_C: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];

const DC_Y_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_Y_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const DC_C_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_C_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const AC_Y_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
#[rustfmt::skip]
const AC_Y_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const AC_C_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];
#[rustfmt::skip]
const AC_C_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

fn dct_cos_table() -> [[f32; 8]; 8] {
    let mut c = [[0.0f32; 8]; 8];
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    let pi_16 = std::f32::consts::PI / 16.0;
    for (k, row) in c.iter_mut().enumerate() {
        let scale = if k == 0 { 0.5 * inv_sqrt2 } else { 0.5 };
        for (n, v) in row.iter_mut().enumerate() {
            *v = scale * ((2 * n + 1) as f32 * k as f32 * pi_16).cos();
        }
    }
    c
}

fn clamp_u8(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

// --- Pure-Rust Baseline JPEG Encoder ---

struct JpegBitWriter {
    out: Vec<u8>,
    acc: u32,
    bits: u32,
}

impl JpegBitWriter {
    fn put(&mut self, val: u16, n: u8) {
        if n == 0 {
            return;
        }
        self.acc = (self.acc << n) | (val as u32 & ((1u32 << n) - 1));
        self.bits += n as u32;
        while self.bits >= 8 {
            self.bits -= 8;
            let b = ((self.acc >> self.bits) & 0xFF) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush(&mut self) {
        if self.bits > 0 {
            let pad = (8 - self.bits) as u8;
            self.put((1u16 << pad) - 1, pad);
        }
    }
}

fn build_huff_enc(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut tbl = [(0u16, 0u8); 256];
    let mut code = 0u16;
    let mut idx = 0usize;
    for len in 1..=16u8 {
        for _ in 0..bits[len as usize - 1] {
            if idx < vals.len() {
                tbl[vals[idx] as usize] = (code, len);
                idx += 1;
            }
            code += 1;
        }
        code <<= 1;
    }
    tbl
}

fn scale_quant(base: &[u8; 64], quality: u32) -> [u8; 64] {
    let q = quality.clamp(1, 100);
    let scale = if q < 50 { 5000 / q } else { 200 - q * 2 };
    let mut out = [0u8; 64];
    for i in 0..64 {
        let v = ((base[i] as u32 * scale + 50) / 100).clamp(1, 255);
        out[i] = v as u8;
    }
    out
}

fn write_marker(out: &mut Vec<u8>, marker: u8, payload: &[u8]) {
    out.push(0xFF);
    out.push(marker);
    let len = (payload.len() + 2) as u16;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
}

fn encode_vli(v: i32) -> (u8, u16) {
    if v == 0 {
        return (0, 0);
    }
    let abs = v.unsigned_abs();
    let cat = (32 - abs.leading_zeros()) as u8;
    let bits = if v > 0 {
        v as u16
    } else {
        (v + (1 << cat) - 1) as u16
    };
    (cat, bits)
}

fn fdct_quant_encode(
    block: &[f32; 64],
    cos: &[[f32; 8]; 8],
    qtable: &[u8; 64],
    dc_tbl: &[(u16, u8); 256],
    ac_tbl: &[(u16, u8); 256],
    prev_dc: &mut i32,
    bw: &mut JpegBitWriter,
) {
    let mut tmp = [0.0f32; 64];
    for r in 0..8 {
        let ro = r * 8;
        for k in 0..8 {
            let mut s = 0.0f32;
            for n in 0..8 {
                s += block[ro + n] * cos[k][n];
            }
            tmp[ro + k] = s;
        }
    }
    let mut coeff = [0i32; 64];
    for (u, cos_u) in cos.iter().enumerate() {
        for v in 0..8 {
            let mut s = 0.0f32;
            for r in 0..8 {
                s += cos_u[r] * tmp[r * 8 + v];
            }
            let idx = u * 8 + v;
            coeff[idx] = (s / qtable[idx] as f32).round() as i32;
        }
    }

    let dc = coeff[0];
    let diff = dc - *prev_dc;
    *prev_dc = dc;
    let (cat, bits) = encode_vli(diff);
    let (hc, hl) = dc_tbl[cat as usize];
    bw.put(hc, hl);
    bw.put(bits, cat);

    let mut zero_run = 0u8;
    for &zz in &ZIGZAG[1..] {
        let val = coeff[zz];
        if val == 0 {
            zero_run += 1;
        } else {
            while zero_run >= 16 {
                let (hc, hl) = ac_tbl[0xF0];
                bw.put(hc, hl);
                zero_run -= 16;
            }
            let (cat, bits) = encode_vli(val);
            let sym = ((zero_run << 4) | cat) as usize;
            let (hc, hl) = ac_tbl[sym];
            bw.put(hc, hl);
            bw.put(bits, cat);
            zero_run = 0;
        }
    }
    if zero_run > 0 {
        let (hc, hl) = ac_tbl[0x00]; // EOB
        bw.put(hc, hl);
    }
}

pub fn encode_jpeg_baseline(w: u32, h: u32, rgba: &[u8], quality: u32) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || w > 65535 || h > 65535 {
        return Err("JPEG dimensions must be between 1 and 65535".to_string());
    }
    let qy = scale_quant(&STD_QUANT_Y, quality);
    let qc = scale_quant(&STD_QUANT_C, quality);
    let dc_y = build_huff_enc(&DC_Y_BITS, &DC_Y_VALS);
    let dc_c = build_huff_enc(&DC_C_BITS, &DC_C_VALS);
    let ac_y = build_huff_enc(&AC_Y_BITS, &AC_Y_VALS);
    let ac_c = build_huff_enc(&AC_C_BITS, &AC_C_VALS);
    let cos = dct_cos_table();

    let mut out = Vec::with_capacity((w as usize * h as usize) / 2 + 1024);
    out.extend_from_slice(&[0xFF, 0xD8]); // SOI

    // APP0 (JFIF 1.01)
    write_marker(&mut out, 0xE0, b"JFIF\0\x01\x01\x00\x00\x01\x00\x01\x00\x00");

    // DQT (tables 0 and 1 in zigzag order)
    for (id, qt) in [(0u8, &qy), (1u8, &qc)] {
        let mut p = [0u8; 65];
        p[0] = id;
        for i in 0..64 {
            p[1 + i] = qt[ZIGZAG[i]];
        }
        write_marker(&mut out, 0xDB, &p);
    }

    // SOF0 (8-bit baseline, 3 components 4:4:4)
    let hb = (h as u16).to_be_bytes();
    let wb = (w as u16).to_be_bytes();
    let sof = [
        8, hb[0], hb[1], wb[0], wb[1], 3,
        1, 0x11, 0, // Y: 1x1, Q0
        2, 0x11, 1, // Cb: 1x1, Q1
        3, 0x11, 1, // Cr: 1x1, Q1
    ];
    write_marker(&mut out, 0xC0, &sof);

    // DHT
    for (tc_th, bits, vals) in [
        (0x00u8, &DC_Y_BITS, &DC_Y_VALS[..]),
        (0x10u8, &AC_Y_BITS, &AC_Y_VALS[..]),
        (0x01u8, &DC_C_BITS, &DC_C_VALS[..]),
        (0x11u8, &AC_C_BITS, &AC_C_VALS[..]),
    ] {
        let mut p = Vec::with_capacity(1 + 16 + vals.len());
        p.push(tc_th);
        p.extend_from_slice(bits);
        p.extend_from_slice(vals);
        write_marker(&mut out, 0xC4, &p);
    }

    // SOS
    write_marker(&mut out, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);

    let mut bw = JpegBitWriter { out, acc: 0, bits: 0 };
    let mut prev_y = 0i32;
    let mut prev_cb = 0i32;
    let mut prev_cr = 0i32;
    let mut by = [0.0f32; 64];
    let mut bcb = [0.0f32; 64];
    let mut bcr = [0.0f32; 64];

    for mcu_y in (0..h as usize).step_by(8) {
        for mcu_x in (0..w as usize).step_by(8) {
            for dy in 0..8 {
                let py = (mcu_y + dy).min(h as usize - 1);
                let row = py * w as usize * 4;
                for dx in 0..8 {
                    let px = (mcu_x + dx).min(w as usize - 1);
                    let o = row + px * 4;
                    let r = rgba[o] as f32;
                    let g = rgba[o + 1] as f32;
                    let b = rgba[o + 2] as f32;
                    let idx = dy * 8 + dx;
                    by[idx] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    bcb[idx] = -0.168736 * r - 0.331264 * g + 0.5 * b;
                    bcr[idx] = 0.5 * r - 0.418688 * g - 0.081312 * b;
                }
            }
            fdct_quant_encode(&by, &cos, &qy, &dc_y, &ac_y, &mut prev_y, &mut bw);
            fdct_quant_encode(&bcb, &cos, &qc, &dc_c, &ac_c, &mut prev_cb, &mut bw);
            fdct_quant_encode(&bcr, &cos, &qc, &dc_c, &ac_c, &mut prev_cr, &mut bw);
        }
    }

    bw.flush();
    bw.out.extend_from_slice(&[0xFF, 0xD9]); // EOI
    Ok(bw.out)
}

// --- Pure-Rust Baseline + Progressive JPEG Decoder ---

#[derive(Default, Clone)]
struct HuffDec {
    min_code: [i32; 17],
    max_code: [i32; 17],
    val_ptr: [usize; 17],
    vals: Vec<u8>,
    valid: bool,
}

impl HuffDec {
    fn from_dht(bits: &[u8; 16], vals: &[u8]) -> Self {
        let mut d = Self {
            min_code: [0; 17],
            max_code: [-1; 17],
            val_ptr: [0; 17],
            vals: vals.to_vec(),
            valid: true,
        };
        let mut code = 0i32;
        let mut idx = 0usize;
        for len in 1..=16 {
            let count = bits[len - 1] as usize;
            if count > 0 {
                d.val_ptr[len] = idx;
                d.min_code[len] = code;
                d.max_code[len] = code + count as i32 - 1;
                idx += count;
                code += count as i32;
            }
            code <<= 1;
        }
        d
    }
}

struct JpegBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    bits: u32,
    marker_hit: bool,
}

impl<'a> JpegBitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos, acc: 0, bits: 0, marker_hit: false }
    }

    fn next_byte(&mut self) -> Result<u8, String> {
        if self.marker_hit {
            return Ok(0);
        }
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            if b != 0xFF {
                return Ok(b);
            }
            while self.pos < self.data.len() && self.data[self.pos] == 0xFF {
                self.pos += 1;
            }
            if self.pos >= self.data.len() {
                self.marker_hit = true;
                return Ok(0);
            }
            let next = self.data[self.pos];
            if next == 0x00 {
                self.pos += 1;
                return Ok(0xFF);
            }
            // Hit a marker (EOI, RST, DHT, SOS...); rewind to the 0xFF byte and pad zeros
            self.pos -= 1;
            self.marker_hit = true;
            return Ok(0);
        }
        self.marker_hit = true;
        Ok(0)
    }

    fn get_bit(&mut self) -> Result<i32, String> {
        if self.bits == 0 {
            self.acc = self.next_byte()? as u32;
            self.bits = 8;
        }
        self.bits -= 1;
        Ok(((self.acc >> self.bits) & 1) as i32)
    }

    fn get_bits(&mut self, n: u8) -> Result<i32, String> {
        let mut v = 0i32;
        for _ in 0..n {
            v = (v << 1) | self.get_bit()?;
        }
        Ok(v)
    }

    fn decode_huff(&mut self, h: &HuffDec) -> Result<u8, String> {
        if !h.valid {
            return Err("missing JPEG Huffman table".to_string());
        }
        let mut code = 0i32;
        for len in 1..=16 {
            code = (code << 1) | self.get_bit()?;
            if code <= h.max_code[len] {
                let idx = h.val_ptr[len] + (code - h.min_code[len]) as usize;
                return h.vals.get(idx).copied().ok_or_else(|| "corrupt JPEG Huffman symbol".to_string());
            }
        }
        Err("invalid JPEG Huffman code".to_string())
    }

    fn align_and_skip_rst(&mut self) {
        self.bits = 0;
        self.acc = 0;
        self.marker_hit = false;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF {
                let mut p = self.pos + 1;
                while p < self.data.len() && self.data[p] == 0xFF {
                    p += 1;
                }
                if p >= self.data.len() {
                    self.pos = p;
                    return;
                }
                let m = self.data[p];
                if m == 0x00 {
                    self.pos = p + 1;
                    continue;
                }
                if (0xD0..=0xD7).contains(&m) {
                    self.pos = p + 1;
                    return;
                }
                // Hit a non-RST marker; leave pos at the 0xFF before it
                self.pos = p - 1;
                return;
            }
            self.pos += 1;
        }
    }

    fn finish_scan(mut self) -> usize {
        if self.marker_hit {
            return self.pos;
        }
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF {
                let mut p = self.pos + 1;
                while p < self.data.len() && self.data[p] == 0xFF {
                    p += 1;
                }
                if p >= self.data.len() {
                    return p;
                }
                let m = self.data[p];
                if m == 0x00 {
                    self.pos = p + 1;
                    continue;
                }
                if (0xD0..=0xD7).contains(&m) {
                    self.pos = p + 1;
                    continue;
                }
                return p - 1;
            }
            self.pos += 1;
        }
        self.pos
    }
}

fn extend_vli(v: i32, n: u8) -> i32 {
    if n == 0 {
        return 0;
    }
    let vt = 1i32 << (n - 1);
    if v < vt { v + (-1i32 << n) + 1 } else { v }
}

fn idct_block_i16(coeff: &[i16; 64], qtable: &[u16; 64], cos: &[[f32; 8]; 8]) -> [u8; 64] {
    let mut deq = [0.0f32; 64];
    for i in 0..64 {
        deq[i] = coeff[i] as f32 * qtable[i] as f32;
    }
    let mut tmp = [0.0f32; 64];
    for r in 0..8 {
        let ro = r * 8;
        for n in 0..8 {
            let mut s = 0.0f32;
            for k in 0..8 {
                s += deq[ro + k] * cos[k][n];
            }
            tmp[ro + n] = s;
        }
    }
    let mut out = [0u8; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut s = 0.0f32;
            for r in 0..8 {
                s += tmp[r * 8 + x] * cos[r][y];
            }
            out[y * 8 + x] = clamp_u8(s + 128.0);
        }
    }
    out
}

#[derive(Clone, Copy, Default)]
struct JpegComp {
    id: u8,
    h: usize,
    v: usize,
    q: usize,
    dc_t: usize,
    ac_t: usize,
    comp_w: usize,
    comp_h: usize,
    blocks_x: usize,
    blocks_y: usize,
    stride_x: usize,
}

fn decode_sequential_block(
    coeff: &mut [i16; 64],
    dc_h: &HuffDec,
    ac_h: &HuffDec,
    prev_dc: &mut i32,
    br: &mut JpegBitReader,
) -> Result<(), String> {
    let cat = br.decode_huff(dc_h)?;
    if cat > 11 {
        return Err("invalid JPEG DC category".to_string());
    }
    let diff = extend_vli(br.get_bits(cat)?, cat);
    *prev_dc += diff;
    coeff[0] = *prev_dc as i16;

    let mut k = 1usize;
    while k < 64 {
        let sym = br.decode_huff(ac_h)?;
        if sym == 0x00 {
            break;
        }
        let run = (sym >> 4) as usize;
        let size = sym & 0x0F;
        k += run;
        if k >= 64 {
            break;
        }
        if size > 0 {
            coeff[ZIGZAG[k]] = extend_vli(br.get_bits(size)?, size) as i16;
        }
        k += 1;
    }
    Ok(())
}

fn refine_nz(coeff: &mut [i16; 64], k: usize, p1: i16, m1: i16, br: &mut JpegBitReader) -> Result<(), String> {
    let c = &mut coeff[ZIGZAG[k]];
    if *c != 0 && br.get_bit()? != 0 {
        if *c > 0 {
            *c = c.wrapping_add(p1);
        } else {
            *c = c.wrapping_add(m1);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_progressive_block(
    coeff: &mut [i16; 64],
    dc_h: &HuffDec,
    ac_h: &HuffDec,
    prev_dc: &mut i32,
    eobrun: &mut usize,
    ss: usize,
    se: usize,
    ah: u8,
    al: u8,
    br: &mut JpegBitReader,
) -> Result<(), String> {
    if ss == 0 {
        if ah == 0 {
            let cat = br.decode_huff(dc_h)?;
            if cat > 11 {
                return Err("invalid JPEG DC category".to_string());
            }
            let diff = extend_vli(br.get_bits(cat)?, cat);
            *prev_dc += diff;
            coeff[0] = (*prev_dc << al) as i16;
        } else if br.get_bit()? != 0 {
            coeff[0] |= 1i16 << al;
        }
        return Ok(());
    }

    if ah == 0 {
        if *eobrun > 0 {
            *eobrun -= 1;
            return Ok(());
        }
        let mut k = ss;
        while k <= se {
            let sym = br.decode_huff(ac_h)?;
            let r = (sym >> 4) as usize;
            let s = sym & 0x0F;
            if s == 0 {
                if r == 15 {
                    k += 16;
                } else {
                    let extra = if r > 0 { br.get_bits(r as u8)? as usize } else { 0 };
                    *eobrun = (1usize << r) + extra - 1;
                    break;
                }
            } else {
                k += r;
                if k > se {
                    break;
                }
                let val = extend_vli(br.get_bits(s)?, s);
                coeff[ZIGZAG[k]] = (val << al) as i16;
                k += 1;
            }
        }
        return Ok(());
    }

    // AC refinement scan (ss > 0, ah != 0)
    let p1 = 1i16 << al;
    let m1 = (-1i16) << al;
    let mut k = ss;
    if *eobrun == 0 {
        while k <= se {
            let sym = br.decode_huff(ac_h)?;
            let mut r = (sym >> 4) as usize;
            let s = sym & 0x0F;
            let val = if s == 1 {
                if br.get_bit()? != 0 { p1 } else { m1 }
            } else if s == 0 {
                if r != 15 {
                    let extra = if r > 0 { br.get_bits(r as u8)? as usize } else { 0 };
                    *eobrun = (1usize << r) + extra;
                    break;
                }
                0
            } else {
                return Err("invalid progressive JPEG AC refine symbol".to_string());
            };
            while k <= se {
                if coeff[ZIGZAG[k]] != 0 {
                    refine_nz(coeff, k, p1, m1, br)?;
                } else if r == 0 {
                    if s == 1 {
                        coeff[ZIGZAG[k]] = val;
                    }
                    k += 1;
                    break;
                } else {
                    r -= 1;
                }
                k += 1;
            }
        }
    }
    if *eobrun > 0 {
        while k <= se {
            if coeff[ZIGZAG[k]] != 0 {
                refine_nz(coeff, k, p1, m1, br)?;
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    Ok(())
}

pub fn decode_jpeg_baseline(data: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err("not a JPEG file".to_string());
    }
    let mut pos = 2usize;
    let mut qtables = [[1u16; 64]; 4];
    let mut dc_huff: [HuffDec; 4] = std::array::from_fn(|_| HuffDec::default());
    let mut ac_huff: [HuffDec; 4] = std::array::from_fn(|_| HuffDec::default());
    let mut w = 0usize;
    let mut h = 0usize;
    let mut is_progressive = false;
    let mut comps: Vec<JpegComp> = Vec::new();
    let mut coeffs: Vec<Vec<[i16; 64]>> = Vec::new();
    let mut h_max = 1usize;
    let mut v_max = 1usize;
    let mut mcu_cols = 0usize;
    let mut mcu_rows = 0usize;
    let mut restart_interval = 0usize;
    let mut scans_decoded = 0usize;

    while pos + 1 < data.len() {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            break;
        }
        let marker = data[pos];
        pos += 1;
        if marker == 0xD9 {
            break;
        }
        if marker == 0x00 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > data.len() {
            return Err("truncated JPEG marker".to_string());
        }
        let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > data.len() {
            return Err("invalid JPEG segment length".to_string());
        }
        let seg = &data[pos + 2..pos + seg_len];
        pos += seg_len;

        match marker {
            0xDB => {
                // DQT
                let mut i = 0;
                while i < seg.len() {
                    let pq = seg[i] >> 4;
                    let tq = (seg[i] & 0x0F) as usize;
                    i += 1;
                    if tq >= 4 {
                        return Err("invalid JPEG DQT id".to_string());
                    }
                    if pq == 0 {
                        if i + 64 > seg.len() {
                            return Err("truncated JPEG DQT".to_string());
                        }
                        for k in 0..64 {
                            qtables[tq][ZIGZAG[k]] = seg[i + k] as u16;
                        }
                        i += 64;
                    } else if pq == 1 {
                        if i + 128 > seg.len() {
                            return Err("truncated JPEG 16-bit DQT".to_string());
                        }
                        for k in 0..64 {
                            qtables[tq][ZIGZAG[k]] = u16::from_be_bytes([seg[i + k * 2], seg[i + k * 2 + 1]]);
                        }
                        i += 128;
                    } else {
                        return Err("unsupported JPEG DQT precision".to_string());
                    }
                }
            }
            0xC4 => {
                // DHT
                let mut i = 0;
                while i + 17 <= seg.len() {
                    let tc = seg[i] >> 4;
                    let th = (seg[i] & 0x0F) as usize;
                    i += 1;
                    if th >= 4 || tc > 1 {
                        return Err("invalid JPEG DHT header".to_string());
                    }
                    let mut bits = [0u8; 16];
                    bits.copy_from_slice(&seg[i..i + 16]);
                    i += 16;
                    let nvals: usize = bits.iter().map(|&b| b as usize).sum();
                    if i + nvals > seg.len() {
                        return Err("truncated JPEG DHT".to_string());
                    }
                    let dec = HuffDec::from_dht(&bits, &seg[i..i + nvals]);
                    i += nvals;
                    if tc == 0 {
                        dc_huff[th] = dec;
                    } else {
                        ac_huff[th] = dec;
                    }
                }
            }
            0xDD if seg.len() >= 2 => {
                restart_interval = u16::from_be_bytes([seg[0], seg[1]]) as usize;
            }
            0xC0..=0xC2 => {
                // SOF0 (Baseline) / SOF1 (Extended sequential) / SOF2 (Progressive)
                if seg.len() < 6 {
                    return Err("truncated JPEG SOF".to_string());
                }
                let precision = seg[0];
                if precision != 8 {
                    return Err(format!("unsupported {precision}-bit JPEG"));
                }
                h = u16::from_be_bytes([seg[1], seg[2]]) as usize;
                w = u16::from_be_bytes([seg[3], seg[4]]) as usize;
                check_alloc_bytes(w, h, 4)?;
                is_progressive = marker == 0xC2;
                let nf = seg[5] as usize;
                if nf != 1 && nf != 3 {
                    return Err(format!("unsupported {nf}-component JPEG (only grayscale and YCbCr supported)"));
                }
                if seg.len() < 6 + nf * 3 {
                    return Err("truncated JPEG SOF components".to_string());
                }
                comps.clear();
                for c in 0..nf {
                    let o = 6 + c * 3;
                    let hv = seg[o + 1];
                    let ch = (hv >> 4) as usize;
                    let cv = (hv & 0x0F) as usize;
                    let q = seg[o + 2] as usize;
                    if ch == 0 || cv == 0 || ch > 4 || cv > 4 || q >= 4 {
                        return Err("invalid JPEG sampling factor".to_string());
                    }
                    comps.push(JpegComp {
                        id: seg[o],
                        h: ch,
                        v: cv,
                        q,
                        dc_t: 0,
                        ac_t: 0,
                        comp_w: 0,
                        comp_h: 0,
                        blocks_x: 0,
                        blocks_y: 0,
                        stride_x: 0,
                    });
                }
                h_max = comps.iter().map(|c| c.h).max().unwrap_or(1);
                v_max = comps.iter().map(|c| c.v).max().unwrap_or(1);
                mcu_cols = w.div_ceil(h_max * 8);
                mcu_rows = h.div_ceil(v_max * 8);

                let mut total_coeff_bytes = 0usize;
                coeffs.clear();
                for c in &mut comps {
                    c.comp_w = (w * c.h).div_ceil(h_max);
                    c.comp_h = (h * c.v).div_ceil(v_max);
                    c.blocks_x = c.comp_w.div_ceil(8);
                    c.blocks_y = c.comp_h.div_ceil(8);
                    c.stride_x = (mcu_cols * c.h).max(c.blocks_x);
                    let stride_y = (mcu_rows * c.v).max(c.blocks_y);
                    let nblocks = c
                        .stride_x
                        .checked_mul(stride_y)
                        .ok_or_else(|| "JPEG block grid overflow".to_string())?;
                    let cbytes = nblocks
                        .checked_mul(std::mem::size_of::<[i16; 64]>())
                        .ok_or_else(|| "JPEG coefficient buffer overflow".to_string())?;
                    total_coeff_bytes = total_coeff_bytes
                        .checked_add(cbytes)
                        .filter(|&n| n <= MAX_IMAGE_BYTES)
                        .ok_or_else(|| format!("JPEG {w}x{h} coefficient buffer exceeds 512 MiB limit"))?;
                    coeffs.push(vec![[0i16; 64]; nblocks]);
                }
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(format!("unsupported JPEG encoding (SOF marker 0x{marker:02x})"));
            }
            0xDA => {
                // SOS: decode one scan into `coeffs`
                if w == 0 || h == 0 || comps.is_empty() {
                    return Err("JPEG SOS before SOF".to_string());
                }
                let ns = *seg.first().ok_or_else(|| "empty JPEG SOS".to_string())? as usize;
                if ns == 0 || ns > comps.len() || seg.len() < 1 + ns * 2 + 3 {
                    return Err("unsupported JPEG scan layout".to_string());
                }
                let mut scan_order = Vec::with_capacity(ns);
                for s in 0..ns {
                    let cid = seg[1 + s * 2];
                    let td_ta = seg[2 + s * 2];
                    let ci = comps
                        .iter()
                        .position(|c| c.id == cid)
                        .ok_or_else(|| "unknown JPEG component in SOS".to_string())?;
                    comps[ci].dc_t = (td_ta >> 4) as usize;
                    comps[ci].ac_t = (td_ta & 0x0F) as usize;
                    if comps[ci].dc_t >= 4 || comps[ci].ac_t >= 4 {
                        return Err("invalid JPEG scan table id".to_string());
                    }
                    scan_order.push(ci);
                }
                let ss = seg[1 + ns * 2] as usize;
                let se = seg[2 + ns * 2] as usize;
                let ah = seg[3 + ns * 2] >> 4;
                let al = seg[3 + ns * 2] & 0x0F;
                if ss > se || se >= 64 {
                    return Err("invalid JPEG spectral selection".to_string());
                }

                let mut br = JpegBitReader::new(data, pos);
                let mut prev_dc = [0i32; 3];
                let mut eobrun = 0usize;
                let mut mcu_count = 0usize;

                if ns == 1 {
                    // Non-interleaved scan: 1 block per MCU, ceil(comp_w/8) x ceil(comp_h/8) blocks,
                    // restart intervals count blocks (also handles grayscale JPEG with H>1 or V>1).
                    let ci = scan_order[0];
                    let c = comps[ci];
                    for by in 0..c.blocks_y {
                        for bx in 0..c.blocks_x {
                            if restart_interval > 0 && mcu_count > 0 && mcu_count.is_multiple_of(restart_interval) {
                                br.align_and_skip_rst();
                                prev_dc = [0; 3];
                                eobrun = 0;
                            }
                            mcu_count += 1;
                            let blk = &mut coeffs[ci][by * c.stride_x + bx];
                            if is_progressive {
                                decode_progressive_block(
                                    blk,
                                    &dc_huff[c.dc_t],
                                    &ac_huff[c.ac_t],
                                    &mut prev_dc[ci],
                                    &mut eobrun,
                                    ss,
                                    se,
                                    ah,
                                    al,
                                    &mut br,
                                )?;
                            } else {
                                decode_sequential_block(
                                    blk,
                                    &dc_huff[c.dc_t],
                                    &ac_huff[c.ac_t],
                                    &mut prev_dc[ci],
                                    &mut br,
                                )?;
                            }
                        }
                    }
                } else {
                    // Interleaved scan: MCU grid of mcu_cols x mcu_rows
                    for my in 0..mcu_rows {
                        for mx in 0..mcu_cols {
                            if restart_interval > 0 && mcu_count > 0 && mcu_count.is_multiple_of(restart_interval) {
                                br.align_and_skip_rst();
                                prev_dc = [0; 3];
                                eobrun = 0;
                            }
                            mcu_count += 1;
                            for &ci in &scan_order {
                                let c = comps[ci];
                                for bv in 0..c.v {
                                    for bh in 0..c.h {
                                        let bidx = (my * c.v + bv) * c.stride_x + (mx * c.h + bh);
                                        let blk = &mut coeffs[ci][bidx];
                                        if is_progressive {
                                            decode_progressive_block(
                                                blk,
                                                &dc_huff[c.dc_t],
                                                &ac_huff[c.ac_t],
                                                &mut prev_dc[ci],
                                                &mut eobrun,
                                                ss,
                                                se,
                                                ah,
                                                al,
                                                &mut br,
                                            )?;
                                        } else {
                                            decode_sequential_block(
                                                blk,
                                                &dc_huff[c.dc_t],
                                                &ac_huff[c.ac_t],
                                                &mut prev_dc[ci],
                                                &mut br,
                                            )?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                scans_decoded += 1;
                pos = br.finish_scan();
            }
            _ => {}
        }
    }

    if scans_decoded == 0 || w == 0 || h == 0 || comps.is_empty() {
        return Err("incomplete JPEG stream".to_string());
    }

    // Reconstruct per-component sample planes via IDCT
    let cos = dct_cos_table();
    let mut planes: Vec<Vec<u8>> = Vec::with_capacity(comps.len());
    for (ci, c) in comps.iter().enumerate() {
        let mut plane = vec![0u8; c.comp_w * c.comp_h];
        for by in 0..c.blocks_y {
            for bx in 0..c.blocks_x {
                let pix = idct_block_i16(&coeffs[ci][by * c.stride_x + bx], &qtables[c.q], &cos);
                let y0 = by * 8;
                let x0 = bx * 8;
                let max_dy = (c.comp_h - y0).min(8);
                let max_dx = (c.comp_w - x0).min(8);
                for dy in 0..max_dy {
                    let dst = (y0 + dy) * c.comp_w + x0;
                    plane[dst..dst + max_dx].copy_from_slice(&pix[dy * 8..dy * 8 + max_dx]);
                }
            }
        }
        planes.push(plane);
    }

    let mut rgba = vec![255u8; w * h * 4];
    if comps.len() == 1 {
        let plane = &planes[0];
        for y in 0..h {
            let src_row = y * comps[0].comp_w;
            let dst_row = y * w * 4;
            for x in 0..w {
                let yv = plane[src_row + x];
                let o = dst_row + x * 4;
                rgba[o] = yv;
                rgba[o + 1] = yv;
                rgba[o + 2] = yv;
                rgba[o + 3] = 255;
            }
        }
    } else {
        let (c0, c1, c2) = (comps[0], comps[1], comps[2]);
        for y in 0..h {
            let sy0 = ((y * c0.v) / v_max).min(c0.comp_h - 1) * c0.comp_w;
            let sy1 = ((y * c1.v) / v_max).min(c1.comp_h - 1) * c1.comp_w;
            let sy2 = ((y * c2.v) / v_max).min(c2.comp_h - 1) * c2.comp_w;
            let dst_row = y * w * 4;
            for x in 0..w {
                let sx0 = ((x * c0.h) / h_max).min(c0.comp_w - 1);
                let sx1 = ((x * c1.h) / h_max).min(c1.comp_w - 1);
                let sx2 = ((x * c2.h) / h_max).min(c2.comp_w - 1);
                let yv = planes[0][sy0 + sx0] as f32;
                let cb = planes[1][sy1 + sx1] as f32 - 128.0;
                let cr = planes[2][sy2 + sx2] as f32 - 128.0;
                let o = dst_row + x * 4;
                rgba[o] = clamp_u8(yv + 1.402 * cr);
                rgba[o + 1] = clamp_u8(yv - 0.344136 * cb - 0.714136 * cr);
                rgba[o + 2] = clamp_u8(yv + 1.772 * cb);
                rgba[o + 3] = 255;
            }
        }
    }

    Ok((w as u32, h as u32, rgba))
}

// --- WebP: lossless VP8L via the shared built-in decoder; lossy/extended via lazy libwebp ---

pub fn decode_webp(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if let Some(chunk) = crate::vp8l::find_vp8l_chunk(bytes)? {
        return crate::vp8l::decode_vp8l_chunk(chunk);
    }
    // Lossy (VP8) or animated/extended WebP falls back to system libwebp if installed.
    crate::linux_dylib::libwebp_decode(bytes)
}

// --- Pure-Rust BMP Codec ---

pub fn decode_bmp(b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if b.len() < 26 || &b[0..2] != b"BM" {
        return Err("not a BMP file".to_string());
    }
    let data_off = u32::from_le_bytes([b[10], b[11], b[12], b[13]]) as usize;
    let dib_sz = u32::from_le_bytes([b[14], b[15], b[16], b[17]]) as usize;
    let (w, h, top_down, bpp, comp, pal_entries, masks) = if dib_sz == 12 {
        let w = u16::from_le_bytes([b[18], b[19]]) as usize;
        let h = u16::from_le_bytes([b[20], b[21]]) as usize;
        let bpp = u16::from_le_bytes([b[24], b[25]]) as usize;
        (w, h, false, bpp, 0u32, 0usize, [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0])
    } else if dib_sz >= 40 && b.len() >= 54 {
        let w_raw = i32::from_le_bytes([b[18], b[19], b[20], b[21]]);
        let h_raw = i32::from_le_bytes([b[22], b[23], b[24], b[25]]);
        if w_raw <= 0 || h_raw == 0 {
            return Err("invalid BMP dimensions".to_string());
        }
        let bpp = u16::from_le_bytes([b[28], b[29]]) as usize;
        let comp = u32::from_le_bytes([b[30], b[31], b[32], b[33]]);
        let clr_used = u32::from_le_bytes([b[46], b[47], b[48], b[49]]) as usize;
        let mut masks = if bpp == 16 {
            [0x7C00u32, 0x03E0, 0x001F, 0]
        } else {
            [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]
        };
        if (comp == 3 || comp == 6) && b.len() >= 66 {
            let mo = if dib_sz >= 52 { 54 } else { 14 + dib_sz };
            if mo + 12 <= b.len() {
                masks[0] = u32::from_le_bytes([b[mo], b[mo + 1], b[mo + 2], b[mo + 3]]);
                masks[1] = u32::from_le_bytes([b[mo + 4], b[mo + 5], b[mo + 6], b[mo + 7]]);
                masks[2] = u32::from_le_bytes([b[mo + 8], b[mo + 9], b[mo + 10], b[mo + 11]]);
                masks[3] = if (comp == 6 || dib_sz >= 56) && mo + 16 <= b.len() {
                    u32::from_le_bytes([b[mo + 12], b[mo + 13], b[mo + 14], b[mo + 15]])
                } else {
                    0
                };
            }
        }
        (w_raw as usize, h_raw.unsigned_abs() as usize, h_raw < 0, bpp, comp, clr_used, masks)
    } else {
        return Err("unsupported BMP header".to_string());
    };
    if comp != 0 && comp != 3 && comp != 6 {
        return Err(format!("unsupported BMP compression {comp}"));
    }
    check_alloc_bytes(w, h, 4)?;
    if data_off >= b.len() {
        return Err("truncated BMP pixel data".to_string());
    }

    let mut palette: Vec<[u8; 4]> = Vec::new();
    if bpp <= 8 {
        let step = if dib_sz == 12 { 3 } else { 4 };
        let p_start = 14 + dib_sz;
        // biClrUsed is untrusted: never loop past 2^bpp entries or past the bytes before the pixel data.
        let max_fit = data_off.min(b.len()).saturating_sub(p_start) / step;
        let count = if pal_entries > 0 { pal_entries } else { 1usize << bpp }
            .min(1usize << bpp)
            .min(max_fit);
        for i in 0..count {
            let o = p_start + i * step;
            if o + 3 <= b.len() {
                palette.push([b[o + 2], b[o + 1], b[o], 255]);
            }
        }
    }

    let row_stride = ((w * bpp).div_ceil(8) + 3) & !3;
    let mut rgba = vec![255u8; w * h * 4];
    let mut any_alpha_nz = false;

    let extract = |val: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let sh = mask.trailing_zeros();
        let max = (mask >> sh).max(1);
        let v = (val & mask) >> sh;
        if max == 255 { v as u8 } else { ((v * 255) / max) as u8 }
    };

    for row in 0..h {
        let src_row = data_off + row * row_stride;
        if src_row + (w * bpp).div_ceil(8) > b.len() {
            return Err("truncated BMP scanline".to_string());
        }
        let dst_y = if top_down { row } else { h - 1 - row };
        let dst_row = dst_y * w * 4;
        let sl = &b[src_row..];
        match bpp {
            32 => {
                for x in 0..w {
                    let o = x * 4;
                    let d = dst_row + x * 4;
                    if comp == 3 || comp == 6 {
                        let px = u32::from_le_bytes([sl[o], sl[o + 1], sl[o + 2], sl[o + 3]]);
                        rgba[d] = extract(px, masks[0]);
                        rgba[d + 1] = extract(px, masks[1]);
                        rgba[d + 2] = extract(px, masks[2]);
                        let a = if masks[3] != 0 { extract(px, masks[3]) } else { 255 };
                        if a != 0 { any_alpha_nz = true; }
                        rgba[d + 3] = a;
                    } else {
                        rgba[d] = sl[o + 2];
                        rgba[d + 1] = sl[o + 1];
                        rgba[d + 2] = sl[o];
                        let a = sl[o + 3];
                        if a != 0 { any_alpha_nz = true; }
                        rgba[d + 3] = a;
                    }
                }
            }
            24 => {
                for x in 0..w {
                    let o = x * 3;
                    let d = dst_row + x * 4;
                    rgba[d] = sl[o + 2];
                    rgba[d + 1] = sl[o + 1];
                    rgba[d + 2] = sl[o];
                    rgba[d + 3] = 255;
                }
            }
            16 => {
                for x in 0..w {
                    let px = u16::from_le_bytes([sl[x * 2], sl[x * 2 + 1]]) as u32;
                    let d = dst_row + x * 4;
                    rgba[d] = extract(px, masks[0]);
                    rgba[d + 1] = extract(px, masks[1]);
                    rgba[d + 2] = extract(px, masks[2]);
                    rgba[d + 3] = 255;
                }
            }
            8 | 4 | 1 => {
                let mask = ((1u16 << bpp) - 1) as u8;
                for x in 0..w {
                    let bit_pos = x * bpp;
                    let shift = 8 - bpp - (bit_pos & 7);
                    let idx = ((sl[bit_pos >> 3] >> shift) & mask) as usize;
                    let c = palette.get(idx).copied().unwrap_or([0, 0, 0, 255]);
                    let d = dst_row + x * 4;
                    rgba[d..d + 4].copy_from_slice(&c);
                }
            }
            _ => return Err(format!("unsupported {bpp}-bit BMP")),
        }
    }
    if bpp == 32 && !any_alpha_nz {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    Ok((w as u32, h as u32, rgba))
}

pub fn encode_bmp(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let (wu, hu) = (w as usize, h as usize);
    check_alloc_bytes(wu, hu, 4)?;
    let has_alpha = rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    let bpp: u16 = if has_alpha { 32 } else { 24 };
    let dib_sz: u32 = if has_alpha { 108 } else { 40 }; // BITMAPV4HEADER for alpha masks
    let hdr_sz = 14 + dib_sz as usize;
    let row_bytes = if has_alpha { wu * 4 } else { (wu * 3 + 3) & !3 };
    let img_bytes = row_bytes * hu;
    let file_size = hdr_sz + img_bytes;
    let mut out = Vec::with_capacity(file_size);
    // 14-byte BITMAPFILEHEADER
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(hdr_sz as u32).to_le_bytes());
    // DIB header (40B or 108B V4)
    out.extend_from_slice(&dib_sz.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&bpp.to_le_bytes());
    out.extend_from_slice(&(if has_alpha { 3u32 } else { 0u32 }).to_le_bytes()); // BI_BITFIELDS or BI_RGB
    out.extend_from_slice(&(img_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    if has_alpha {
        out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R mask
        out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G mask
        out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B mask
        out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // A mask
        out.extend_from_slice(b"BGRs"); // LCS_sRGB
        out.extend_from_slice(&[0u8; 48]); // endpoints + gamma
    }

    let pad = if has_alpha { 0 } else { row_bytes - wu * 3 };
    for y in (0..hu).rev() {
        let row = y * wu * 4;
        for x in 0..wu {
            let o = row + x * 4;
            out.push(rgba[o + 2]);
            out.push(rgba[o + 1]);
            out.push(rgba[o]);
            if has_alpha {
                out.push(rgba[o + 3]);
            }
        }
        out.resize(out.len() + pad, 0);
    }
    Ok(out)
}

// --- Pure-Rust GIF87a/89a Codec (LZW + RGB555 Median-Cut Quantization) ---

fn gif_lzw_decode(data: &[u8], min_cs: u8, expected: usize) -> Result<Vec<u8>, String> {
    if !(1..=8).contains(&min_cs) {
        return Err("invalid GIF LZW code size".to_string());
    }
    let clear = 1u16 << min_cs;
    let eoi = clear + 1;
    let mut code_size = (min_cs + 1) as u32;
    let mut next_code = eoi + 1;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    for i in 0..clear {
        suffix[i as usize] = i as u8;
    }

    let mut out = Vec::with_capacity(expected);
    let mut stack = Vec::with_capacity(256);
    let mut bit_buf = 0u32;
    let mut bits = 0u32;
    let mut pos = 0usize;
    let mut prev: Option<u16> = None;

    loop {
        while bits < code_size && pos < data.len() {
            bit_buf |= (data[pos] as u32) << bits;
            bits += 8;
            pos += 1;
        }
        if bits < code_size {
            break;
        }
        let code = (bit_buf & ((1u32 << code_size) - 1)) as u16;
        bit_buf >>= code_size;
        bits -= code_size;

        if code == clear {
            code_size = (min_cs + 1) as u32;
            next_code = eoi + 1;
            prev = None;
            continue;
        }
        if code == eoi {
            break;
        }
        let mut cur = code;
        
        stack.clear();
        if cur >= next_code {
            let Some(p) = prev else {
                return Err("corrupt GIF LZW stream".to_string());
            };
            // KwKwK case
            let mut k = p;
            while k >= clear {
                k = prefix[k as usize];
            }
            let fc = suffix[k as usize];
            stack.push(fc);
            cur = p;
        }
        while cur >= clear {
            stack.push(suffix[cur as usize]);
            cur = prefix[cur as usize];
            if stack.len() > 4096 {
                return Err("GIF LZW cycle".to_string());
            }
        }
        let first_byte = suffix[cur as usize];
        stack.push(first_byte);
        for &b in stack.iter().rev() {
            if out.len() < expected {
                out.push(b);
            }
        }
        if let Some(p) = prev
            && (next_code as usize) < 4096 {
                prefix[next_code as usize] = p;
                suffix[next_code as usize] = first_byte;
                next_code += 1;
                if next_code == (1u16 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        prev = Some(code);
        if out.len() >= expected {
            break;
        }
    }
    Ok(out)
}

pub fn decode_gif(b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if b.len() < 13 || (&b[0..6] != b"GIF87a" && &b[0..6] != b"GIF89a") {
        return Err("not a GIF file".to_string());
    }
    let w = u16::from_le_bytes([b[6], b[7]]) as usize;
    let h = u16::from_le_bytes([b[8], b[9]]) as usize;
    check_alloc_bytes(w, h, 4)?;
    let packed = b[10];
    let mut pos = 13usize;
    let mut gct: Vec<[u8; 3]> = Vec::new();
    if (packed & 0x80) != 0 {
        let n = 1usize << ((packed & 7) + 1);
        if pos + n * 3 > b.len() {
            return Err("truncated GIF global color table".to_string());
        }
        for i in 0..n {
            gct.push([b[pos + i * 3], b[pos + i * 3 + 1], b[pos + i * 3 + 2]]);
        }
        pos += n * 3;
    }

    let mut trans_idx: Option<u8> = None;
    let mut rgba = vec![0u8; w * h * 4];

    while pos < b.len() {
        let block = b[pos];
        pos += 1;
        match block {
            0x3B => break,
            0x21 => {
                if pos >= b.len() {
                    break;
                }
                let label = b[pos];
                pos += 1;
                if label == 0xF9 && pos + 5 <= b.len() && b[pos] == 4 {
                    let flags = b[pos + 1];
                    trans_idx = if (flags & 1) != 0 { Some(b[pos + 4]) } else { None };
                }
                // Skip sub-blocks
                while pos < b.len() {
                    let sz = b[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    pos = pos.saturating_add(sz);
                }
            }
            0x2C => {
                if pos + 9 > b.len() {
                    return Err("truncated GIF image descriptor".to_string());
                }
                let ix = u16::from_le_bytes([b[pos], b[pos + 1]]) as usize;
                let iy = u16::from_le_bytes([b[pos + 2], b[pos + 3]]) as usize;
                let iw = u16::from_le_bytes([b[pos + 4], b[pos + 5]]) as usize;
                let ih = u16::from_le_bytes([b[pos + 6], b[pos + 7]]) as usize;
                let ipacked = b[pos + 8];
                pos += 9;

                let mut lct: Vec<[u8; 3]> = Vec::new();
                if (ipacked & 0x80) != 0 {
                    let n = 1usize << ((ipacked & 7) + 1);
                    if pos + n * 3 > b.len() {
                        return Err("truncated GIF local color table".to_string());
                    }
                    for i in 0..n {
                        lct.push([b[pos + i * 3], b[pos + i * 3 + 1], b[pos + i * 3 + 2]]);
                    }
                    pos += n * 3;
                }
                let pal = if !lct.is_empty() { &lct } else { &gct };
                if pos >= b.len() {
                    return Err("truncated GIF LZW header".to_string());
                }
                let min_cs = b[pos];
                pos += 1;
                let mut lzw_data = Vec::new();
                while pos < b.len() {
                    let sz = b[pos] as usize;
                    pos += 1;
                    if sz == 0 {
                        break;
                    }
                    let end = (pos + sz).min(b.len());
                    lzw_data.extend_from_slice(&b[pos..end]);
                    pos = end;
                }
                let indices = gif_lzw_decode(&lzw_data, min_cs, iw * ih)?;
                let interlaced = (ipacked & 0x40) != 0;
                let mut src_row = 0usize;
                let passes: &[(usize, usize)] = if interlaced {
                    &[(0, 8), (4, 8), (2, 4), (1, 2)]
                } else {
                    &[(0, 1)]
                };
                for &(start_y, step_y) in passes {
                    let mut y = start_y;
                    while y < ih {
                        let dy = iy + y;
                        if dy < h {
                            let srow = src_row * iw;
                            let drow = dy * w * 4;
                            for x in 0..iw {
                                let dx = ix + x;
                                if dx < w && srow + x < indices.len() {
                                    let idx = indices[srow + x];
                                    if trans_idx == Some(idx) {
                                        continue;
                                    }
                                    let [r, g, bl] = pal.get(idx as usize).copied().unwrap_or([0, 0, 0]);
                                    let o = drow + dx * 4;
                                    rgba[o] = r;
                                    rgba[o + 1] = g;
                                    rgba[o + 2] = bl;
                                    rgba[o + 3] = 255;
                                }
                            }
                        }
                        src_row += 1;
                        y += step_y;
                    }
                }
                return Ok((w as u32, h as u32, rgba));
            }
            _ => break,
        }
    }
    Err("GIF contains no image frame".to_string())
}

fn gif_quantize(rgba: &[u8]) -> (Vec<[u8; 3]>, Vec<u8>, bool) {
    let npix = rgba.len() / 4;
    let has_trans = rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 128);
    let max_opaque = if has_trans { 255usize } else { 256usize };
    let base_idx = if has_trans { 1u8 } else { 0u8 };

    // Fast path: <= max_opaque exact unique colors (lossless for icons/UI)
    let mut exact_map: std::collections::HashMap<u32, u8> = std::collections::HashMap::new();
    let mut exact_pal: Vec<[u8; 3]> = if has_trans { vec![[0, 0, 0]] } else { Vec::new() };
    let mut too_many = false;
    for px in rgba.as_chunks::<4>().0 {
        if has_trans && px[3] < 128 {
            continue;
        }
        let key = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
        if let std::collections::hash_map::Entry::Vacant(e) = exact_map.entry(key) {
            if exact_pal.len() >= 256 {
                too_many = true;
                break;
            }
            let idx = exact_pal.len() as u8;
            e.insert(idx);
            exact_pal.push([px[0], px[1], px[2]]);
        }
    }
    if !too_many {
        let mut indices = Vec::with_capacity(npix);
        for px in rgba.as_chunks::<4>().0 {
            if has_trans && px[3] < 128 {
                indices.push(0);
            } else {
                let key = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
                indices.push(*exact_map.get(&key).unwrap_or(&base_idx));
            }
        }
        return (exact_pal, indices, has_trans);
    }

    // General path: RGB555 histogram median-cut quantization (O(1) pixel mapping)
    let mut counts = vec![0u32; 32768];
    let mut sum_r = vec![0u64; 32768];
    let mut sum_g = vec![0u64; 32768];
    let mut sum_b = vec![0u64; 32768];
    for px in rgba.as_chunks::<4>().0 {
        if has_trans && px[3] < 128 {
            continue;
        }
        let k = (((px[0] as usize) >> 3) << 10) | (((px[1] as usize) >> 3) << 5) | ((px[2] as usize) >> 3);
        counts[k] += 1;
        sum_r[k] += px[0] as u64;
        sum_g[k] += px[1] as u64;
        sum_b[k] += px[2] as u64;
    }

    let mut buckets: Vec<u16> = (0..32768u16).filter(|&k| counts[k as usize] > 0).collect();
    let mut boxes: Vec<(usize, usize)> = vec![(0, buckets.len())];

    while boxes.len() < max_opaque {
        // Pick box with largest channel range (and >1 bucket)
        let mut best_bi = None;
        let mut best_score = 0u32;
        let mut best_ch = 0u8;
        for (bi, &(s, e)) in boxes.iter().enumerate() {
            if e - s < 2 {
                continue;
            }
            let (mut r0, mut r1, mut g0, mut g1, mut b0, mut b1) = (31u8, 0u8, 31u8, 0u8, 31u8, 0u8);
            for &k in &buckets[s..e] {
                let r = ((k >> 10) & 31) as u8;
                let g = ((k >> 5) & 31) as u8;
                let bl = (k & 31) as u8;
                r0 = r0.min(r); r1 = r1.max(r);
                g0 = g0.min(g); g1 = g1.max(g);
                b0 = b0.min(bl); b1 = b1.max(bl);
            }
            let (dr, dg, db) = (r1 - r0, g1 - g0, b1 - b0);
            let (ch, range) = if dg >= dr && dg >= db {
                (1, dg)
            } else if dr >= db {
                (0, dr)
            } else {
                (2, db)
            };
            let score = (range as u32) * 16 + ((e - s) as u32).min(15);
            if range > 0 && score > best_score {
                best_score = score;
                best_bi = Some(bi);
                best_ch = ch;
            }
        }
        let Some(bi) = best_bi else { break };
        let (s, e) = boxes[bi];
        crate::cli::sort_by(&mut buckets[s..e], |&a, &b| {
            let key = |k: u16| match best_ch {
                0 => (k >> 10) & 31,
                1 => (k >> 5) & 31,
                _ => k & 31,
            };
            key(a).cmp(&key(b))
        });
        let total: u64 = buckets[s..e].iter().map(|&k| counts[k as usize] as u64).sum();
        let half = total / 2;
        let mut acc = 0u64;
        let mut mid = s + 1;
        for i in s..e - 1 {
            acc += counts[buckets[i] as usize] as u64;
            mid = i + 1;
            if acc >= half {
                break;
            }
        }
        boxes[bi] = (s, mid);
        boxes.push((mid, e));
    }

    let mut pal = if has_trans { vec![[0u8; 3]] } else { Vec::new() };
    let mut lut = vec![base_idx; 32768];
    for (s, e) in boxes {
        if s >= e {
            continue;
        }
        let idx = pal.len() as u8;
        let (mut sr, mut sg, mut sb, mut sc) = (0u64, 0u64, 0u64, 0u64);
        for &k in &buckets[s..e] {
            let ku = k as usize;
            lut[ku] = idx;
            sr += sum_r[ku];
            sg += sum_g[ku];
            sb += sum_b[ku];
            sc += counts[ku] as u64;
        }
        let c = sc.max(1);
        pal.push([(sr / c) as u8, (sg / c) as u8, (sb / c) as u8]);
    }

    let mut indices = Vec::with_capacity(npix);
    for px in rgba.as_chunks::<4>().0 {
        if has_trans && px[3] < 128 {
            indices.push(0);
        } else {
            let k = (((px[0] as usize) >> 3) << 10) | (((px[1] as usize) >> 3) << 5) | ((px[2] as usize) >> 3);
            indices.push(lut[k]);
        }
    }
    (pal, indices, has_trans)
}

fn gif_lzw_encode(indices: &[u8]) -> Vec<u8> {
    let min_cs = 8u8;
    let clear = 256u16;
    let eoi = 257u16;
    let mut raw = Vec::with_capacity(indices.len() / 2 + 32);
    let mut bit_buf = 0u32;
    let mut bits = 0u32;

    let mut emit = |code: u16, cs: u32, raw: &mut Vec<u8>| {
        bit_buf |= (code as u32) << bits;
        bits += cs;
        while bits >= 8 {
            raw.push((bit_buf & 0xFF) as u8);
            bit_buf >>= 8;
            bits -= 8;
        }
    };

    let mut code_size = (min_cs + 1) as u32;
    let mut next_code = eoi + 1;
    // Open-addressed hash table (size 8192) for (prefix << 8 | byte) -> code
    let mut keys = vec![u32::MAX; 8192];
    let mut vals = vec![0u16; 8192];

    emit(clear, code_size, &mut raw);
    if !indices.is_empty() {
        let mut prefix = indices[0] as u16;
        for &byte in &indices[1..] {
            let key = ((prefix as u32) << 8) | (byte as u32);
            let mut slot = ((key.wrapping_mul(2654435761)) >> 19) as usize & 8191;
            let mut found = None;
            while keys[slot] != u32::MAX {
                if keys[slot] == key {
                    found = Some(vals[slot]);
                    break;
                }
                slot = (slot + 1) & 8191;
            }
            if let Some(c) = found {
                prefix = c;
            } else {
                emit(prefix, code_size, &mut raw);
                if next_code < 4096 {
                    keys[slot] = key;
                    vals[slot] = next_code;
                    if next_code == (1u16 << code_size) && code_size < 12 {
                        code_size += 1;
                    }
                    next_code += 1;
                } else {
                    emit(clear, code_size, &mut raw);
                    keys.fill(u32::MAX);
                    code_size = (min_cs + 1) as u32;
                    next_code = eoi + 1;
                }
                prefix = byte as u16;
            }
        }
        emit(prefix, code_size, &mut raw);
    }
    emit(eoi, code_size, &mut raw);
    if bits > 0 {
        raw.push((bit_buf & 0xFF) as u8);
    }
    raw
}

pub fn encode_gif(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || w > 65535 || h > 65535 {
        return Err("GIF dimensions must be between 1 and 65535".to_string());
    }
    let (mut pal, indices, has_trans) = gif_quantize(rgba);
    pal.resize(256, [0, 0, 0]);
    let lzw = gif_lzw_encode(&indices);

    let mut out = Vec::with_capacity(800 + lzw.len());
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    out.push(0xF7); // GCT present, 8-bit color res, 256 entries (size=7)
    out.push(0); // bg index
    out.push(0); // pixel aspect
    for c in &pal {
        out.extend_from_slice(c);
    }
    if has_trans {
        // Graphic Control Extension: transparent index = 0
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00]);
    }
    // Image Descriptor
    out.push(0x2C);
    out.extend_from_slice(&[0, 0, 0, 0]); // left, top
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    out.push(0); // no LCT, not interlaced
    out.push(8); // LZW min code size
    for chunk in lzw.chunks(255) {
        out.push(chunk.len() as u8);
        out.extend_from_slice(chunk);
    }
    out.push(0x00); // block terminator
    out.push(0x3B); // GIF trailer
    Ok(out)
}

// --- Pure-Rust TIFF Codec (Uncompressed, LZW, Deflate) ---

fn tiff_lzw_decode(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    for i in 0..256u16 {
        suffix[i as usize] = i as u8;
    }
    let mut out = Vec::new();
    let mut stack = Vec::with_capacity(256);
    let mut bit_buf = 0u32;
    let mut bits = 0u32;
    let mut pos = 0usize;
    let mut code_size = 9u32;
    let mut next_code = 258u16;
    let mut prev: Option<u16> = None;

    loop {
        while bits < code_size && pos < data.len() {
            bit_buf = (bit_buf << 8) | data[pos] as u32;
            bits += 8;
            pos += 1;
        }
        if bits < code_size {
            break;
        }
        bits -= code_size;
        let code = ((bit_buf >> bits) & ((1u32 << code_size) - 1)) as u16;
        if code == 256 {
            code_size = 9;
            next_code = 258;
            prev = None;
            continue;
        }
        if code == 257 {
            break;
        }
        let mut cur = code;
        stack.clear();
        if cur >= next_code {
            let Some(p) = prev else {
                return Err("corrupt TIFF LZW stream".to_string());
            };
            let mut k = p;
            while k >= 256 {
                k = prefix[k as usize];
            }
            stack.push(suffix[k as usize]);
            cur = p;
        }
        while cur >= 256 {
            stack.push(suffix[cur as usize]);
            cur = prefix[cur as usize];
            if stack.len() > 4096 {
                return Err("TIFF LZW cycle".to_string());
            }
        }
        let first_byte = suffix[cur as usize];
        stack.push(first_byte);
        if out.len().saturating_add(stack.len()) > max_out {
            return Err("TIFF LZW strip exceeds allocation limit".to_string());
        }
        for &b in stack.iter().rev() {
            out.push(b);
        }
        if let Some(p) = prev
            && (next_code as usize) < 4096 {
                prefix[next_code as usize] = p;
                suffix[next_code as usize] = first_byte;
                next_code += 1;
                // TIFF 6.0 uses early-change LZW (code width increases 1 code early)
                if (next_code == 511 || next_code == 1023 || next_code == 2047) && code_size < 12 {
                    code_size += 1;
                }
            }
        prev = Some(code);
    }
    Ok(out)
}

pub fn decode_tiff(b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if b.len() < 8 {
        return Err("not a TIFF file".to_string());
    }
    let le = if &b[0..4] == b"II\x2A\x00" {
        true
    } else if &b[0..4] == b"MM\x00\x2A" {
        false
    } else {
        return Err("not a TIFF file".to_string());
    };
    let r16 = |o: usize| -> Result<u16, String> {
        if o + 2 > b.len() { return Err("truncated TIFF".to_string()); }
        Ok(if le { u16::from_le_bytes([b[o], b[o + 1]]) } else { u16::from_be_bytes([b[o], b[o + 1]]) })
    };
    let r32 = |o: usize| -> Result<u32, String> {
        if o + 4 > b.len() { return Err("truncated TIFF".to_string()); }
        Ok(if le { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) } else { u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) })
    };
    let read_vals = |typ: u16, cnt: usize, entry_off: usize| -> Result<Vec<u32>, String> {
        let esz = match typ { 1 => 1usize, 3 => 2, 4 => 4, _ => return Ok(Vec::new()) };
        let total = cnt.checked_mul(esz).ok_or_else(|| "TIFF tag overflow".to_string())?;
        let data_off = if total <= 4 { entry_off + 8 } else { r32(entry_off + 8)? as usize };
        if data_off.checked_add(total).is_none_or(|e| e > b.len()) {
            return Err("truncated TIFF tag data".to_string());
        }
        let mut vals = Vec::with_capacity(cnt);
        for i in 0..cnt {
            let o = data_off + i * esz;
            vals.push(match typ {
                1 => b[o] as u32,
                3 => r16(o)? as u32,
                _ => r32(o)?,
            });
        }
        Ok(vals)
    };

    let ifd = r32(4)? as usize;
    let n_entries = r16(ifd)? as usize;
    let mut w = 0usize;
    let mut h = 0usize;
    let mut bps: Vec<u16> = Vec::new();
    let mut compression = 1u32;
    let mut photo = 2u32;
    let mut strip_offsets: Vec<usize> = Vec::new();
    let mut strip_counts: Vec<usize> = Vec::new();
    let mut spp = 1usize;
    let mut rows_per_strip = 0usize;
    let mut planar = 1u32;
    let mut predictor = 1u32;
    let mut colormap: Vec<u16> = Vec::new();

    for i in 0..n_entries {
        let eo = ifd + 2 + i * 12;
        if eo + 12 > b.len() {
            return Err("truncated TIFF IFD".to_string());
        }
        let tag = r16(eo)?;
        let typ = r16(eo + 2)?;
        let cnt = r32(eo + 4)? as usize;
        match tag {
            256 => w = read_vals(typ, 1, eo)?.first().copied().unwrap_or(0) as usize,
            257 => h = read_vals(typ, 1, eo)?.first().copied().unwrap_or(0) as usize,
            258 => bps = read_vals(typ, cnt.min(8), eo)?.into_iter().map(|v| v as u16).collect(),
            259 => compression = read_vals(typ, 1, eo)?.first().copied().unwrap_or(1),
            262 => photo = read_vals(typ, 1, eo)?.first().copied().unwrap_or(2),
            273 => strip_offsets = read_vals(typ, cnt, eo)?.into_iter().map(|v| v as usize).collect(),
            277 => spp = read_vals(typ, 1, eo)?.first().copied().unwrap_or(1) as usize,
            278 => rows_per_strip = read_vals(typ, 1, eo)?.first().copied().unwrap_or(0) as usize,
            279 => strip_counts = read_vals(typ, cnt, eo)?.into_iter().map(|v| v as usize).collect(),
            284 => planar = read_vals(typ, 1, eo)?.first().copied().unwrap_or(1),
            317 => predictor = read_vals(typ, 1, eo)?.first().copied().unwrap_or(1),
            320 => colormap = read_vals(typ, cnt.min(768), eo)?.into_iter().map(|v| v as u16).collect(),
            _ => {}
        }
    }

    check_alloc_bytes(w, h, 4)?;
    if rows_per_strip == 0 || rows_per_strip > h {
        rows_per_strip = h;
    }
    if bps.is_empty() {
        bps = vec![8; spp.max(1)];
    }
    let sample_bits = bps[0];
    if sample_bits != 8 && sample_bits != 16 {
        return Err(format!("unsupported {sample_bits}-bit TIFF"));
    }
    if planar != 1 {
        return Err("unsupported planar TIFF".to_string());
    }
    if strip_offsets.is_empty() || strip_offsets.len() != strip_counts.len() {
        return Err("invalid TIFF strips".to_string());
    }
    let bytes_per_sample = (sample_bits / 8) as usize;
    let row_bytes = w
        .checked_mul(spp)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or_else(|| "TIFF row size overflow".to_string())?;
    let total_raw = check_alloc_bytes(row_bytes, h, 1)?;
    let mut raw = Vec::with_capacity(total_raw);

    for (si, (&off, &cnt)) in strip_offsets.iter().zip(strip_counts.iter()).enumerate() {
        if off.checked_add(cnt).is_none_or(|e| e > b.len()) {
            return Err("truncated TIFF strip".to_string());
        }
        let rows_in_strip = rows_per_strip.min(h.saturating_sub(si * rows_per_strip));
        let strip_max = (rows_in_strip * row_bytes).clamp(1024, MAX_IMAGE_BYTES);
        let src = &b[off..off + cnt];
        let mut dec = match compression {
            1 => src.to_vec(),
            5 => tiff_lzw_decode(src, strip_max + 4096)?,
            8 | 32946 => crate::linux_dylib::zlib_inflate_capped(src, 15, strip_max + 4096)?,
            c => return Err(format!("unsupported TIFF compression {c}")),
        };
        if predictor == 2 {
            for r in 0..rows_in_strip {
                let rs = r * row_bytes;
                if rs + row_bytes > dec.len() {
                    break;
                }
                if sample_bits == 8 {
                    for x in spp..row_bytes {
                        dec[rs + x] = dec[rs + x].wrapping_add(dec[rs + x - spp]);
                    }
                } else {
                    for x in spp..w * spp {
                        let o = rs + x * 2;
                        let po = rs + (x - spp) * 2;
                        let cur = if le { u16::from_le_bytes([dec[o], dec[o + 1]]) } else { u16::from_be_bytes([dec[o], dec[o + 1]]) };
                        let prv = if le { u16::from_le_bytes([dec[po], dec[po + 1]]) } else { u16::from_be_bytes([dec[po], dec[po + 1]]) };
                        let s = cur.wrapping_add(prv);
                        let bs = if le { s.to_le_bytes() } else { s.to_be_bytes() };
                        dec[o] = bs[0];
                        dec[o + 1] = bs[1];
                    }
                }
            }
        }
        let take = (rows_in_strip * row_bytes).min(dec.len());
        raw.extend_from_slice(&dec[..take]);
    }
    if raw.len() < h * row_bytes {
        return Err("truncated TIFF pixel data".to_string());
    }

    let get_s8 = |row_slice: &[u8], idx: usize| -> u8 {
        if sample_bits == 8 {
            row_slice[idx]
        } else {
            let o = idx * 2;
            let v = if le { u16::from_le_bytes([row_slice[o], row_slice[o + 1]]) } else { u16::from_be_bytes([row_slice[o], row_slice[o + 1]]) };
            (v >> 8) as u8
        }
    };

    let mut rgba = vec![255u8; w * h * 4];
    for y in 0..h {
        let sl = &raw[y * row_bytes..(y + 1) * row_bytes];
        let drow = y * w * 4;
        for x in 0..w {
            let base = x * spp;
            let d = drow + x * 4;
            match (photo, spp) {
                (0, 1) => {
                    let g = 255 - get_s8(sl, base);
                    rgba[d] = g; rgba[d + 1] = g; rgba[d + 2] = g; rgba[d + 3] = 255;
                }
                (1, 1) => {
                    let g = get_s8(sl, base);
                    rgba[d] = g; rgba[d + 1] = g; rgba[d + 2] = g; rgba[d + 3] = 255;
                }
                (0, 2) => {
                    let g = 255 - get_s8(sl, base);
                    rgba[d] = g; rgba[d + 1] = g; rgba[d + 2] = g; rgba[d + 3] = get_s8(sl, base + 1);
                }
                (1, 2) => {
                    let g = get_s8(sl, base);
                    rgba[d] = g; rgba[d + 1] = g; rgba[d + 2] = g; rgba[d + 3] = get_s8(sl, base + 1);
                }
                (2, 3) => {
                    rgba[d] = get_s8(sl, base);
                    rgba[d + 1] = get_s8(sl, base + 1);
                    rgba[d + 2] = get_s8(sl, base + 2);
                    rgba[d + 3] = 255;
                }
                (2, s) if s >= 4 => {
                    rgba[d] = get_s8(sl, base);
                    rgba[d + 1] = get_s8(sl, base + 1);
                    rgba[d + 2] = get_s8(sl, base + 2);
                    rgba[d + 3] = get_s8(sl, base + 3);
                }
                (3, 1) => {
                    let idx = get_s8(sl, base) as usize;
                    let n = colormap.len() / 3;
                    if idx < n {
                        rgba[d] = (colormap[idx] >> 8) as u8;
                        rgba[d + 1] = (colormap[n + idx] >> 8) as u8;
                        rgba[d + 2] = (colormap[2 * n + idx] >> 8) as u8;
                    }
                    rgba[d + 3] = 255;
                }
                _ => return Err(format!("unsupported TIFF photometric={photo} spp={spp}")),
            }
        }
    }
    Ok((w as u32, h as u32, rgba))
}

pub fn encode_tiff(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    check_alloc_bytes(w as usize, h as usize, 4)?;
    let (comp_code, payload): (u16, Vec<u8>) = match crate::linux_dylib::zlib_deflate(rgba, 1, 15) {
        Ok(z) => (8, z),
        Err(_) => (1, rgba.to_vec()),
    };
    // Layout: 8-byte header | payload | 8-byte BitsPerSample array [8,8,8,8] | IFD
    let payload_off = 8u32;
    let bps_off = payload_off + payload.len() as u32;
    let bps_pad = (4 - (bps_off & 3)) & 3;
    let bps_off = bps_off + bps_pad;
    let ifd_off = bps_off + 8;

    let mut out = Vec::with_capacity(ifd_off as usize + 2 + 10 * 12 + 4);
    out.extend_from_slice(b"II\x2A\x00");
    out.extend_from_slice(&ifd_off.to_le_bytes());
    out.extend_from_slice(&payload);
    out.resize(out.len() + bps_pad as usize, 0);
    for _ in 0..4 {
        out.extend_from_slice(&8u16.to_le_bytes());
    }

    let push_tag = |out: &mut Vec<u8>, tag: u16, typ: u16, cnt: u32, val: u32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&typ.to_le_bytes());
        out.extend_from_slice(&cnt.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    };
    // 10 sorted IFD entries (tag order required by TIFF 6.0 spec)
    out.extend_from_slice(&10u16.to_le_bytes());
    push_tag(&mut out, 256, 4, 1, w); // ImageWidth
    push_tag(&mut out, 257, 4, 1, h); // ImageLength
    push_tag(&mut out, 258, 3, 4, bps_off); // BitsPerSample = [8,8,8,8]
    push_tag(&mut out, 259, 3, 1, comp_code as u32); // Compression
    push_tag(&mut out, 262, 3, 1, 2); // PhotometricInterpretation = RGB
    push_tag(&mut out, 273, 4, 1, payload_off); // StripOffsets
    push_tag(&mut out, 277, 3, 1, 4); // SamplesPerPixel = 4
    push_tag(&mut out, 278, 4, 1, h); // RowsPerStrip
    push_tag(&mut out, 279, 4, 1, payload.len() as u32); // StripByteCounts
    push_tag(&mut out, 338, 3, 1, 2); // ExtraSamples = unassociated alpha
    out.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_caps_reject_oversized_headers() {
        // JPEG SOF0 claiming 30000x30000 (3.6 GiB RGBA)
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
        jpg.extend_from_slice(&30000u16.to_be_bytes());
        jpg.extend_from_slice(&30000u16.to_be_bytes());
        jpg.extend_from_slice(&[1, 1, 0x11, 0, 0xFF, 0xD9]);
        let err = decode_jpeg_baseline(&jpg).unwrap_err();
        assert!(err.contains("512 MiB"), "unexpected JPEG cap error: {err}");

    }

    #[test]
    fn jpeg_progressive_and_grayscale_2x2_and_vp8l_transforms() {
        // Test progressive JPEG and grayscale 2x2 JPEG using our fixtures if python3+PIL/cwebp exist
        let has_pil = std::process::Command::new("python3")
            .args(["-c", "import PIL"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !has_pil {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("dakun_img_ut_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let script = r#"
import os, sys, subprocess
from PIL import Image
tmp = sys.argv[1]
W, H = 25, 19
im = Image.new("RGB", (W, H))
for y in range(H):
    for x in range(W):
        im.putpixel((x, y), ((x*9)%256, (y*12)%256, ((x+y)*5)%256))
im.save(os.path.join(tmp, "prog.jpg"), format="JPEG", quality=92, progressive=True, subsampling=0)
im.convert("L").save(os.path.join(tmp, "gray.jpg"), format="JPEG", quality=92)
jb = bytearray(open(os.path.join(tmp, "gray.jpg"), "rb").read())
idx = jb.index(b"\xff\xc0")
jb[idx + 11] = 0x22
open(os.path.join(tmp, "gray22.jpg"), "wb").write(jb)
# Save a 64x64 gradient+palette PNG for cwebp if installed
big = Image.new("RGBA", (64, 64))
for y in range(64):
    for x in range(64):
        big.putpixel((x, y), ((x*4)%256, (y*4)%256, ((x+y)*2)%256, 255))
big.save(os.path.join(tmp, "big.png"))
"#;
        let st = std::process::Command::new("python3")
            .args(["-c", script, tmp.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(st.success());

        let (w, h, rgba) = decode_jpeg_baseline(&std::fs::read(tmp.join("prog.jpg")).unwrap()).unwrap();
        assert_eq!((w, h, rgba.len()), (25, 19, 25 * 19 * 4));

        let (w, h, rgba) = decode_jpeg_baseline(&std::fs::read(tmp.join("gray22.jpg")).unwrap()).unwrap();
        assert_eq!((w, h, rgba.len()), (25, 19, 25 * 19 * 4));

        if std::process::Command::new("cwebp")
            .args(["-quiet", "-lossless", "-z", "9", tmp.join("big.png").to_str().unwrap(), "-o", tmp.join("big.webp").to_str().unwrap()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            let wb = std::fs::read(tmp.join("big.webp")).unwrap();
            let (w, h, rgba) = decode_webp(&wb).unwrap();
            assert_eq!((w, h), (64, 64));
            assert_eq!(&rgba[0..4], &[0, 0, 0, 255]);
            let last = (63 * 64 + 63) * 4;
            assert_eq!(&rgba[last..last + 4], &[252, 252, 252, 255]);
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bmp_gif_tiff_roundtrip_and_caps() {
        let (w, h) = (16u32, 12u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 16) as u8, (y * 20) as u8, ((x + y) * 8) as u8, if x == 0 { 0 } else { 255 }]);
            }
        }
        // BMP round-trip (alpha + opaque)
        let bmp = encode_bmp(w, h, &rgba).unwrap();
        let (bw, bh, bd) = decode_bmp(&bmp).unwrap();
        assert_eq!((bw, bh, bd), (w, h, rgba.clone()));

        // GIF round-trip (exact palette since 16*12 = 192 <= 255 unique colors)
        let gif = encode_gif(w, h, &rgba).unwrap();
        assert!(gif.starts_with(b"GIF89a"));
        let (gw, gh, gd) = decode_gif(&gif).unwrap();
        assert_eq!((gw, gh), (w, h));
        assert_eq!(gd[3], 0); // transparent pixel preserved
        assert_eq!(&gd[4..8], &rgba[4..8]);

        // TIFF round-trip
        let tiff = encode_tiff(w, h, &rgba).unwrap();
        assert!(tiff.starts_with(b"II\x2A\x00"));
        let (tw, th, td) = decode_tiff(&tiff).unwrap();
        assert_eq!((tw, th, td), (w, h, rgba));

        // BMP cap (>512 MiB)
        let mut bomb = vec![0u8; 54];
        bomb[0..2].copy_from_slice(b"BM");
        bomb[10..14].copy_from_slice(&54u32.to_le_bytes());
        bomb[14..18].copy_from_slice(&40u32.to_le_bytes());
        bomb[18..22].copy_from_slice(&20000i32.to_le_bytes());
        bomb[22..26].copy_from_slice(&20000i32.to_le_bytes());
        bomb[28..30].copy_from_slice(&24u16.to_le_bytes());
        assert!(decode_bmp(&bomb).unwrap_err().contains("512 MiB"));
    }
}
