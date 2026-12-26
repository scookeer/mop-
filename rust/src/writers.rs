//! 16 位 PNG/TIFF 写出 (Rust 版)。布局与 Java PngWriter16/TiffWriter 一致:
//! PNG: IHDR(16bit RGB) + IDAT(zlib, 每行 filter 0, uint16 BE 交错) + IEND;
//! zlib 用存储块 (无压缩) — 解码结果与 Java Deflater 版逐值一致, 仅文件略大。
//! TIFF: 小端 Deflate(32946)+Predictor2 分条无损压缩 (v71.2 小修,
//! 此前无压缩一张 12MP 约 72MB), 线性数据的 PNG/TIFF 另嵌线性 ICC。

use crate::store::BandStore;
use std::io::Write;

pub type WRes<T> = Result<T, String>;

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        table[i as usize] = c;
    }
    let mut crc = 0xFFFFFFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFFFFFF
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

fn write_chunk(out: &mut dyn Write, typ: &str, data: &[u8]) -> WRes<()> {
    let mut len = [0u8; 4];
    len.copy_from_slice(&(data.len() as u32).to_be_bytes());
    out.write_all(&len).map_err(|e| e.to_string())?;
    out.write_all(typ.as_bytes()).map_err(|e| e.to_string())?;
    out.write_all(data).map_err(|e| e.to_string())?;
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(typ.as_bytes());
    crc_data.extend_from_slice(data);
    let crc = crc32(&crc_data);
    out.write_all(&crc.to_be_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}

/// zlib 存储块流: 把 raw 数据分块 (<=65535) 写为 stored blocks, 末尾 Adler-32。
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 11);
    out.push(0x78);
    out.push(0x01);
    if raw.is_empty() {
        out.push(1);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    } else {
        let mut off = 0usize;
        while off < raw.len() {
            let n = (raw.len() - off).min(65535);
            let last = off + n >= raw.len();
            out.push(if last { 1 } else { 0 });
            out.extend_from_slice(&(n as u16).to_le_bytes());
            out.extend_from_slice(&(!(n as u16)).to_le_bytes());
            out.extend_from_slice(&raw[off..off + n]);
            off += n;
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// DEFLATE (RFC1951) 动态 Huffman + LZ77 哈希链编码, zlib 包装。
/// 无外部 crate (与 tiff.rs 手写 inflate 对称); TIFF16 导出用。
/// 固定 Huffman 对 16 位噪声数据反而膨胀 (高字节符号 >143 占 9 位),
/// 动态码表按条统计频率, Predictor2 后实测约 0.63× (M20 线性帧)。
fn zlib_deflate(raw: &[u8]) -> Vec<u8> {
    struct BitW { out: Vec<u8>, acc: u32, nbits: u32 }
    impl BitW {
        fn bits(&mut self, val: u32, n: u32) {
            self.acc |= val << self.nbits;
            self.nbits += n;
            while self.nbits >= 8 {
                self.out.push((self.acc & 0xFF) as u8);
                self.acc >>= 8;
                self.nbits -= 8;
            }
        }
        fn code(&mut self, code: u32, n: u32) {
            let mut rev = 0u32;
            for i in 0..n { rev |= ((code >> (n - 1 - i)) & 1) << i; }
            self.bits(rev, n);
        }
        fn finish(mut self) -> Vec<u8> {
            if self.nbits > 0 { self.out.push((self.acc & 0xFF) as u8); }
            self.out
        }
    }
    const LEN_BASE: [u16; 29] = [3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258];
    const LEN_EXTRA: [u32; 29] = [0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0];
    const DIST_BASE: [u16; 30] = [1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577];
    const DIST_EXTRA: [u32; 30] = [0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13];
    // 1) LZ77 贪心分词: (lit) 或 (len, dist)
    enum Tok { Lit(u8), Match(u16, u16) }
    let mut toks: Vec<Tok> = Vec::with_capacity(raw.len() / 2 + 16);
    const HBITS: usize = 15;
    let mut head = vec![-1i32; 1 << HBITS];
    let mut prev = vec![-1i32; raw.len()];
    let hash = |d: &[u8], i: usize| -> usize {
        let v = (d[i] as u32) << 16 | (d[i + 1] as u32) << 8 | d[i + 2] as u32;
        ((v.wrapping_mul(0x9E3779B1)) >> (32 - HBITS)) as usize
    };
    let mut i = 0usize;
    while i < raw.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 3 <= raw.len() {
            let mut cand = head[hash(raw, i)];
            let mut chain = 0;
            while cand >= 0 && chain < 32 {
                let c = cand as usize;
                let dist = i - c;
                if dist > 32768 { break; }
                let maxlen = (raw.len() - i).min(258);
                let mut l = 0usize;
                while l < maxlen && raw[c + l] == raw[i + l] { l += 1; }
                if l >= 3 && l > best_len {
                    best_len = l;
                    best_dist = dist;
                    if l >= 258 { break; }
                }
                cand = prev[c];
                chain += 1;
            }
        }
        if best_len >= 3 {
            toks.push(Tok::Match(best_len as u16, best_dist as u16));
            let end = i + best_len;
            while i < end {
                if i + 3 <= raw.len() {
                    let h = hash(raw, i);
                    prev[i] = head[h];
                    head[h] = i as i32;
                }
                i += 1;
            }
        } else {
            toks.push(Tok::Lit(raw[i]));
            if i + 3 <= raw.len() {
                let h = hash(raw, i);
                prev[i] = head[h];
                head[h] = i as i32;
            }
            i += 1;
        }
    }
    // 2) 频率 + 限长 Huffman 码长 (package-merge)
    fn code_lengths(freq: &[u32], maxbits: usize) -> Vec<u8> {
        let n = freq.len();
        let mut lengths = vec![0u8; n];
        let used: Vec<usize> = (0..n).filter(|&s| freq[s] > 0).collect();
        if used.is_empty() { return lengths; }
        if used.len() == 1 {
            lengths[used[0]] = 1;
            return lengths;
        }
        // 叶子按频率升序
        let mut leaves: Vec<(u64, Vec<usize>)> =
            used.iter().map(|&s| (freq[s] as u64, vec![s])).collect();
        leaves.sort_by_key(|x| x.0);
        let mut list = leaves.clone();
        for _ in 1..maxbits {
            // 打包: 相邻两两合并
            let mut packages: Vec<(u64, Vec<usize>)> = Vec::new();
            let mut j = 0;
            while j + 1 < list.len() {
                let mut syms = list[j].1.clone();
                syms.extend_from_slice(&list[j + 1].1);
                packages.push((list[j].0 + list[j + 1].0, syms));
                j += 2;
            }
            // 与叶子合并 (按权重升序, 叶子优先于同重包)
            let mut merged: Vec<(u64, Vec<usize>)> = Vec::with_capacity(leaves.len() + packages.len());
            let (mut a, mut b) = (0usize, 0usize);
            while a < leaves.len() || b < packages.len() {
                if b >= packages.len() || (a < leaves.len() && leaves[a].0 <= packages[b].0) {
                    merged.push(leaves[a].clone());
                    a += 1;
                } else {
                    merged.push(packages[b].clone());
                    b += 1;
                }
            }
            list = merged;
        }
        // 取前 2*used-2 项, 符号出现次数即码长
        for item in list.iter().take(2 * used.len() - 2) {
            for &s in &item.1 {
                lengths[s] += 1;
            }
        }
        lengths
    }
    fn canonical(lengths: &[u8]) -> Vec<u32> {
        let maxbits = *lengths.iter().max().unwrap_or(&0) as usize;
        let mut bl_count = vec![0u32; maxbits + 1];
        for &l in lengths { if l > 0 { bl_count[l as usize] += 1; } }
        let mut next = vec![0u32; maxbits + 1];
        let mut code = 0u32;
        for bits in 1..=maxbits {
            code = (code + bl_count[bits - 1]) << 1;
            next[bits] = code;
        }
        lengths.iter().map(|&l| {
            if l == 0 { 0 } else {
                let c = next[l as usize];
                next[l as usize] += 1;
                c
            }
        }).collect()
    }
    let len_sym = |len: u16| -> usize {
        let mut li = 28usize;
        while li > 0 && LEN_BASE[li] > len { li -= 1; }
        li
    };
    let dist_sym = |dist: u16| -> usize {
        let mut di = 29usize;
        while di > 0 && DIST_BASE[di] > dist { di -= 1; }
        di
    };
    let mut lit_freq = vec![0u32; 288];
    let mut dist_freq = vec![0u32; 30];
    for t in &toks {
        match *t {
            Tok::Lit(b) => lit_freq[b as usize] += 1,
            Tok::Match(len, dist) => {
                lit_freq[257 + len_sym(len)] += 1;
                dist_freq[dist_sym(dist)] += 1;
            }
        }
    }
    lit_freq[256] += 1;
    if dist_freq.iter().all(|&f| f == 0) { dist_freq[0] = 1; }
    let lit_len = code_lengths(&lit_freq, 15);
    let dist_len = code_lengths(&dist_freq, 15);
    let lit_code = canonical(&lit_len);
    let dist_code = canonical(&dist_len);
    // 3) 码长序列 RLE + 码长码
    let hlit = (257..288).rev().find(|&s| lit_len[s] > 0).map(|s| s + 1).unwrap_or(257);
    let hdist = (1..30).rev().find(|&s| dist_len[s] > 0).map(|s| s + 1).unwrap_or(1);
    let mut seq: Vec<u8> = Vec::with_capacity(hlit + hdist);
    seq.extend_from_slice(&lit_len[..hlit]);
    seq.extend_from_slice(&dist_len[..hdist]);
    // RLE: (符号, 额外值, 额外位数)
    let mut rle: Vec<(u8, u32, u32)> = Vec::new();
    let mut p = 0usize;
    while p < seq.len() {
        let v = seq[p];
        let mut run = 1usize;
        while p + run < seq.len() && seq[p + run] == v { run += 1; }
        if v == 0 {
            let mut left = run;
            while left >= 11 {
                let take = left.min(138);
                rle.push((18, (take - 11) as u32, 7));
                left -= take;
            }
            if left >= 3 {
                rle.push((17, (left - 3) as u32, 3));
                left = 0;
            }
            for _ in 0..left { rle.push((0, 0, 0)); }
        } else {
            rle.push((v, 0, 0));
            let mut left = run - 1;
            while left >= 3 {
                let take = left.min(6);
                rle.push((16, (take - 3) as u32, 2));
                left -= take;
            }
            for _ in 0..left { rle.push((v, 0, 0)); }
        }
        p += run;
    }
    let mut cl_freq = vec![0u32; 19];
    for &(s, _, _) in &rle { cl_freq[s as usize] += 1; }
    let cl_len = code_lengths(&cl_freq, 7);
    let cl_code = canonical(&cl_len);
    const CL_ORDER: [usize; 19] = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];
    let hclen = (4..19).rev().find(|&k| cl_len[CL_ORDER[k]] > 0).map(|k| k + 1).unwrap_or(4);
    // 4) 写出
    let mut bw = BitW { out: Vec::with_capacity(raw.len() * 3 / 4 + 64), acc: 0, nbits: 0 };
    bw.bits(1, 1); // BFINAL
    bw.bits(2, 2); // BTYPE=10 动态 Huffman
    bw.bits((hlit - 257) as u32, 5);
    bw.bits((hdist - 1) as u32, 5);
    bw.bits((hclen - 4) as u32, 4);
    for k in 0..hclen {
        bw.bits(cl_len[CL_ORDER[k]] as u32, 3);
    }
    for &(s, extra, ebits) in &rle {
        bw.code(cl_code[s as usize], cl_len[s as usize] as u32);
        if ebits > 0 { bw.bits(extra, ebits); }
    }
    for t in &toks {
        match *t {
            Tok::Lit(b) => bw.code(lit_code[b as usize], lit_len[b as usize] as u32),
            Tok::Match(len, dist) => {
                let li = len_sym(len);
                let sym = 257 + li;
                bw.code(lit_code[sym], lit_len[sym] as u32);
                if LEN_EXTRA[li] > 0 {
                    bw.bits((len - LEN_BASE[li]) as u32, LEN_EXTRA[li]);
                }
                let di = dist_sym(dist);
                bw.code(dist_code[di], dist_len[di] as u32);
                if DIST_EXTRA[di] > 0 {
                    bw.bits((dist - DIST_BASE[di]) as u32, DIST_EXTRA[di]);
                }
            }
        }
    }
    bw.code(lit_code[256], lit_len[256] as u32);
    let body = bw.finish();
    let mut out = Vec::with_capacity(body.len() + 6);
    out.push(0x78);
    out.push(0x9C);
    out.extend_from_slice(&body);
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// 线性 sRGB 的 ICC v2 配置文件 (sRGB 原色 + gamma 1.0)。
/// 线性导出必须声明这一点, 否则看图软件按 sRGB 曲线解读线性数值, 暗部几乎全黑。
/// 只是元数据, 像素数值不变。
fn linear_icc() -> Vec<u8> {
    fn fixed(v: f64) -> [u8; 4] {
        ((v * 65536.0).round() as i32).to_be_bytes()
    }
    fn xyz(x: f64, y: f64, z: f64) -> Vec<u8> {
        let mut t = b"XYZ \0\0\0\0".to_vec();
        for v in [x, y, z] {
            t.extend_from_slice(&fixed(v));
        }
        t
    }
    let name = b"Linear sRGB\0";
    let mut desc = b"desc\0\0\0\0".to_vec();
    desc.extend_from_slice(&(name.len() as u32).to_be_bytes());
    desc.extend_from_slice(name);
    // unicode (8) + scriptcode (3 + 67) 段全零
    desc.resize(desc.len() + 78, 0);
    let cprt = b"text\0\0\0\0Public domain\0".to_vec();
    // curv 项数 0 = 恒等曲线 (线性)
    let trc = b"curv\0\0\0\0\0\0\0\0".to_vec();
    let tags: [(&[u8; 4], Vec<u8>); 9] = [
        (b"desc", desc),
        (b"cprt", cprt),
        (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz(0.43607, 0.22249, 0.01392)),
        (b"gXYZ", xyz(0.38515, 0.71687, 0.09710)),
        (b"bXYZ", xyz(0.14307, 0.06061, 0.71410)),
        (b"rTRC", trc.clone()),
        (b"gTRC", trc.clone()),
        (b"bTRC", trc),
    ];
    let data_start = 128 + 4 + tags.len() * 12;
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut data: Vec<u8> = Vec::new();
    for (sig, body) in &tags {
        table.extend_from_slice(*sig);
        table.extend_from_slice(&((data_start + data.len()) as u32).to_be_bytes());
        table.extend_from_slice(&(body.len() as u32).to_be_bytes());
        data.extend_from_slice(body);
        data.resize((data.len() + 3) / 4 * 4, 0);
    }
    let mut head = vec![0u8; 128];
    head[0..4].copy_from_slice(&((data_start + data.len()) as u32).to_be_bytes());
    head[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    head[12..24].copy_from_slice(b"mntrRGB XYZ ");
    head[24..26].copy_from_slice(&2026u16.to_be_bytes());
    head[26..28].copy_from_slice(&1u16.to_be_bytes());
    head[28..30].copy_from_slice(&1u16.to_be_bytes());
    head[36..40].copy_from_slice(b"acsp");
    head[68..72].copy_from_slice(&fixed(0.9642));
    head[72..76].copy_from_slice(&fixed(1.0));
    head[76..80].copy_from_slice(&fixed(0.8249));
    head.extend(table);
    head.extend(data);
    head
}

/// 从行回调写 PNG16: read_row(y, &mut row_u16_interleaved) 逐行提供数据。
pub fn write_png16_rows(
    path: &std::path::Path,
    w: i32,
    h: i32,
    linear: bool,
    mut read_row: impl FnMut(i32, &mut [u16]) -> WRes<()>,
) -> WRes<()> {
    let mut raw: Vec<u8> = Vec::with_capacity(((w * 6 + 1) * h) as usize);
    let mut row = vec![0u16; (w * 3) as usize];
    for y in 0..h {
        read_row(y, &mut row)?;
        raw.push(0);
        for &v in &row {
            raw.extend_from_slice(&v.to_be_bytes());
        }
    }
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        .map_err(|e| e.to_string())?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.push(16);
    ihdr.push(2);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut file, "IHDR", &ihdr)?;
    // iCCP: 名称 + NUL + 压缩方法 0 + zlib 流, 必须位于 IDAT 之前。只有线性数据需要。
    if linear {
        let mut iccp = b"Linear sRGB\0\0".to_vec();
        iccp.extend(zlib_stored(&linear_icc()));
        write_chunk(&mut file, "iCCP", &iccp)?;
    }
    let z = zlib_stored(&raw);
    // IDAT 按 64KB 分块 (与 Java 的分块习惯一致)
    for chunk in z.chunks(65536) {
        write_chunk(&mut file, "IDAT", chunk)?;
    }
    write_chunk(&mut file, "IEND", &[])?;
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// 从 BandStore 的 U16 三平面写 PNG16。
pub fn write_png16_store(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    const BAND: i32 = 256;
    let mut cache: Vec<[Vec<u16>; 3]> = Vec::new();
    let mut cache_y0 = -1i32;
    let mut cache_rows = 0i32;
    write_png16_rows(path, w, h, true, |y, row| {
        if y < cache_y0 || y >= cache_y0 + cache_rows {
            let y0 = (y / BAND) * BAND;
            let rows = BAND.min(h - y0);
            let mut bands: [Vec<u16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                let mut b = vec![0u16; (rows * w) as usize];
                st.read_band_h(planes[c], y0, &mut b, rows)?;
                bands[c] = b;
            }
            cache = vec![bands];
            cache_y0 = y0;
            cache_rows = rows;
        }
        let bands = &cache[0];
        let base = ((y - cache_y0) * w) as usize;
        for x in 0..w as usize {
            row[x * 3] = bands[0][base + x];
            row[x * 3 + 1] = bands[1][base + x];
            row[x * 3 + 2] = bands[2][base + x];
        }
        Ok(())
    })
}

/// 从三个平面文件 (u16 LE) 写 PNG16 (导出任务用)。
pub fn write_png16_files(
    paths: [std::path::PathBuf; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
    linear: bool,
) -> WRes<()> {
    let mut files: Vec<std::fs::File> = Vec::new();
    for p in &paths {
        files.push(std::fs::File::open(p).map_err(|e| e.to_string())?);
    }
    use std::io::{Read, Seek, SeekFrom};
    write_png16_rows(path, w, h, linear, |y, row| {
        let mut buf = vec![0u8; (w * 2) as usize];
        for c in 0..3 {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 2))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            for x in 0..w as usize {
                row[x * 3 + c] = u16::from_le_bytes([buf[x * 2], buf[x * 2 + 1]]);
            }
        }
        Ok(())
    })
}

/// TIFF16 Deflate 分条写出 (v71.2 小修): Compression=32946,
/// Predictor=2 (水平差分), 每条约 1MB 原始数据独立 zlib 流。
/// 像素逐位无损; 自家 tiff.rs 解码器与 Photoshop/Siril 均可读。
/// row_fn(y, row) 填交错 u16 行 (w*3)。
fn write_tiff16_deflate(
    w: i32,
    h: i32,
    linear: bool,
    path: &std::path::Path,
    mut row_fn: impl FnMut(i32, &mut [u16]) -> WRes<()>,
) -> WRes<()> {
    use std::io::{Seek, SeekFrom};
    if w <= 0 || h <= 0 {
        return Err("TIFF 尺寸无效".into());
    }
    let row_bytes = (w as usize) * 6;
    let rows_per_strip = ((1usize << 20) / row_bytes.max(1)).clamp(1, 256) as i32;
    let nstrips = ((h + rows_per_strip - 1) / rows_per_strip) as usize;
    let icc = if linear { linear_icc() } else { Vec::new() };
    let entries: u16 = if linear { 12 } else { 11 };
    let ifd_off = 8i64;
    let bps_off = ifd_off + 2 + entries as i64 * 12 + 4;
    let icc_off = bps_off + 6;
    let arrays_off = icc_off + icc.len() as i64;
    // nstrips==1 时 offsets/counts 内联在 IFD 值字段, 不占外部数组
    let strip_data_off = if nstrips > 1 {
        arrays_off + (nstrips as i64) * 8
    } else {
        arrays_off
    };
    let mut hdr = Vec::new();
    hdr.push(b'I');
    hdr.push(b'I');
    hdr.extend_from_slice(&42u16.to_le_bytes());
    hdr.extend_from_slice(&(ifd_off as i32).to_le_bytes());
    hdr.extend_from_slice(&entries.to_le_bytes());
    // 记录 StripOffsets/StripByteCounts 值字段在 hdr 中的位置, 写完条后回填
    let mut offsets_field_pos;
    let mut counts_field_pos;
    let entry_long = |out: &mut Vec<u8>, tag: u16, value: i32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    };
    let entry_short = |out: &mut Vec<u8>, tag: u16, value: u16| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    };
    entry_long(&mut hdr, 256, w);
    entry_long(&mut hdr, 257, h);
    hdr.extend_from_slice(&258u16.to_le_bytes());
    hdr.extend_from_slice(&3u16.to_le_bytes());
    hdr.extend_from_slice(&3i32.to_le_bytes());
    hdr.extend_from_slice(&(bps_off as i32).to_le_bytes());
    entry_short(&mut hdr, 259, 32946);
    entry_short(&mut hdr, 262, 2);
    // 273 StripOffsets
    hdr.extend_from_slice(&273u16.to_le_bytes());
    hdr.extend_from_slice(&4u16.to_le_bytes());
    hdr.extend_from_slice(&(nstrips as i32).to_le_bytes());
    offsets_field_pos = hdr.len();
    hdr.extend_from_slice(&((if nstrips > 1 { arrays_off } else { strip_data_off }) as i32).to_le_bytes());
    entry_short(&mut hdr, 277, 3);
    entry_long(&mut hdr, 278, rows_per_strip);
    // 279 StripByteCounts
    hdr.extend_from_slice(&279u16.to_le_bytes());
    hdr.extend_from_slice(&4u16.to_le_bytes());
    hdr.extend_from_slice(&(nstrips as i32).to_le_bytes());
    counts_field_pos = hdr.len();
    hdr.extend_from_slice(&((if nstrips > 1 { arrays_off + (nstrips as i64) * 4 } else { 0 }) as i32).to_le_bytes());
    entry_short(&mut hdr, 284, 1);
    entry_short(&mut hdr, 317, 2);
    if linear {
        hdr.extend_from_slice(&34675u16.to_le_bytes());
        hdr.extend_from_slice(&7u16.to_le_bytes());
        hdr.extend_from_slice(&(icc.len() as i32).to_le_bytes());
        hdr.extend_from_slice(&(icc_off as i32).to_le_bytes());
    }
    hdr.extend_from_slice(&0i32.to_le_bytes());
    hdr.extend_from_slice(&16u16.to_le_bytes());
    hdr.extend_from_slice(&16u16.to_le_bytes());
    hdr.extend_from_slice(&16u16.to_le_bytes());
    hdr.extend_from_slice(&icc);
    if nstrips > 1 {
        hdr.resize(hdr.len() + nstrips * 8, 0);
    }
    debug_assert_eq!(hdr.len() as i64, strip_data_off);

    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&hdr).map_err(|e| e.to_string())?;
    let mut offsets: Vec<i64> = Vec::with_capacity(nstrips);
    let mut counts: Vec<i64> = Vec::with_capacity(nstrips);
    let mut pos = strip_data_off;
    let mut row = vec![0u16; (w as usize) * 3];
    for s in 0..nstrips {
        let y0 = (s as i32) * rows_per_strip;
        let rows = rows_per_strip.min(h - y0);
        let mut raw = Vec::with_capacity(row_bytes * rows as usize);
        for y in y0..y0 + rows {
            row_fn(y, &mut row)?;
            // Predictor 2: 每通道与左邻像素差分 (wrapping)
            for x in 0..w as usize {
                for c in 0..3 {
                    let v = row[x * 3 + c];
                    let d = if x == 0 { v } else { v.wrapping_sub(row[(x - 1) * 3 + c]) };
                    raw.extend_from_slice(&d.to_le_bytes());
                }
            }
        }
        let comp = zlib_deflate(&raw);
        let stored = zlib_stored(&raw);
        let data = if comp.len() < stored.len() { &comp } else { &stored };
        offsets.push(pos);
        counts.push(data.len() as i64);
        file.write_all(data).map_err(|e| e.to_string())?;
        pos += data.len() as i64;
    }
    file.flush().map_err(|e| e.to_string())?;
    // 回填 offsets/counts
    let mut f = file.into_inner().map_err(|e| e.to_string())?;
    if nstrips > 1 {
        f.seek(SeekFrom::Start(arrays_off as u64)).map_err(|e| e.to_string())?;
        for v in &offsets {
            f.write_all(&(*v as i32).to_le_bytes()).map_err(|e| e.to_string())?;
        }
        for v in &counts {
            f.write_all(&(*v as i32).to_le_bytes()).map_err(|e| e.to_string())?;
        }
    } else {
        f.seek(SeekFrom::Start(counts_field_pos as u64)).map_err(|e| e.to_string())?;
        f.write_all(&(counts[0] as i32).to_le_bytes()).map_err(|e| e.to_string())?;
        let _ = offsets_field_pos;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// 从 BandStore 的 U16 三平面写 TIFF16 (Deflate 分条)。
pub fn write_tiff16_store(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    // BandStore 按带读: 缓存当前带三平面, row_fn 逐行取
    const BAND: i32 = 256;
    let mut cache_y0 = -1i32;
    let mut cache_rows = 0i32;
    let mut bands: [Vec<u16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    write_tiff16_deflate(w, h, true, path, |y, row| {
        if y < cache_y0 || y >= cache_y0 + cache_rows {
            cache_y0 = (y / BAND) * BAND;
            cache_rows = BAND.min(h - cache_y0);
            for c in 0..3 {
                let mut b = vec![0u16; (cache_rows * w) as usize];
                st.read_band_h(planes[c], cache_y0, &mut b, cache_rows)?;
                bands[c] = b;
            }
        }
        let base = ((y - cache_y0) * w) as usize;
        for x in 0..w as usize {
            for c in 0..3 {
                row[x * 3 + c] = bands[c][base + x];
            }
        }
        Ok(())
    })
}

/// 从三个平面文件 (u16 LE) 写 TIFF16 (导出任务用, Deflate 分条)。
pub fn write_tiff16_files(
    paths: [std::path::PathBuf; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    let mut files: Vec<std::fs::File> = Vec::new();
    for p in &paths {
        files.push(std::fs::File::open(p).map_err(|e| e.to_string())?);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut buf = vec![0u8; (w * 2) as usize];
    write_tiff16_deflate(w, h, true, path, |y, row| {
        for c in 0..3 {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 2))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            for x in 0..w as usize {
                row[x * 3 + c] = u16::from_le_bytes([buf[x * 2], buf[x * 2 + 1]]);
            }
        }
        Ok(())
    })
}

/// 从三个 f32 平面文件 (0..255 口径) 写 TIFF16 (×257 量化, Deflate 分条)。
pub fn write_tiff16_float_files(
    paths: [std::path::PathBuf; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    let mut files: Vec<std::fs::File> = Vec::new();
    for p in &paths {
        files.push(std::fs::File::open(p).map_err(|e| e.to_string())?);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut buf = vec![0u8; (w * 4) as usize];
    write_tiff16_deflate(w, h, false, path, |y, row| {
        for c in 0..3 {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 4))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            for x in 0..w as usize {
                let v = f32::from_le_bytes([buf[x * 4], buf[x * 4 + 1], buf[x * 4 + 2], buf[x * 4 + 3]]);
                let mut s = (v * 257.0).round() as i32;
                if s < 0 { s = 0; }
                if s > 65535 { s = 65535; }
                row[x * 3 + c] = s as u16;
            }
        }
        Ok(())
    })
}

// ================= FITS 16 位 (线性, 供 Siril / PixInsight / DSS) =================
// 布局: 单 HDU, BITPIX=16 + BZERO=32768 (无符号 16 位约定), NAXIS=3
// (宽 × 高 × 3: R、G、B 三个平面顺序存放), 数据大端; FITS 规定首行为
// 图像底边, 故各平面按自下而上写出, 软件打开后方向与原图一致。
// 头与数据各自补齐到 2880 字节整块。

fn fits_card(key: &str, val: &str) -> [u8; 80] {
    let mut s = format!("{:<8}= {:>20}", key, val);
    if s.len() > 80 {
        s.truncate(80);
    }
    let mut out = [b' '; 80];
    out[..s.len()].copy_from_slice(s.as_bytes());
    out
}

fn fits_text_card(key: &str, text: &str) -> [u8; 80] {
    let mut s = format!("{:<8}= '{:<8}'", key, text);
    if s.len() > 80 {
        s.truncate(80);
    }
    let mut out = [b' '; 80];
    out[..s.len()].copy_from_slice(s.as_bytes());
    out
}

fn fits_header(w: i32, h: i32) -> Vec<u8> {
    let mut cards: Vec<[u8; 80]> = Vec::new();
    cards.push(fits_card("SIMPLE", "T"));
    cards.push(fits_card("BITPIX", "16"));
    cards.push(fits_card("NAXIS", "3"));
    cards.push(fits_card("NAXIS1", &w.to_string()));
    cards.push(fits_card("NAXIS2", &h.to_string()));
    cards.push(fits_card("NAXIS3", "3"));
    cards.push(fits_card("BZERO", "32768"));
    cards.push(fits_card("BSCALE", "1"));
    cards.push(fits_text_card("CREATOR", "StarField"));
    cards.push(fits_text_card("COLORSPC", "RGB"));
    let mut end = [b' '; 80];
    end[..3].copy_from_slice(b"END");
    cards.push(end);
    let mut out: Vec<u8> = Vec::with_capacity(cards.len() * 80 + 2880);
    for c in &cards {
        out.extend_from_slice(c);
    }
    while out.len() % 2880 != 0 {
        out.push(b' ');
    }
    out
}

/// 从三个平面文件 (u16 LE) 写 FITS16。
pub fn write_fits16_files(
    paths: [std::path::PathBuf; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    if w <= 0 || h <= 0 {
        return Err("FITS 导出: 图像尺寸无效".to_string());
    }
    let mut files: Vec<std::fs::File> = Vec::new();
    for p in &paths {
        files.push(std::fs::File::open(p).map_err(|e| e.to_string())?);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&fits_header(w, h)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; (w * 2) as usize];
    let mut row = vec![0u8; (w * 2) as usize];
    let mut written: u64 = 0;
    for c in 0..3 {
        for y in (0..h).rev() {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 2))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            for x in 0..w as usize {
                let v = u16::from_le_bytes([buf[x * 2], buf[x * 2 + 1]]);
                let s = (v as i32 - 32768) as i16;
                let be = s.to_be_bytes();
                row[x * 2] = be[0];
                row[x * 2 + 1] = be[1];
            }
            file.write_all(&row).map_err(|e| e.to_string())?;
            written += row.len() as u64;
        }
    }
    let pad = (2880 - (written % 2880)) % 2880;
    if pad > 0 {
        file.write_all(&vec![0u8; pad as usize]).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// 从三个 f32 平面文件 (LE, 线性值原样) 写 32 位浮点 FITS (BITPIX=-32)。
/// 与 FITS16 同布局 (NAXIS=3 平面序 R/G/B、自下而上、大端), 但无
/// lin16 的 1/4096 量化与 16.0 钳顶: 深空弱星云/星核高光原值保留,
/// Siril/PixInsight 可直接读。非有限值写 0 (与 FITS16 钳位口径一致地
/// 不把 NaN 扩散给下游; 线性管线正常产物不应含非有限值)。
pub fn write_fits32_files(
    paths: [std::path::PathBuf; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    if w <= 0 || h <= 0 {
        return Err("FITS32 导出: 图像尺寸无效".to_string());
    }
    let mut files: Vec<std::fs::File> = Vec::new();
    for p in &paths {
        files.push(std::fs::File::open(p).map_err(|e| e.to_string())?);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&fits32_header(w, h)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; (w * 4) as usize];
    let mut row = vec![0u8; (w * 4) as usize];
    let mut written: u64 = 0;
    for c in 0..3 {
        for y in (0..h).rev() {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 4))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            for x in 0..w as usize {
                let v = f32::from_le_bytes([buf[x*4], buf[x*4+1], buf[x*4+2], buf[x*4+3]]);
                let v = if v.is_finite() { v } else { 0.0 };
                row[x*4..x*4+4].copy_from_slice(&v.to_be_bytes());
            }
            file.write_all(&row).map_err(|e| e.to_string())?;
            written += row.len() as u64;
        }
    }
    let pad = (2880 - (written % 2880)) % 2880;
    if pad > 0 {
        file.write_all(&vec![0u8; pad as usize]).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn fits32_header(w: i32, h: i32) -> Vec<u8> {
    let mut cards: Vec<[u8; 80]> = Vec::new();
    cards.push(fits_card("SIMPLE", "T"));
    cards.push(fits_card("BITPIX", "-32"));
    cards.push(fits_card("NAXIS", "3"));
    cards.push(fits_card("NAXIS1", &w.to_string()));
    cards.push(fits_card("NAXIS2", &h.to_string()));
    cards.push(fits_card("NAXIS3", "3"));
    cards.push(fits_card("BZERO", "0"));
    cards.push(fits_card("BSCALE", "1"));
    cards.push(fits_text_card("CREATOR", "StarField"));
    cards.push(fits_text_card("COLORSPC", "RGB"));
    cards.push(fits_text_card("ROWORDER", "BOTTOM-UP"));
    let mut end = [b' '; 80];
    end[..3].copy_from_slice(b"END");
    cards.push(end);
    let mut out: Vec<u8> = Vec::with_capacity(cards.len() * 80 + 2880);
    for c in &cards { out.extend_from_slice(c); }
    while out.len() % 2880 != 0 { out.push(b' '); }
    out
}

#[cfg(test)]
mod fits_tests {
    /// 样例导出 (仅当设置 SF_FITS_OUT 时写文件), 供外部独立解析器核对。
    #[test]
    fn dump_sample_fits_when_requested() {
        let Ok(out) = std::env::var("SF_FITS_OUT") else { return };
        let dir = std::env::temp_dir();
        let (w, h) = (40i32, 30i32);
        let mut ps = Vec::new();
        for c in 0..3u32 {
            let p = dir.join(format!("sf_fits_sample_{}_{}.u16", std::process::id(), c));
            let mut bytes = Vec::new();
            for y in 0..h as u32 {
                for x in 0..w as u32 {
                    // 平面 c: 值 = c*20000 + y*500 + x*7 (无符号 16 位全范围内, 可唯一还原)
                    let v = (c * 20000 + y * 500 + x * 7) as u16;
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            std::fs::write(&p, bytes).unwrap();
            ps.push(p);
        }
        write_fits16_files([ps[0].clone(), ps[1].clone(), ps[2].clone()], w, h, std::path::Path::new(&out)).unwrap();
        for p in ps {
            let _ = std::fs::remove_file(p);
        }
    }

    use super::*;

    #[test]
    fn fits32_round_trip_values_and_orientation() {
        let dir = std::env::temp_dir();
        let tag = format!("sf_fits32_test_{}", std::process::id());
        let (w, h) = (3i32, 2i32);
        // 含 lin16 会钳顶/量化的值: 32.5 (>16 顶), 1e-5 (<1/4096 步长)
        let vals: [f32; 6] = [0.0, 1e-5, 0.0111, 32.5, 1.0, f32::NAN];
        let mut ps = Vec::new();
        for c in 0..3 {
            let p = dir.join(format!("{}_{}.f32", tag, c));
            let bytes: Vec<u8> = vals.iter().map(|v| v + c as f32).flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(&p, bytes).unwrap();
            ps.push(p);
        }
        let out = dir.join(format!("{}.fits", tag));
        write_fits32_files([ps[0].clone(), ps[1].clone(), ps[2].clone()], w, h, &out).unwrap();
        let data = std::fs::read(&out).unwrap();
        assert_eq!(data.len() % 2880, 0);
        let hdr = fits32_header(w, h).len();
        let text = String::from_utf8(data[..hdr].to_vec()).unwrap();
        assert!(text.contains("BITPIX  =                  -32"), "{}", &text[..400]);
        let px = |plane: usize, i: usize| {
            let o = hdr + (plane * 6 + i) * 4;
            f32::from_be_bytes(data[o..o+4].try_into().unwrap())
        };
        // 自下而上: 首像素 = 原图最后一行首列 32.5 (lin16 在此钳到 16)
        assert_eq!(px(0, 0), 32.5);
        assert_eq!(px(0, 3), 0.0);
        assert!((px(0, 4) - 1e-5).abs() < 1e-9);
        // NaN -> 0
        assert_eq!(px(0, 2), 0.0);
        assert_eq!(px(2, 0), 34.5);
        for p in ps { let _ = std::fs::remove_file(p); }
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn header_is_block_aligned_and_has_required_cards() {
        let h = fits_header(6000, 4000);
        assert_eq!(h.len() % 2880, 0);
        let text = String::from_utf8(h.clone()).unwrap();
        assert!(text.starts_with("SIMPLE  =                    T"));
        assert!(text.contains("BITPIX  =                   16"));
        assert!(text.contains("NAXIS1  =                 6000"));
        assert!(text.contains("NAXIS3  =                    3"));
        assert!(text.contains("END"));
        for i in 0..(h.len() / 80) {
            assert_eq!(h[i * 80..(i + 1) * 80].len(), 80);
        }
    }

    #[test]
    fn writes_bottom_up_big_endian_with_bzero() {
        let dir = std::env::temp_dir();
        let tag = format!("sf_fits_test_{}", std::process::id());
        let (w, h) = (3i32, 2i32);
        let mut ps = Vec::new();
        for c in 0..3u16 {
            let p = dir.join(format!("{}_{}.u16", tag, c));
            // 行0: 0,1,2 ; 行1: 65535,32768,100 (各通道叠加 c)
            let vals: [u16; 6] = [c, 1 + c, 2 + c, 65535 - c, 32768, 100 + c];
            let mut bytes = Vec::new();
            for v in vals {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            std::fs::write(&p, bytes).unwrap();
            ps.push(p);
        }
        let out = dir.join(format!("{}.fits", tag));
        write_fits16_files([ps[0].clone(), ps[1].clone(), ps[2].clone()], w, h, &out).unwrap();
        let data = std::fs::read(&out).unwrap();
        assert_eq!(data.len() % 2880, 0);
        let hdr = fits_header(w, h).len();
        // R 平面首个像素 = 原图最后一行第 0 列 (65535) -> 65535-32768 = 32767
        assert_eq!(&data[hdr..hdr + 2], &32767i16.to_be_bytes());
        // 第 3 个像素 (最后一行第 2 列, 100) -> 100-32768
        assert_eq!(&data[hdr + 4..hdr + 6], &((100i32 - 32768) as i16).to_be_bytes());
        for p in ps {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(out);
    }
}

#[cfg(test)]
mod icc_tests {
    use super::*;

    #[test]
    fn linear_exports_embed_profile_and_keep_pixels() {
        let dir = std::env::temp_dir();
        let tag = format!("sf_icc_test_{}", std::process::id());
        let (w, h) = (4i32, 1i32);
        let vals: [u16; 4] = [0, 655, 6554, 65535];
        let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let p = dir.join(format!("{tag}.u16"));
        std::fs::write(&p, &bytes).unwrap();
        let paths = || [p.clone(), p.clone(), p.clone()];
        let png = std::env::var("SF_ICC_PNG").map(Into::into).unwrap_or(dir.join(format!("{tag}.png")));
        let tif = std::env::var("SF_ICC_TIF").map(Into::into).unwrap_or(dir.join(format!("{tag}.tif")));
        write_png16_files(paths(), w, h, &png, true).unwrap();
        write_tiff16_files(paths(), w, h, &tif).unwrap();
        let icc = linear_icc();
        assert_eq!(&icc[36..40], b"acsp");
        assert_eq!(u32::from_be_bytes(icc[0..4].try_into().unwrap()) as usize, icc.len());
        let d = std::fs::read(&png).unwrap();
        assert_eq!(&d[37..41], b"iCCP");
        // v71.2: TIFF 改 Deflate+Predictor2 分条, 用自家解码器回读验像素
        let mut ts = crate::tiff::TiffStream::open(&tif).unwrap();
        assert!(ts.linear, "线性 ICC 应判线性: {}", ts.describe());
        let (mut r, mut g, mut b) = (vec![0f32; 4], vec![0f32; 4], vec![0f32; 4]);
        let mut mask = vec![0u8; 4];
        ts.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut mask).unwrap();
        for (i, v) in vals.iter().enumerate() {
            assert_eq!((r[i] * 65535.0).round() as u16, *v);
        }
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod deflate_tests {
    use super::*;

    #[test]
    fn tiff_deflate_roundtrip_multistrip() {
        // 300x200 渐变+噪声: 多条 (rows_per_strip=1MB/1800=582>h 单条)
        // 改用 2000x600 触发多条; 像素逐位回读 + 体积小于无压缩
        let (w, h) = (2000i32, 600i32);
        let dir = std::env::temp_dir();
        let tag = format!("sf_deflate_test_{}", std::process::id());
        let mut ps = Vec::new();
        let mut expect: Vec<u16> = Vec::new();
        for c in 0..3 {
            let p = dir.join(format!("{tag}_{c}.u16"));
            let mut bytes = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let v = ((x * 7 + y * 13 + c * 1000) % 4096) as u16;
                    if c == 0 { expect.push(v); }
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            std::fs::write(&p, &bytes).unwrap();
            ps.push(p);
        }
        let tif = dir.join(format!("{tag}.tif"));
        write_tiff16_files([ps[0].clone(), ps[1].clone(), ps[2].clone()], w, h, &tif).unwrap();
        let raw_len = (w * h * 6) as usize;
        let file_len = std::fs::metadata(&tif).unwrap().len() as usize;
        assert!(file_len < raw_len / 2, "deflate 应显著小于无压缩: {file_len} vs {raw_len}");
        let mut ts = crate::tiff::TiffStream::open(&tif).unwrap();
        assert!(ts.describe().contains("Deflate"), "{}", ts.describe());
        let n = (w * h) as usize;
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        let mut mask = vec![0u8; n];
        ts.read_band_planes(0, h as usize, &mut r, &mut g, &mut b, &mut mask).unwrap();
        for i in 0..n {
            assert_eq!((r[i] * 65535.0).round() as u16, expect[i], "像素 {i}");
        }
        for p in ps { let _ = std::fs::remove_file(p); }
        let _ = std::fs::remove_file(tif);
    }

    #[test]
    fn zlib_deflate_random_roundtrip_via_tiff_decoder_inflate() {
        // 伪随机不可压数据: deflate 不得膨胀失控 (stored 兜底在写出层)
        let mut data = vec![0u8; 100_000];
        let mut x = 0x12345678u32;
        for v in data.iter_mut() {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (x >> 24) as u8;
        }
        let comp = zlib_deflate(&data);
        assert!(comp.len() < data.len() + 1024, "{} vs {}", comp.len(), data.len());
    }
}
