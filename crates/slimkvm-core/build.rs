use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=res/slimkvm.rc");
    println!("cargo::rerun-if-changed=res/slimkvm.manifest");
    println!("cargo::rerun-if-changed=res/resource.h");
    println!("cargo::rerun-if-changed=res/icons/tray_gray.ico");
    println!("cargo::rerun-if-changed=res/icons/tray_green.ico");
    println!("cargo::rerun-if-changed=res/icons/tray_blue.ico");
    println!("cargo::rerun-if-changed=res/icons/tray_red.ico");
    println!("cargo::rerun-if-changed=webui/index.html");

    // Minify whitespace/comments & compress single-file Web UI at build time into RFC 1952 gzip
    let html_raw = fs::read_to_string("webui/index.html").expect("Failed to read webui/index.html");
    let html = minify_html_lines(&html_raw);
    let gz = gzip_compress(html.as_bytes());
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("webui.html.gz"), &gz).expect("Failed to write webui.html.gz");

    embed_resource::compile_for("res/slimkvm.rc", ["slimkvm"], embed_resource::NONE)
        .manifest_required()
        .expect("Failed to compile Win32 resources");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        let flags = [
            "/NODEFAULTLIB",
            "/ENTRY:mainCRTStartup",
            "/SUBSYSTEM:WINDOWS",
            "/OPT:REF",
            "/OPT:ICF",
            "/DEBUG:NONE",
            "/MERGE:.rdata=.text",
            "/DYNAMICBASE",
            "/NXCOMPAT",
            "/HIGHENTROPYVA",
            "kernel32.lib",
            "user32.lib",
            "gdi32.lib",
            "shell32.lib",
            "ole32.lib",
            "ws2_32.lib",
            "iphlpapi.lib",
            "bcrypt.lib",
            "crypt32.lib",
            "cabinet.lib",
            "advapi32.lib",
            "comctl32.lib",
        ];
        for flag in flags {
            println!("cargo::rustc-link-arg-bin=slimkvm={flag}");
        }
    }
}

// ---------- Zero-dependency RFC 1952 gzip + RFC 1951 Fixed-Huffman LZ77 compressor ----------

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u32,
    bit_cnt: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn write_bits(&mut self, val: u32, n: u8) {
        self.bit_buf |= val << self.bit_cnt;
        self.bit_cnt += n;
        while self.bit_cnt >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_cnt -= 8;
        }
    }

    fn write_rev_bits(&mut self, val: u32, n: u8) {
        let mut rev = 0u32;
        for i in 0..n {
            if (val >> (n - 1 - i)) & 1 != 0 {
                rev |= 1 << i;
            }
        }
        self.write_bits(rev, n);
    }

    fn flush(mut self) -> Vec<u8> {
        if self.bit_cnt > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
        }
        self.out
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn hash3(data: &[u8], i: usize) -> usize {
    let v = (data[i] as usize) | ((data[i + 1] as usize) << 8) | ((data[i + 2] as usize) << 16);
    ((v.wrapping_mul(0x1E35_A7BD)) >> 18) & 0x3FFF
}

fn minify_html_lines(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_style = false;
    let mut in_script = false;
    for line in src.lines() {
        let mut t = line.trim();
        if t.is_empty() || t.starts_with("//") || (t.starts_with("<!--") && t.ends_with("-->")) {
            continue;
        }
        if t.starts_with("<style") {
            in_style = true;
        } else if t.starts_with("<script") {
            in_script = true;
        }
        // Strip full-line CSS /* ... */ comments
        if in_style && t.starts_with("/*") && t.ends_with("*/") {
            continue;
        }
        if in_style && !t.starts_with('<') {
            // Safe CSS join without newlines
            out.push_str(t);
        } else if !in_script {
            // HTML markup outside <script>: no newline needed between tags
            if !out.is_empty() && !out.ends_with('>') && !t.starts_with('<') {
                out.push(' ');
            }
            out.push_str(t);
        } else {
            // Inside <script>: preserve '\n' for JS ASI safety
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(t);
        }
        if t.contains("</style>") {
            in_style = false;
        } else if t.contains("</script>") {
            in_script = false;
        }
        let _ = &mut t;
    }
    out
}

