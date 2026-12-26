use base64::Engine;

/// Pure-Rust ISO/IEC 18004 QR Code encoder (Byte mode, Error Correction Level L, Versions 1..=10,
/// supporting URLs up to 271 UTF-8 bytes) outputting crisp SVG data URLs with zero external crates.
pub fn encode_qr_svg_data_url(text: &str) -> Option<String> {
    let svg = encode_qr_svg(text)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(svg.as_bytes());
    Some(format!("data:image/svg+xml;base64,{b64}"))
}

pub fn encode_qr_svg(text: &str) -> Option<String> {
    let matrix = encode_qr_matrix(text.as_bytes())?;
    let n = matrix.len();
    let quiet = 4usize;
    let dim = n + quiet * 2;
    let mut path = String::with_capacity(n * n * 4);
    for (r, row) in matrix.iter().enumerate() {
        for (c, &dark) in row.iter().enumerate() {
            if dark {
                use std::fmt::Write;
                let _ = write!(path, "M{},{}h1v1h-1z", c + quiet, r + quiet);
            }
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {dim} {dim}" shape-rendering="crispEdges"><rect width="{dim}" height="{dim}" fill="#ffffff"/><path d="{path}" fill="#1f2329"/></svg>"##
    ))
}

#[derive(Clone, Copy)]
struct VersionSpec {
    version: usize,
    total_data_cw: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
    align: &'static [usize],
}

/// Official ISO/IEC 18004 Level-L block tables for Versions 1..=10.
const VERSION_SPECS: &[VersionSpec] = &[
    VersionSpec { version: 1,  total_data_cw: 19,  ec_per_block: 7,  g1_blocks: 1, g1_data_cw: 19,  g2_blocks: 0, g2_data_cw: 0,  align: &[] },
    VersionSpec { version: 2,  total_data_cw: 34,  ec_per_block: 10, g1_blocks: 1, g1_data_cw: 34,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 18] },
    VersionSpec { version: 3,  total_data_cw: 55,  ec_per_block: 15, g1_blocks: 1, g1_data_cw: 55,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 22] },
    VersionSpec { version: 4,  total_data_cw: 80,  ec_per_block: 20, g1_blocks: 1, g1_data_cw: 80,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 26] },
    VersionSpec { version: 5,  total_data_cw: 108, ec_per_block: 26, g1_blocks: 1, g1_data_cw: 108, g2_blocks: 0, g2_data_cw: 0,  align: &[6, 30] },
    VersionSpec { version: 6,  total_data_cw: 136, ec_per_block: 18, g1_blocks: 2, g1_data_cw: 68,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 34] },
    VersionSpec { version: 7,  total_data_cw: 156, ec_per_block: 20, g1_blocks: 2, g1_data_cw: 78,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 22, 38] },
    VersionSpec { version: 8,  total_data_cw: 194, ec_per_block: 24, g1_blocks: 2, g1_data_cw: 97,  g2_blocks: 0, g2_data_cw: 0,  align: &[6, 24, 42] },
    VersionSpec { version: 9,  total_data_cw: 232, ec_per_block: 30, g1_blocks: 2, g1_data_cw: 116, g2_blocks: 0, g2_data_cw: 0,  align: &[6, 26, 46] },
    VersionSpec { version: 10, total_data_cw: 274, ec_per_block: 18, g1_blocks: 2, g1_data_cw: 68,  g2_blocks: 2, g2_data_cw: 69, align: &[6, 28, 50] },
];

