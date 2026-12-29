//! Self-contained ISO/IEC 18004 QR code encoder (Byte mode, Error Correction Level L, Versions 1..=25)
//! and uncompressed grayscale PNG writer. Zero external dependencies or subprocesses, so `hitl phone pair --qr`
//! works out of the box on any Mac installed via Homebrew without Xcode or Python.

use std::path::Path;

/// (ec_codewords_per_block, num_blocks) for Error Correction Level L, Versions 1..=25.
const EC_LEVEL_L: [(usize, usize); 25] = [
    (7, 1),   // v1
    (10, 1),  // v2
    (15, 1),  // v3
    (20, 1),  // v4
    (26, 1),  // v5
    (18, 2),  // v6
    (20, 2),  // v7
    (24, 2),  // v8
    (30, 2),  // v9
    (18, 4),  // v10
    (20, 4),  // v11
    (24, 4),  // v12
    (26, 4),  // v13
    (30, 4),  // v14
    (22, 6),  // v15
    (24, 6),  // v16
    (28, 6),  // v17
    (30, 6),  // v18
    (28, 7),  // v19
    (28, 8),  // v20
    (28, 8),  // v21
    (28, 9),  // v22
    (30, 9),  // v23
    (30, 10), // v24
    (26, 12), // v25
];

pub struct QrCode {
    pub size: usize,
    modules: Vec<bool>,
}

impl QrCode {
    pub fn is_dark(&self, x: isize, y: isize) -> bool {
        if x < 0 || y < 0 || x as usize >= self.size || y as usize >= self.size {
            return false;
        }
        self.modules[y as usize * self.size + x as usize]
    }

    /// Encodes `data` into the smallest QR code (Versions 1..=25, EC Level L).
    pub fn encode(data: &[u8]) -> Result<QrCode, String> {
        let mut chosen = None;
        for version in 1..=EC_LEVEL_L.len() {
            let total_cw = raw_data_modules(version) / 8;
            let (ec_per_block, blocks) = EC_LEVEL_L[version - 1];
            let data_cw = total_cw - ec_per_block * blocks;
            let count_bits = if version <= 9 { 8 } else { 16 };
            let needed_bits = 4 + count_bits + data.len() * 8;
            if needed_bits <= data_cw * 8 {
                chosen = Some((version, total_cw, data_cw, ec_per_block, blocks));
                break;
            }
        }
        let Some((version, total_cw, data_cw, ec_per_block, blocks)) = chosen else {
            return Err(format!("QR payload too large ({} bytes)", data.len()));
        };

        // 1. Build byte-mode data codewords.
        let mut bits = BitBuf::default();
        bits.push(0b0100, 4);
        bits.push(data.len() as u32, if version <= 9 { 8 } else { 16 });
        for &byte in data {
            bits.push(u32::from(byte), 8);
        }
        let cap_bits = data_cw * 8;
        let term = (cap_bits - bits.len()).min(4);
        bits.push(0, term);
        while bits.len() % 8 != 0 {
            bits.push(0, 1);
        }
        let mut pad = 0xECu32;
        while bits.len() < cap_bits {
            bits.push(pad, 8);
            pad = if pad == 0xEC { 0x11 } else { 0xEC };
        }
        let data_bytes = bits.bytes();
        debug_assert_eq!(data_bytes.len(), data_cw);

        // 2. Split into RS blocks, compute EC codewords, and interleave.
        let short_len = data_cw / blocks;
        let long_blocks = data_cw % blocks;
        let short_blocks = blocks - long_blocks;
        let generator = rs_generator(ec_per_block);
        let mut data_blocks: Vec<Vec<u8>> = Vec::with_capacity(blocks);
        let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(blocks);
        let mut offset = 0;
        for block in 0..blocks {
            let len = short_len + usize::from(block >= short_blocks);
            let slice = &data_bytes[offset..offset + len];
            offset += len;
            data_blocks.push(slice.to_vec());
            ec_blocks.push(rs_remainder(slice, &generator));
        }

        let mut codewords = Vec::with_capacity(total_cw);
        let max_data_len = short_len + usize::from(long_blocks > 0);
        for i in 0..max_data_len {
            for block in &data_blocks {
                if i < block.len() {
                    codewords.push(block[i]);
                }
            }
        }
        for i in 0..ec_per_block {
            for ec in &ec_blocks {
                codewords.push(ec[i]);
            }
        }
        debug_assert_eq!(codewords.len(), total_cw);

        // 3. Place function patterns and data bits.
        let size = 17 + 4 * version;
        let mut base = vec![false; size * size];
        let mut is_func = vec![false; size * size];
        draw_function_patterns(version, size, &mut base, &mut is_func);
        draw_codewords(size, &codewords, &mut base, &is_func);

        // 4. Evaluate all 8 masks and pick the one with minimum penalty.
        let mut best_modules = Vec::new();
        let mut best_penalty = u32::MAX;
        for mask in 0..8u8 {
            let mut candidate = base.clone();
            apply_mask(size, mask, &mut candidate, &is_func);
            draw_format_bits(size, mask, &mut candidate);
            let penalty = penalty_score(size, &candidate);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_modules = candidate;
            }
        }
        Ok(QrCode { size, modules: best_modules })
    }

    /// Renders the QR code for a terminal using Unicode half-blocks with black-on-white ANSI colors.
    pub fn to_terminal(&self) -> String {
        let quiet = 2isize;
        let total = self.size as isize + quiet * 2;
        let mut lines = Vec::new();
        let mut y = 0isize;
        while y < total {
            let mut row = String::from("\x1b[30;107m");
            for x in 0..total {
                let top = self.is_dark(x - quiet, y - quiet);
                let bot = y + 1 < total && self.is_dark(x - quiet, y + 1 - quiet);
                row.push(match (top, bot) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                });
            }
            row.push_str("\x1b[0m");
            lines.push(row);
            y += 2;
        }
        lines.join("\n")
    }

    /// Encodes the QR code as a crisp grayscale PNG (`scale` pixels per module, 4-module quiet zone).
    pub fn to_png(&self, scale: usize) -> Vec<u8> {
        let quiet = 4usize;
        let total = self.size + quiet * 2;
        let dim = total * scale;
        let mut raw = Vec::with_capacity(dim * (dim + 1));
        for py in 0..dim {
            raw.push(0); // PNG filter type 0 (None)
            let my = (py / scale) as isize - quiet as isize;
            for px in 0..dim {
                let mx = (px / scale) as isize - quiet as isize;
                raw.push(if self.is_dark(mx, my) { 0u8 } else { 255u8 });
            }
        }
        encode_grayscale_png(dim as u32, dim as u32, &raw)
    }
}