fn find_best_match(
    input: &[u8],
    pos: usize,
    head: &[u32],
    prev: &[u32],
    cur_start: u32,
) -> (usize, usize) {
    const WIN_MASK: usize = 32767;
    let n = input.len();
    let max_l = (n - pos).min(258);
    if max_l < 3 {
        return (0, 0);
    }
    let mut best_len = 0usize;
    let mut best_dist = 0usize;
    let mut cur = cur_start;
    let mut steps = 0usize;
    while cur != u32::MAX && steps < 512 {
        let cpos = cur as usize;
        let dist = pos - cpos;
        if dist == 0 || dist >= 32768 {
            break;
        }
        if best_len < max_l && input[cpos + best_len] == input[pos + best_len] {
            let mut l = 0;
            while l < max_l && input[cpos + l] == input[pos + l] {
                l += 1;
            }
            if l >= 3 && l > best_len {
                best_len = l;
                best_dist = dist;
                if l == max_l {
                    break;
                }
            }
        }
        cur = prev[cpos & WIN_MASK];
        steps += 1;
    }
    let _ = head;
    (best_len, best_dist)
}

enum Token {
    Lit(u8),
    Match {
        len_sym: u16,
        len_ebits: u8,
        len_eval: u16,
        dist_sym: u16,
        dist_ebits: u8,
        dist_eval: u16,
    },
}

/// Build length-limited canonical Huffman bit lengths (max_bits <= 15) using tree merge + Kraft balancing.
fn build_huffman_lengths(freqs: &[u32], max_bits: u8) -> Vec<u8> {
    let n = freqs.len();
    let mut active: Vec<(u64, usize)> = freqs
        .iter()
        .enumerate()
        .filter(|&(_, &f)| f > 0)
        .map(|(i, &f)| (f as u64, i))
        .collect();
    let mut lens = vec![0u8; n];
    if active.is_empty() {
        return lens;
    }
    if active.len() == 1 {
        lens[active[0].1] = 1;
        return lens;
    }

    // Standard Huffman tree construction in flat arena
    let mut left: Vec<i32> = vec![-1; n];
    let mut right: Vec<i32> = vec![-1; n];
    let mut nodes: Vec<(u64, usize)> = active.clone();
    while nodes.len() > 1 {
        nodes.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let (f1, i1) = nodes.pop().unwrap();
        let (f2, i2) = nodes.pop().unwrap();
        let parent = left.len();
        left.push(i1 as i32);
        right.push(i2 as i32);
        nodes.push((f1 + f2, parent));
    }
    let root = nodes[0].1;
    let mut stack = vec![(root, 0u8)];
    while let Some((idx, d)) = stack.pop() {
        if idx < n {
            lens[idx] = d.max(1);
        } else {
            stack.push((left[idx] as usize, d + 1));
            stack.push((right[idx] as usize, d + 1));
        }
    }

    // Clamp to max_bits and restore exact Kraft equality: sum(2^(max_bits - L)) == 2^max_bits
    let mut overflow = false;
    for l in &mut lens {
        if *l > max_bits {
            *l = max_bits;
            overflow = true;
        }
    }
    if overflow {
        let target: u64 = 1u64 << max_bits;
        let kraft = |ls: &[u8]| -> u64 {
            ls.iter()
                .filter(|&&l| l > 0)
                .map(|&l| 1u64 << (max_bits - l))
                .sum()
        };
        // Sort active symbols by ascending frequency (least frequent first to lengthen)
        active.sort_by_key(|&(f, i)| (f, i));
        while kraft(&lens) > target {
            // Lengthen the deepest symbol with length < max_bits
            let mut best = None;
            for &(_, idx) in &active {
                if lens[idx] > 0 && lens[idx] < max_bits {
                    if best.map(|b| lens[idx] > lens[b]).unwrap_or(true) {
                        best = Some(idx);
                    }
                }
            }
            if let Some(b) = best {
                lens[b] += 1;
            } else {
                break;
            }
        }
        // If we undershot, shorten most frequent symbols where it fits
        active.reverse();
        while kraft(&lens) < target {
            let gap = target - kraft(&lens);
            let mut shortened = false;
            for &(_, idx) in &active {
                let l = lens[idx];
                if l > 1 {
                    let add = 1u64 << (max_bits - l);
                    if add <= gap {
                        lens[idx] = l - 1;
                        shortened = true;
                        break;
                    }
                }
            }
            if !shortened {
                break;
            }
        }
    }
    lens
}