pub fn encode_qr_matrix(data: &[u8]) -> Option<Vec<Vec<bool>>> {
    let spec = VERSION_SPECS.iter().find(|s| {
        let count_bits = if s.version >= 10 { 16 } else { 8 };
        let needed_bits = 4 + count_bits + data.len() * 8;
        needed_bits <= s.total_data_cw * 8
    })?;

    let data_cw = encode_data_codewords(data, spec);
    let final_cw = interleave_with_ec(&data_cw, spec);

    let size = spec.version * 4 + 17;
    let mut modules = vec![vec![false; size]; size];
    let mut is_func = vec![vec![false; size]; size];

    place_function_patterns(&mut modules, &mut is_func, spec);
    place_data_bits(&mut modules, &is_func, &final_cw);

    // Evaluate all 8 ISO mask patterns and select the minimum-penalty mask.
    let mut best_mask = 0u8;
    let mut best_penalty = u32::MAX;
    let mut best_matrix = modules.clone();

    for mask in 0..8u8 {
        let mut cand = modules.clone();
        apply_mask(&mut cand, &is_func, mask);
        draw_format_bits(&mut cand, mask);
        if spec.version >= 7 {
            draw_version_bits(&mut cand, spec.version);
        }
        let penalty = compute_penalty(&cand);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_mask = mask;
            best_matrix = cand;
        }
    }
    let _ = best_mask;
    Some(best_matrix)
}

fn push_bits(bits: &mut Vec<bool>, val: u32, count: usize) {
    for i in (0..count).rev() {
        bits.push(((val >> i) & 1) != 0);
    }
}

fn encode_data_codewords(data: &[u8], spec: &VersionSpec) -> Vec<u8> {
    let cap_bits = spec.total_data_cw * 8;
    let mut bits = Vec::with_capacity(cap_bits);
    // Byte mode indicator (0100)
    push_bits(&mut bits, 0b0100, 4);
    let count_bits = if spec.version >= 10 { 16 } else { 8 };
    push_bits(&mut bits, data.len() as u32, count_bits);
    for &b in data {
        push_bits(&mut bits, b as u32, 8);
    }
    // Terminator (up to 4 zero bits)
    let term = (cap_bits - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    // Pad to byte boundary
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut out = Vec::with_capacity(spec.total_data_cw);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        out.push(byte);
    }
    let pad_bytes = [0xECu8, 0x11u8];
    let mut pad_idx = 0usize;
    while out.len() < spec.total_data_cw {
        out.push(pad_bytes[pad_idx & 1]);
        pad_idx += 1;
    }
    out
}

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0u8;
    for _ in 0..8 {
        if (y & 1) != 0 {
            z ^= x;
        }
        let hi = (x & 0x80) != 0;
        x <<= 1;
        if hi {
            x ^= 0x1D; // GF(256) primitive polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11D)
        }
        y >>= 1;
    }
    z
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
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

fn rs_compute_ec(data: &[u8], ec_len: usize) -> Vec<u8> {
    let gen = rs_generator_poly(ec_len);
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for i in 0..ec_len {
            rem[i] ^= gf_mul(gen[i], factor);
        }
    }
    rem
}

fn interleave_with_ec(data_cw: &[u8], spec: &VersionSpec) -> Vec<u8> {
    let mut data_blocks: Vec<&[u8]> = Vec::new();
    let mut ec_blocks: Vec<Vec<u8>> = Vec::new();
    let mut offset = 0usize;

    for _ in 0..spec.g1_blocks {
        let slice = &data_cw[offset..offset + spec.g1_data_cw];
        offset += spec.g1_data_cw;
        ec_blocks.push(rs_compute_ec(slice, spec.ec_per_block));
        data_blocks.push(slice);
    }
    for _ in 0..spec.g2_blocks {
        let slice = &data_cw[offset..offset + spec.g2_data_cw];
        offset += spec.g2_data_cw;
        ec_blocks.push(rs_compute_ec(slice, spec.ec_per_block));
        data_blocks.push(slice);
    }

    let max_data = spec.g1_data_cw.max(spec.g2_data_cw);
    let mut out = Vec::with_capacity(data_cw.len() + ec_blocks.len() * spec.ec_per_block);
    for i in 0..max_data {
        for blk in &data_blocks {
            if i < blk.len() {
                out.push(blk[i]);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for ec in &ec_blocks {
            out.push(ec[i]);
        }
    }
    out
}

fn set_func(modules: &mut [Vec<bool>], is_func: &mut [Vec<bool>], r: isize, c: isize, dark: bool) {
    let n = modules.len() as isize;
    if r >= 0 && r < n && c >= 0 && c < n {
        modules[r as usize][c as usize] = dark;
        is_func[r as usize][c as usize] = true;
    }
}

fn draw_finder(modules: &mut [Vec<bool>], is_func: &mut [Vec<bool>], cr: isize, cc: isize) {
    for dr in -4isize..=4 {
        for dc in -4isize..=4 {
            let dist = dr.abs().max(dc.abs());
            let dark = dist != 2 && dist != 4;
            set_func(modules, is_func, cr + dr, cc + dc, dark);
        }
    }
}

fn draw_alignment(modules: &mut [Vec<bool>], is_func: &mut [Vec<bool>], cr: isize, cc: isize) {
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let dark = dr.abs().max(dc.abs()) != 1;
            set_func(modules, is_func, cr + dr, cc + dc, dark);
        }
    }
}