/// Renders `text` to a terminal QR string and optionally writes a PNG (mode 0600) to `png`.
pub fn render(text: &str, png: Option<&Path>) -> Result<String, String> {
    let qr = QrCode::encode(text.as_bytes())?;
    if let Some(path) = png {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(path, qr.to_png(10)).map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(qr.to_terminal())
}

// ------------------------------------------------------------------------------------------------ Bit buffer & GF(256)

#[derive(Default)]
struct BitBuf {
    data: Vec<u8>,
    bit_len: usize,
}

impl BitBuf {
    fn len(&self) -> usize {
        self.bit_len
    }

    fn push(&mut self, value: u32, count: usize) {
        for i in (0..count).rev() {
            if self.bit_len % 8 == 0 {
                self.data.push(0);
            }
            if (value >> i) & 1 != 0 {
                let last = self.data.len() - 1;
                self.data[last] |= 1 << (7 - (self.bit_len % 8));
            }
            self.bit_len += 1;
        }
    }

    fn bytes(self) -> Vec<u8> {
        self.data
    }
}

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0u8;
    for _ in 0..8 {
        if y & 1 != 0 {
            z ^= x;
        }
        let hi = x & 0x80;
        x <<= 1;
        if hi != 0 {
            x ^= 0x1D;
        }
        y >>= 1;
    }
    z
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn rs_remainder(data: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut rem = vec![0u8; generator.len()];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.rotate_left(1);
        let last = rem.len() - 1;
        rem[last] = 0;
        for (slot, &coeff) in rem.iter_mut().zip(generator) {
            *slot ^= gf_mul(coeff, factor);
        }
    }
    rem
}

// ------------------------------------------------------------------------------------------------ Matrix layout

fn alignment_positions(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let num = version / 7 + 2;
    let size = 17 + 4 * version;
    let step = if version == 32 { 26 } else { ((version * 4 + num * 2 + 1) / (num * 2 - 2)) * 2 };
    let mut result = vec![0usize; num];
    result[0] = 6;
    let mut pos = size - 7;
    for slot in result.iter_mut().skip(1).rev() {
        *slot = pos;
        pos -= step;
    }
    result
}

