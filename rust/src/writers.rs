//! 16 位 PNG/TIFF 写出 (Rust 版)。布局与 Java PngWriter16/TiffWriter 一致:
//! PNG: IHDR(16bit RGB) + IDAT(zlib, 每行 filter 0, uint16 BE 交错) + IEND;
//! zlib 用存储块 (无压缩) — 解码结果与 Java Deflater 版逐值一致, 仅文件略大。
//! TIFF: 小端无压缩, 线性数据的 PNG/TIFF 另嵌线性 ICC。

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

/// linear=true 时嵌入线性 ICC (tag 34675); 8 位管线的数据不是线性的, 不能嵌。
fn tiff_header(w: i32, h: i32, linear: bool) -> Vec<u8> {
    let icc = if linear { linear_icc() } else { Vec::new() };
    let entries: u16 = if linear { 11 } else { 10 };
    let mut out = Vec::new();
    let ifd_off = 8i32;
    let bps_off = ifd_off + 2 + entries as i32 * 12 + 4;
    let icc_off = bps_off + 6;
    let strip_off = icc_off + icc.len() as i32;
    let strip_bytes = w as i64 * h as i64 * 6;
    out.push(b'I');
    out.push(b'I');
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd_off.to_le_bytes());
    out.extend_from_slice(&entries.to_le_bytes());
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
    entry_long(&mut out, 256, w);
    entry_long(&mut out, 257, h);
    // BitsPerSample 外部数据
    out.extend_from_slice(&258u16.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&3i32.to_le_bytes());
    out.extend_from_slice(&bps_off.to_le_bytes());
    entry_short(&mut out, 259, 1);
    entry_short(&mut out, 262, 2);
    entry_long(&mut out, 273, strip_off);
    entry_short(&mut out, 277, 3);
    entry_long(&mut out, 278, h);
    entry_long(&mut out, 279, strip_bytes as i32);
    entry_short(&mut out, 284, 1);
    if linear {
        out.extend_from_slice(&34675u16.to_le_bytes());
        out.extend_from_slice(&7u16.to_le_bytes());
        out.extend_from_slice(&(icc.len() as i32).to_le_bytes());
        out.extend_from_slice(&icc_off.to_le_bytes());
    }
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(&icc);
    out
}

/// 从 BandStore 的 U16 三平面写 TIFF16 (布局与 Java write16LinearStore 逐字节一致)。
pub fn write_tiff16_store(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    h: i32,
    path: &std::path::Path,
) -> WRes<()> {
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&tiff_header(w, h, true)).map_err(|e| e.to_string())?;
    const BAND: i32 = 256;
    let mut row = vec![0u8; (w * 6) as usize];
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut bands: [Vec<u16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            let mut b = vec![0u16; (rows * w) as usize];
            st.read_band_h(planes[c], y0, &mut b, rows)?;
            bands[c] = b;
        }
        for ly in 0..rows as usize {
            let base = ly * w as usize;
            let mut o = 0usize;
            for x in 0..w as usize {
                for c in 0..3 {
                    let v = bands[c][base + x];
                    row[o] = (v & 0xFF) as u8;
                    row[o + 1] = (v >> 8) as u8;
                    o += 2;
                }
            }
            file.write_all(&row).map_err(|e| e.to_string())?;
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// 从三个平面文件 (u16 LE) 写 TIFF16 (导出任务用)。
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
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&tiff_header(w, h, true)).map_err(|e| e.to_string())?;
    let mut row = vec![0u8; (w * 6) as usize];
    let mut buf = vec![0u8; (w * 2) as usize];
    for y in 0..h {
        let mut chans: [Vec<u16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 2))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            chans[c] = (0..w as usize)
                .map(|x| u16::from_le_bytes([buf[x * 2], buf[x * 2 + 1]]))
                .collect();
        }
        let mut o = 0usize;
        for x in 0..w as usize {
            for c in 0..3 {
                let v = chans[c][x];
                row[o] = (v & 0xFF) as u8;
                row[o + 1] = (v >> 8) as u8;
                o += 2;
            }
        }
        file.write_all(&row).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// 从三个 f32 平面文件 (0..255 口径) 写 TIFF16 (×257 量化, Java TiffWriter.write16 口径)。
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
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
    );
    file.write_all(&tiff_header(w, h, false)).map_err(|e| e.to_string())?;
    let mut row = vec![0u8; (w * 6) as usize];
    let mut buf = vec![0u8; (w * 4) as usize];
    for y in 0..h {
        let mut chans: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            files[c]
                .seek(SeekFrom::Start((y as u64) * (w as u64) * 4))
                .map_err(|e| e.to_string())?;
            files[c].read_exact(&mut buf).map_err(|e| e.to_string())?;
            chans[c] = (0..w as usize)
                .map(|x| f32::from_le_bytes([buf[x * 4], buf[x * 4 + 1], buf[x * 4 + 2], buf[x * 4 + 3]]))
                .collect();
        }
        let mut o = 0usize;
        for x in 0..w as usize {
            for c in 0..3 {
                let mut s = (chans[c][x] * 257.0).round() as i32;
                if s < 0 {
                    s = 0;
                }
                if s > 65535 {
                    s = 65535;
                }
                row[o] = (s & 0xFF) as u8;
                row[o + 1] = ((s >> 8) & 0xFF) as u8;
                o += 2;
            }
        }
        file.write_all(&row).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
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
        let t = std::fs::read(&tif).unwrap();
        let header = tiff_header(w, h, true);
        assert_eq!(&t[..header.len()], &header[..]);
        assert_eq!(t.len(), header.len() + (w * h * 6) as usize);
        assert_eq!(&t[header.len() + 6..header.len() + 8], &655u16.to_le_bytes());
        // 非线性 (8 位管线) 的 TIFF 头保持原样
        assert_eq!(tiff_header(w, h, false).len(), 140);
        let _ = std::fs::remove_file(p);
    }
}