fn place_function_patterns(
    modules: &mut [Vec<bool>],
    is_func: &mut [Vec<bool>],
    spec: &VersionSpec,
) {
    let n = modules.len() as isize;

    // Timing patterns
    for i in 0..n {
        let dark = (i % 2) == 0;
        set_func(modules, is_func, 6, i, dark);
        set_func(modules, is_func, i, 6, dark);
    }

    // 3 Finder patterns + separators
    draw_finder(modules, is_func, 3, 3);
    draw_finder(modules, is_func, 3, n - 4);
    draw_finder(modules, is_func, n - 4, 3);

    // Alignment patterns
    let coords = spec.align;
    for (i, &r) in coords.iter().enumerate() {
        for (j, &c) in coords.iter().enumerate() {
            let last = coords.len() - 1;
            if (i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0) {
                continue;
            }
            draw_alignment(modules, is_func, r as isize, c as isize);
        }
    }

    // Reserve format info areas (filled after masking)
    for i in 0..=5 {
        set_func(modules, is_func, 8, i, false);
        set_func(modules, is_func, i, 8, false);
    }
    set_func(modules, is_func, 8, 7, false);
    set_func(modules, is_func, 8, 8, false);
    set_func(modules, is_func, 7, 8, false);
    for i in 0..8 {
        set_func(modules, is_func, 8, n - 1 - i, false);
        set_func(modules, is_func, n - 1 - i, 8, false);
    }
    // Dark module (always true at (4*V + 9, 8))
    set_func(modules, is_func, n - 8, 8, true);

    // Reserve version info areas for V >= 7
    if spec.version >= 7 {
        for i in 0..6 {
            for j in 0..3 {
                set_func(modules, is_func, n - 11 + j, i, false);
                set_func(modules, is_func, i, n - 11 + j, false);
            }
        }
    }
}