fn raw_data_modules(version: usize) -> usize {
    let size = 17 + 4 * version;
    let mut total = size * size - 3 * 64 - 2 * (size - 16) - 31;
    if version >= 2 {
        let num = version / 7 + 2;
        total -= (num * num - 3) * 25;
        total += (num - 2) * 10; // overlap of alignment patterns with timing patterns
    }
    if version >= 7 {
        total -= 36;
    }
    total
}

fn set_func(size: usize, modules: &mut [bool], is_func: &mut [bool], x: usize, y: usize, dark: bool) {
    modules[y * size + x] = dark;
    is_func[y * size + x] = true;
}

fn draw_finder(size: usize, modules: &mut [bool], is_func: &mut [bool], cx: isize, cy: isize) {
    for dy in -4..=4 {
        for dx in -4..=4 {
            let (x, y) = (cx + dx, cy + dy);
            if x >= 0 && y >= 0 && (x as usize) < size && (y as usize) < size {
                let dist = dx.abs().max(dy.abs());
                let dark = dist != 2 && dist != 4;
                set_func(size, modules, is_func, x as usize, y as usize, dark);
            }
        }
    }
}

fn draw_alignment(size: usize, modules: &mut [bool], is_func: &mut [bool], cx: usize, cy: usize) {
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let dark = dx.abs().max(dy.abs()) != 1;
            set_func(size, modules, is_func, (cx as isize + dx) as usize, (cy as isize + dy) as usize, dark);
        }
    }
}

fn draw_function_patterns(version: usize, size: usize, modules: &mut [bool], is_func: &mut [bool]) {
    // Timing patterns
    for i in 0..size {
        set_func(size, modules, is_func, 6, i, i % 2 == 0);
        set_func(size, modules, is_func, i, 6, i % 2 == 0);
    }
    // Finder patterns + separators
    draw_finder(size, modules, is_func, 3, 3);
    draw_finder(size, modules, is_func, size as isize - 4, 3);
    draw_finder(size, modules, is_func, 3, size as isize - 4);
    // Alignment patterns
    let positions = alignment_positions(version);
    for (i, &py) in positions.iter().enumerate() {
        for (j, &px) in positions.iter().enumerate() {
            let last = positions.len() - 1;
            if (i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0) {
                continue;
            }
            draw_alignment(size, modules, is_func, px, py);
        }
    }
    // Reserve format bits (written after masking) + dark module
    for i in 0..=8 {
        if i != 6 {
            set_func(size, modules, is_func, 8, i, false);
            set_func(size, modules, is_func, i, 8, false);
        }
    }
    for i in 0..8 {
        set_func(size, modules, is_func, size - 1 - i, 8, false);
        set_func(size, modules, is_func, 8, size - 1 - i, false);
    }
    set_func(size, modules, is_func, 8, size - 8, true);
    // Version information for v >= 7
    if version >= 7 {
        let mut rem = version as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
        }
        let bits = ((version as u32) << 12) | rem;
        for i in 0..18 {
            let dark = (bits >> i) & 1 != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_func(size, modules, is_func, a, b, dark);
            set_func(size, modules, is_func, b, a, dark);
        }
    }
}

fn draw_format_bits(size: usize, mask: u8, modules: &mut [bool]) {
    // EC level L format indicator = 0b01
    let data = (0b01u32 << 3) | u32::from(mask);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    let bits = ((data << 10) | rem) ^ 0x5412;
    let bit = |i: usize| (bits >> i) & 1 != 0;
    for i in 0..=5 {
        modules[i * size + 8] = bit(i);
    }
    modules[7 * size + 8] = bit(6);
    modules[8 * size + 8] = bit(7);
    modules[8 * size + 7] = bit(8);
    for i in 9..15 {
        modules[8 * size + (14 - i)] = bit(i);
    }
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
    modules[(size - 8) * size + 8] = true;
}

fn draw_codewords(size: usize, codewords: &[u8], modules: &mut [bool], is_func: &[bool]) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut right = size as isize - 1;
    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        for vert in 0..size {
            let upward = ((right + 1) & 2) == 0;
            let y = if upward { size - 1 - vert } else { vert };
            for j in 0..2 {
                let x = (right - j) as usize;
                let idx = y * size + x;
                if !is_func[idx] && bit_idx < total_bits {
                    modules[idx] = (codewords[bit_idx >> 3] >> (7 - (bit_idx & 7))) & 1 != 0;
                    bit_idx += 1;
                }
            }
        }
        right -= 2;
    }
}