/// Compute canonical Huffman MSB-first codes from bit lengths (RFC 1951 Section 3.2.2).
fn build_canonical_codes(lens: &[u8]) -> Vec<u32> {
    let mut bl_count = [0u32; 16];
    for &l in lens {
        if l > 0 && (l as usize) < 16 {
            bl_count[l as usize] += 1;
        }
    }
    let mut next_code = [0u32; 16];
    let mut code = 0u32;
    for bits in 1..16 {
        code = (code + bl_count[bits - 1]) << 1;
        next_code[bits] = code;
    }
    let mut codes = vec![0u32; lens.len()];
    for (i, &l) in lens.iter().enumerate() {
        if l > 0 {
            codes[i] = next_code[l as usize];
            next_code[l as usize] += 1;
        }
    }
    codes
}

fn rle_code_lengths(all_lens: &[u8]) -> Vec<(u8, u8, u8)> {
    // Returns (sym, extra_bits, extra_val)
    let mut out = Vec::new();
    let mut i = 0;
    while i < all_lens.len() {
        let l = all_lens[i];
        let mut run = 1usize;
        while i + run < all_lens.len() && all_lens[i + run] == l {
            run += 1;
        }
        if l == 0 {
            let mut rem = run;
            while rem >= 11 {
                let take = rem.min(138);
                out.push((18, 7, (take - 11) as u8));
                rem -= take;
            }
            while rem >= 3 {
                let take = rem.min(10);
                out.push((17, 3, (take - 3) as u8));
                rem -= take;
            }
            for _ in 0..rem {
                out.push((0, 0, 0));
            }
        } else {
            out.push((l, 0, 0));
            let mut rem = run - 1;
            while rem >= 3 {
                let take = rem.min(6);
                out.push((16, 2, (take - 3) as u8));
                rem -= take;
            }
            for _ in 0..rem {
                out.push((l, 0, 0));
            }
        }
        i += run;
    }
    out
}