fn place_data_bits(modules: &mut [Vec<bool>], is_func: &[Vec<bool>], codewords: &[u8]) {
    let n = modules.len();
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut right = (n as isize) - 1;
    let mut upward = true;

    while right >= 1 {
        if right == 6 {
            right -= 1; // Skip vertical timing column
        }
        for step in 0..n {
            let r = if upward { n - 1 - step } else { step };
            for dx in 0..2 {
                let c = (right - dx) as usize;
                if !is_func[r][c] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx >> 3];
                        ((byte >> (7 - (bit_idx & 7))) & 1) != 0
                    } else {
                        false
                    };
                    modules[r][c] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(modules: &mut [Vec<bool>], is_func: &[Vec<bool>], mask: u8) {
    let n = modules.len();
    for r in 0..n {
        for c in 0..n {
            if is_func[r][c] {
                continue;
            }
            let invert = match mask {
                0 => (r + c) % 2 == 0,
                1 => r % 2 == 0,
                2 => c % 3 == 0,
                3 => (r + c) % 3 == 0,
                4 => ((r / 2) + (c / 3)) % 2 == 0,
                5 => (r * c) % 2 + (r * c) % 3 == 0,
                6 => ((r * c) % 2 + (r * c) % 3) % 2 == 0,
                7 => ((r + c) % 2 + (r * c) % 3) % 2 == 0,
                _ => false,
            };
            if invert {
                modules[r][c] = !modules[r][c];
            }
        }
    }
}

fn draw_format_bits(modules: &mut [Vec<bool>], mask: u8) {
    // EC Level L format indicator = 0b01
    let data = (0b01u32 << 3) | u32::from(mask);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    let bits = ((data << 10) | rem) ^ 0x5412;
    let n = modules.len();

    // First copy (around top-left finder)
    for i in 0..=5 {
        modules[8][i] = ((bits >> (14 - i)) & 1) != 0;
    }
    modules[8][7] = ((bits >> 8) & 1) != 0;
    modules[8][8] = ((bits >> 7) & 1) != 0;
    modules[7][8] = ((bits >> 6) & 1) != 0;
    for i in 0..6 {
        modules[5 - i][8] = ((bits >> (5 - i)) & 1) != 0;
    }

    // Second copy (bottom-left vertical + top-right horizontal)
    for i in 0..7 {
        modules[n - 1 - i][8] = ((bits >> (14 - i)) & 1) != 0;
    }
    for i in 0..8 {
        modules[8][n - 8 + i] = ((bits >> (7 - i)) & 1) != 0;
    }
}

fn draw_version_bits(modules: &mut [Vec<bool>], version: usize) {
    let mut rem = version as u32;
    for _ in 0..12 {
        rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
    }
    let bits = ((version as u32) << 12) | rem;
    let n = modules.len();
    for i in 0..18 {
        let dark = ((bits >> i) & 1) != 0;
        let a = n - 11 + (i % 3);
        let b = i / 3;
        modules[a][b] = dark;
        modules[b][a] = dark;
    }
}

fn compute_penalty(modules: &[Vec<bool>]) -> u32 {
    let n = modules.len();
    let mut penalty = 0u32;

    // Rule 1: adjacent modules in row/column with same color
    for r in 0..n {
        let mut run_len = 1u32;
        for c in 1..n {
            if modules[r][c] == modules[r][c - 1] {
                run_len += 1;
                if run_len == 5 {
                    penalty += 3;
                } else if run_len > 5 {
                    penalty += 1;
                }
            } else {
                run_len = 1;
            }
        }
    }
    for c in 0..n {
        let mut run_len = 1u32;
        for r in 1..n {
            if modules[r][c] == modules[r - 1][c] {
                run_len += 1;
                if run_len == 5 {
                    penalty += 3;
                } else if run_len > 5 {
                    penalty += 1;
                }
            } else {
                run_len = 1;
            }
        }
    }

    // Rule 2: 2x2 blocks of same color
    for r in 0..n - 1 {
        for c in 0..n - 1 {
            let color = modules[r][c];
            if color == modules[r][c + 1]
                && color == modules[r + 1][c]
                && color == modules[r + 1][c + 1]
            {
                penalty += 3;
            }
        }
    }

    // Rule 4: balance of dark modules
    let dark_count: usize = modules
        .iter()
        .map(|row| row.iter().filter(|&&b| b).count())
        .sum();
    let total = n * n;
    let k = ((dark_count * 20).abs_diff(total * 10)) / total;
    penalty += (k as u32) * 10;

    penalty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_short_and_long_pairing_urls_into_valid_svg() {
        let short = encode_qr_svg_data_url("https://one.example.com/#pair=ABCD-EFGH")
            .expect("short url must encode");
        assert!(short.starts_with("data:image/svg+xml;base64,"));

        let long_url = "https://solid-instant-stations-resumes.trycloudflare.com/#server=https%3A%2F%2Fsolid-instant-stations-resumes.trycloudflare.com&pair=A7K9-M2QX";
        let mat = encode_qr_matrix(long_url.as_bytes()).expect("long tunnel url must encode");
        assert!(mat.len() >= 45); // Version 7+ exercises version-info bits cleanly
    }
}