fn apply_mask(size: usize, mask: u8, modules: &mut [bool], is_func: &[bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_func[idx] {
                continue;
            }
            let invert = match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => (x / 3 + y / 2) % 2 == 0,
                5 => (x * y) % 2 + (x * y) % 3 == 0,
                6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
                7 => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
                _ => false,
            };
            if invert {
                modules[idx] = !modules[idx];
            }
        }
    }
}

fn penalty_score(size: usize, modules: &[bool]) -> u32 {
    let at = |x: usize, y: usize| modules[y * size + x];
    let mut score = 0u32;
    // Rule 1: 5+ consecutive same-color modules in rows and columns.
    for y in 0..size {
        let (mut run_color, mut run_len) = (at(0, y), 1u32);
        for x in 1..size {
            if at(x, y) == run_color {
                run_len += 1;
                if run_len == 5 {
                    score += 3;
                } else if run_len > 5 {
                    score += 1;
                }
            } else {
                run_color = at(x, y);
                run_len = 1;
            }
        }
    }
    for x in 0..size {
        let (mut run_color, mut run_len) = (at(x, 0), 1u32);
        for y in 1..size {
            if at(x, y) == run_color {
                run_len += 1;
                if run_len == 5 {
                    score += 3;
                } else if run_len > 5 {
                    score += 1;
                }
            } else {
                run_color = at(x, y);
                run_len = 1;
            }
        }
    }
    // Rule 2: 2x2 same-color blocks.
    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = at(x, y);
            if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                score += 3;
            }
        }
    }
    // Rule 3: Finder-like 1:1:3:1:1 pattern with 4 light modules on either side.
    const P1: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
    const P2: [bool; 11] = [false, false, false, false, true, false, true, true, true, false, true];
    for y in 0..size {
        for x in 0..=size - 11 {
            if (0..11).all(|k| at(x + k, y) == P1[k]) || (0..11).all(|k| at(x + k, y) == P2[k]) {
                score += 40;
            }
        }
    }
    for x in 0..size {
        for y in 0..=size - 11 {
            if (0..11).all(|k| at(x, y + k) == P1[k]) || (0..11).all(|k| at(x, y + k) == P2[k]) {
                score += 40;
            }
        }
    }
    // Rule 4: Dark/light balance.
    let dark = modules.iter().filter(|&&m| m).count() as i64;
    let total = (size * size) as i64;
    let k = ((dark * 20 - total * 10).abs() + total - 1) / total - 1;
    score += (k.max(0) as u32) * 10;
    score
}

// ------------------------------------------------------------------------------------------------ Uncompressed Grayscale PNG

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut s1, mut s2) = (1u32, 0u32);
    for &byte in data {
        s1 = (s1 + u32::from(byte)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn encode_grayscale_png(width: u32, height: u32, scanlines: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]); // 8-bit grayscale
    png_chunk(&mut out, b"IHDR", &ihdr);

    // Zlib stream with uncompressed DEFLATE stored blocks (max 65535 bytes each).
    let mut zlib = Vec::with_capacity(scanlines.len() + 64);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = if scanlines.is_empty() { vec![&[][..]] } else { scanlines.chunks(65535).collect() };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = u8::from(idx + 1 == chunks.len());
        zlib.push(is_last); // BFINAL=is_last, BTYPE=00 (stored)
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(scanlines).to_be_bytes());
    png_chunk(&mut out, b"IDAT", &zlib);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_short_and_long_pairing_links_into_valid_png_and_terminal_qr() {
        for payload in ["hitl://pair#eyJ0ZXN0IjoxfQ", &format!("hitl://pair#{}", "A".repeat(480))] {
            let qr = QrCode::encode(payload.as_bytes()).unwrap();
            assert!(qr.size >= 21 && (qr.size - 17) % 4 == 0);
            let term = qr.to_terminal();
            assert!(term.contains('█') && term.contains("\x1b[30;107m"));
            let png = qr.to_png(4);
            assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
            assert!(png.ends_with(b"IEND\xAE\x42\x60\x82"));
        }
    }

    #[test]
    fn raw_module_count_matches_actual_non_function_modules_for_every_version() {
        for version in 1..=EC_LEVEL_L.len() {
            let size = 17 + 4 * version;
            let mut modules = vec![false; size * size];
            let mut is_func = vec![false; size * size];
            draw_function_patterns(version, size, &mut modules, &mut is_func);
            let free = is_func.iter().filter(|&&f| !f).count();
            assert_eq!(free, raw_data_modules(version), "version {version}");
        }
    }
}