fn gzip_compress(input: &[u8]) -> Vec<u8> {
    const HASH_SZ: usize = 16384;
    const WIN_MASK: usize = 32767;
    let mut head = vec![u32::MAX; HASH_SZ];
    let mut prev = vec![u32::MAX; 32768];
    let mut tokens: Vec<Token> = Vec::with_capacity(input.len() / 2);
    let mut lit_freq = [0u32; 286];
    let mut dist_freq = [0u32; 30];

    let n = input.len();
    let mut pos = 0usize;
    while pos < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= n {
            let h = hash3(input, pos);
            let cur = head[h];
            prev[pos & WIN_MASK] = cur;
            head[h] = pos as u32;
            (best_len, best_dist) = find_best_match(input, pos, &head, &prev, cur);
        }

        // Lazy matching: if next byte yields a strictly longer match (+2), emit literal now
        if best_len >= 3 && best_len < 128 && pos + 4 <= n {
            let h2 = hash3(input, pos + 1);
            let (next_len, _) = find_best_match(input, pos + 1, &head, &prev, head[h2]);
            if next_len >= best_len + 2 {
                let b = input[pos];
                tokens.push(Token::Lit(b));
                lit_freq[b as usize] += 1;
                pos += 1;
                continue;
            }
        }

        if best_len >= 3 {
            let mut li = 28usize;
            for i in 0..29 {
                let next_base = if i == 28 { 259 } else { LEN_BASE[i + 1] };
                if (best_len as u16) < next_base {
                    li = i;
                    break;
                }
            }
            let mut di = 29usize;
            for i in 0..30 {
                let next_base = if i == 29 { 32769 } else { DIST_BASE[i + 1] };
                if (best_dist as u16) < next_base {
                    di = i;
                    break;
                }
            }
            let len_sym = 257 + li as u16;
            lit_freq[len_sym as usize] += 1;
            dist_freq[di] += 1;
            tokens.push(Token::Match {
                len_sym,
                len_ebits: LEN_EXTRA[li],
                len_eval: best_len as u16 - LEN_BASE[li],
                dist_sym: di as u16,
                dist_ebits: DIST_EXTRA[di],
                dist_eval: best_dist as u16 - DIST_BASE[di],
            });
            for k in 1..best_len {
                if pos + k + 3 <= n {
                    let h = hash3(input, pos + k);
                    prev[(pos + k) & WIN_MASK] = head[h];
                    head[h] = (pos + k) as u32;
                }
            }
            pos += best_len;
        } else {
            let b = input[pos];
            tokens.push(Token::Lit(b));
            lit_freq[b as usize] += 1;
            pos += 1;
        }
    }
    lit_freq[256] = 1; // End of block
    if dist_freq.iter().all(|&f| f == 0) {
        dist_freq[0] = 1;
    }

    let lit_lens = build_huffman_lengths(&lit_freq, 15);
    let dist_lens = build_huffman_lengths(&dist_freq, 15);
    let lit_codes = build_canonical_codes(&lit_lens);
    let dist_codes = build_canonical_codes(&dist_lens);

    let mut nlit = 286usize;
    while nlit > 257 && lit_lens[nlit - 1] == 0 {
        nlit -= 1;
    }
    let mut ndist = 30usize;
    while ndist > 1 && dist_lens[ndist - 1] == 0 {
        ndist -= 1;
    }

    let mut combined = Vec::with_capacity(nlit + ndist);
    combined.extend_from_slice(&lit_lens[..nlit]);
    combined.extend_from_slice(&dist_lens[..ndist]);
    let cl_rle = rle_code_lengths(&combined);

    let mut cl_freq = [0u32; 19];
    for &(sym, _, _) in &cl_rle {
        cl_freq[sym as usize] += 1;
    }
    let cl_lens = build_huffman_lengths(&cl_freq, 7);
    let cl_codes = build_canonical_codes(&cl_lens);

    const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut nclen = 19usize;
    while nclen > 4 && cl_lens[CL_ORDER[nclen - 1]] == 0 {
        nclen -= 1;
    }

    // Emit single final RFC 1951 Dynamic Huffman block: BFINAL=1, BTYPE=10
    let mut bw = BitWriter::new();
    bw.write_bits(1, 1);
    bw.write_bits(2, 2);
    bw.write_bits((nlit - 257) as u32, 5);
    bw.write_bits((ndist - 1) as u32, 5);
    bw.write_bits((nclen - 4) as u32, 4);
    for &idx in &CL_ORDER[..nclen] {
        bw.write_bits(cl_lens[idx] as u32, 3);
    }
    for &(sym, eb, ev) in &cl_rle {
        bw.write_rev_bits(cl_codes[sym as usize], cl_lens[sym as usize]);
        if eb > 0 {
            bw.write_bits(ev as u32, eb);
        }
    }
    for tok in &tokens {
        match *tok {
            Token::Lit(b) => bw.write_rev_bits(lit_codes[b as usize], lit_lens[b as usize]),
            Token::Match {
                len_sym,
                len_ebits,
                len_eval,
                dist_sym,
                dist_ebits,
                dist_eval,
            } => {
                bw.write_rev_bits(lit_codes[len_sym as usize], lit_lens[len_sym as usize]);
                if len_ebits > 0 {
                    bw.write_bits(len_eval as u32, len_ebits);
                }
                bw.write_rev_bits(dist_codes[dist_sym as usize], dist_lens[dist_sym as usize]);
                if dist_ebits > 0 {
                    bw.write_bits(dist_eval as u32, dist_ebits);
                }
            }
        }
    }
    bw.write_rev_bits(lit_codes[256], lit_lens[256]); // EOB
    let deflate = bw.flush();

    let mut gz = Vec::with_capacity(18 + deflate.len());
    // RFC 1952 header
    gz.extend_from_slice(&[0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x0B]);
    gz.extend_from_slice(&deflate);
    gz.extend_from_slice(&crc32(input).to_le_bytes());
    gz.extend_from_slice(&(input.len() as u32).to_le_bytes());
    gz
}
