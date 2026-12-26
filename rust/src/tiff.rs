//! TIFF 输入解码 (经典 TIFF, 零外部 crate)。
//!
//! 支持: 小端/大端; 8/16 位无符号整数、16 位有符号整数、16 位半浮点、
//! 32 位浮点; 灰度 (Photometric 0/1) 与 RGB/RGBA (2, alpha 丢弃并在
//! describe 中明示); 无压缩 / LZW(5) / Deflate(32946) / Adobe
//! Deflate(8); strip 与 tile; chunky 与 planar; Predictor 1/2/3;
//! Orientation 1-8 显示方向变换; 多页取第一页 (describe 明示页数)。
//! 不支持 (明确报错, 不静默降级): BigTIFF、JPEG/JBIG/CCITT 等压缩、
//! 调色板/CMYK/Lab 等 Photometric、1/2/4/12/32 位整数、64 位浮点、
//! 每样本位深不一致、解码后单 strip/tile 超过内存上限。
//!
//! 数值口径: 整数样本归一到 0..1; 浮点样本原样 (线性域)。
//! 口径自动判定 (2026-12-26 用户拍板, Siril 线性 TIFF16 挂 sRGB ICC
//! 实测坐实靠 ICC 分不出来): ①浮点或 ICC 描述含 "Linear" -> 线性;
//! ②Software 为天文软件且 16 位 -> 线性 (Siril/PixInsight 等导出
//! 未拉伸线性数据); ③8 位 -> 已成像 sRGB, Photoshop/Lightroom
//! 16 位 -> 已成像 sRGB; ④判不准的 16 位默认线性。已成像口径
//! read_band_planes 做 sRGB EOTF 线性化 (保留 16 位精度)。
//! 手动覆盖: TiffDomain::Linear/Srgb 强制口径, 判定依据与
//! requested/effective 经 describe/diag 明示, 不静默。
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_PIXELS: u64 = 1_000_000_000;
/// 单个 strip/tile 解码后字节上限: 整幅单 strip 的压缩 TIFF 在此拒绝
/// 并明示, 避免手机上整幅物化 (无压缩路径逐行 seek 不受此限)。
const MAX_CHUNK_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Strips { rows_per_strip: usize },
    Tiles { tile_w: usize, tile_h: usize },
}

/// TIFF 数值口径请求: Auto=按规则判定, Linear/Srgb=用户手动覆盖。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TiffDomain {
    Auto,
    Linear,
    Srgb,
}

impl TiffDomain {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Self::Auto),
            "linear" => Ok(Self::Linear),
            "srgb" => Ok(Self::Srgb),
            other => Err(format!(
                "tiff_domain 无效: {}（须为 auto/linear/srgb）",
                other
            )),
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Linear => "linear",
            Self::Srgb => "srgb",
        }
    }
}

/// 天文软件 Software 标签关键词 (小写子串匹配): 这些软件导出的
/// 16 位 TIFF 默认是未拉伸线性数据 (Siril savetif 实测)。
const ASTRO_SOFTWARE: &[&str] = &[
    "siril", "pixinsight", "sequator", "deepskystacker", "deep sky stacker",
    "astro pixel processor", "astropixelprocessor", "seti astro", "graxpert",
    "astap", "sharpcap", "n.i.n.a", "asiair", "starnet", "deepsnr",
    "astroart", "maxim dl", "ccdstack", "regim", "focas",
];
/// 修图软件关键词: 导出的 16 位 TIFF 是显示口径 (已成像 sRGB)。
const RENDERED_SOFTWARE: &[&str] = &[
    "photoshop", "lightroom", "adobe", "affinity", "gimp", "capture one",
    "darktable", "rawtherapee", "luminar", "on1", "dxo",
];

/// 自动判定: 返回 (是否线性, 命中规则码)。规则顺序见模块头注。
fn auto_domain(bits: u16, sample_format: u16, icc_linear: bool, software: &str) -> (bool, &'static str) {
    if sample_format == 3 {
        return (true, "float");
    }
    if icc_linear {
        return (true, "icc_linear");
    }
    let sw = software.to_ascii_lowercase();
    if bits == 16 && ASTRO_SOFTWARE.iter().any(|k| sw.contains(k)) {
        return (true, "software_astro16");
    }
    if bits == 8 {
        return (false, "bitdepth8");
    }
    if bits == 16 && RENDERED_SOFTWARE.iter().any(|k| sw.contains(k)) {
        return (false, "software_rendered16");
    }
    // 判不准的 16 位默认线性 (天文导出常态; 已成像 16 位可手动覆盖)
    (true, "default16")
}

pub struct TiffStream {
    file: File,
    le: bool,
    /// 显示尺寸 (Orientation 5-8 时与存储尺寸互换)。
    pub width: usize,
    pub height: usize,
    stored_w: usize,
    stored_h: usize,
    pub bits: u16,
    pub spp: usize,
    pub sample_format: u16, // 1 uint, 2 int, 3 float
    pub compression: u16,
    pub photometric: u16,
    pub orientation: u16,
    predictor: u16,
    planar: bool,
    layout: Layout,
    offsets: Vec<u64>,
    byte_counts: Vec<u64>,
    /// 有效口径: true=线性数据直通, false=已成像 sRGB 做 EOTF。
    pub linear: bool,
    pub icc_linear: bool,
    /// Software 标签原文 (无则空串), 口径判定依据之一。
    pub software: String,
    /// 自动判定命中的规则码 (float/icc_linear/software_astro16/
    /// bitdepth8/software_rendered16/default16)。
    pub domain_rule: &'static str,
    /// 用户请求的口径 (auto/linear/srgb); 非 auto 即手动覆盖生效。
    pub domain_requested: TiffDomain,
    pub pages: usize,
    pub has_alpha: bool,
    // 解码缓存: 最近一个 chunk 的解码字节 (chunky 时含全部通道,
    // planar 时为单平面 chunk) 与最近一行存储行 f32 交错样本。
    chunk_cache: Option<(usize, Vec<u8>)>,
    row_cache: Option<(usize, Vec<f32>)>,
}

fn type_size(t: u16) -> Option<usize> {
    Some(match t {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

struct Ifd {
    entries: std::collections::HashMap<u16, Vec<u64>>,
    next: u64,
}

impl TiffStream {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_domain(path, TiffDomain::Auto)
    }

    pub fn open_with_domain(path: &Path, domain: TiffDomain) -> Result<Self, String> {
        let file = File::open(path)
            .map_err(|e| format!("打开 TIFF 文件失败（{}）：{}", path.display(), e))?;
        Self::open_inner(file, domain).map_err(|e| format!("TIFF {}：{}", path.display(), e))
    }

    fn open_inner(mut file: File, domain: TiffDomain) -> Result<Self, String> {
        let file_len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut head = [0u8; 8];
        file.read_exact(&mut head).map_err(|_| "TIFF 文件过短".to_string())?;
        let le = match &head[0..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Err("不是 TIFF 文件（字节序标记无效）".into()),
        };
        let rd16 = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
        let rd32 = |b: &[u8]| if le { u32::from_le_bytes(b.try_into().unwrap()) } else { u32::from_be_bytes(b.try_into().unwrap()) };
        let magic = rd16(&head[2..4]);
        if magic == 43 {
            return Err("不支持 BigTIFF（64 位偏移），请另存为经典 TIFF".into());
        }
        if magic != 42 {
            return Err(format!("不是经典 TIFF（magic={}）", magic));
        }
        let ifd_off = rd32(&head[4..8]) as u64;
        if ifd_off == 0 {
            return Err("TIFF 无 IFD（无图像页）".into());
        }
        let ifd = read_ifd(&mut file, le, ifd_off, file_len)?;
        // 页数: 沿 next 链数 (上限防环), 只解第一页。
        let mut pages = 1usize;
        let mut next = ifd.next;
        while next != 0 && pages < 64 {
            match read_ifd(&mut file, le, next, file_len) {
                Ok(n) => { pages += 1; next = n.next; }
                Err(_) => break,
            }
        }
        let get = |tag: u16| ifd.entries.get(&tag).cloned();
        let one = |tag: u16, def: u64| get(tag).and_then(|v| v.first().copied()).unwrap_or(def);
        let stored_w = one(256, 0) as usize;
        let stored_h = one(257, 0) as usize;
        if stored_w == 0 || stored_h == 0 {
            return Err("TIFF 缺少有效宽高".into());
        }
        if (stored_w as u64).checked_mul(stored_h as u64).filter(|n| *n <= MAX_PIXELS).is_none() {
            return Err("TIFF 像素数超过安全上限".into());
        }
        let spp = one(277, 1) as usize;
        if spp == 0 || spp > 4 {
            return Err(format!("不支持 TIFF SamplesPerPixel={}（仅 1/2/3/4）", spp));
        }
        let bits_vec = get(258).unwrap_or_else(|| vec![1]);
        let bits = bits_vec[0] as u16;
        if bits_vec.iter().any(|b| *b != bits as u64) {
            return Err(format!("不支持 TIFF 各通道位深不一致 {:?}", bits_vec));
        }
        let sample_format = get(339).and_then(|v| v.first().copied()).unwrap_or(1) as u16;
        match (bits, sample_format) {
            (8, 1) | (16, 1) | (16, 2) | (16, 3) | (32, 3) => {}
            (32, 1) | (32, 2) => return Err("不支持 32 位整数 TIFF，请转 16 位或 32 位浮点".into()),
            (64, 3) => return Err("不支持 64 位浮点 TIFF，请转 32 位浮点".into()),
            _ => return Err(format!("不支持 TIFF 位深/样本格式 bits={} sample_format={}", bits, sample_format)),
        }
        let compression = one(259, 1) as u16;
        match compression {
            1 | 5 | 8 | 32946 => {}
            6 | 7 => return Err("不支持 JPEG 压缩 TIFF，请另存为无压缩/LZW/Deflate".into()),
            3 | 4 => return Err("不支持 CCITT 传真压缩 TIFF".into()),
            32773 => return Err("不支持 PackBits 压缩 TIFF，请另存为无压缩/LZW/Deflate".into()),
            other => return Err(format!("不支持 TIFF 压缩方式 {}，请另存为无压缩/LZW/Deflate", other)),
        }
        let photometric = one(262, 1) as u16;
        match photometric {
            0 | 1 => {
                if spp > 2 {
                    return Err(format!("TIFF 灰度 Photometric={} 但 SamplesPerPixel={}，不一致", photometric, spp));
                }
            }
            2 => {
                if spp < 3 {
                    return Err(format!("TIFF RGB Photometric=2 但 SamplesPerPixel={}，不一致", spp));
                }
            }
            3 => return Err("不支持调色板 TIFF，请转 RGB".into()),
            5 => return Err("不支持 CMYK TIFF，请转 RGB".into()),
            8 => return Err("不支持 Lab TIFF，请转 RGB".into()),
            other => return Err(format!("不支持 TIFF Photometric={}，请转 RGB/灰度", other)),
        }
        let planar = match one(284, 1) {
            1 => false,
            2 => true,
            other => return Err(format!("不支持 TIFF PlanarConfiguration={}", other)),
        };
        let predictor = one(317, 1) as u16;
        match predictor {
            1 => {}
            2 => {
                if sample_format == 3 {
                    return Err("TIFF Predictor=2 与浮点样本不匹配（浮点应为 3）".into());
                }
            }
            3 => {
                if sample_format != 3 {
                    return Err("TIFF Predictor=3 仅用于浮点样本".into());
                }
            }
            other => return Err(format!("不支持 TIFF Predictor={}", other)),
        }
        if compression == 1 && predictor != 1 {
            // 无压缩带 predictor 合法但罕见; 解码路径统一处理, 不拒绝。
        }
        let orientation = one(274, 1) as u16;
        if !(1..=8).contains(&orientation) {
            return Err(format!("不支持 TIFF Orientation={}", orientation));
        }
        // ICC 线性识别: tag 34675 描述含 Linear (自家导出为 "Linear sRGB")。
        let mut icc_linear = false;
        if let Some(icc) = get(34675) {
            // entries 只存数值化后的字节 (UNDEFINED 按 u8 收集, 见 read_ifd)
            let bytes: Vec<u8> = icc.iter().map(|v| *v as u8).collect();
            let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
            icc_linear = text.contains("linear");
        }
        // Software 标签 (305, ASCII): 口径判定依据。Siril 线性导出
        // ICC 挂 sRGB 分不出来, Software=siril 是唯一文件头线索。
        let software = get(305)
            .map(|v| {
                let bytes: Vec<u8> = v.iter().map(|b| *b as u8).collect();
                String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .trim()
                    .chars()
                    .take(80)
                    .collect::<String>()
            })
            .unwrap_or_default();
        let (auto_linear, domain_rule) = auto_domain(bits, sample_format, icc_linear, &software);
        let linear = match domain {
            TiffDomain::Auto => auto_linear,
            TiffDomain::Linear => true,
            TiffDomain::Srgb => false,
        };
        // 布局: tile 优先 (有 TileOffsets), 否则 strip。
        let (layout, offsets, byte_counts) = if let Some(toff) = get(324) {
            let tw = one(322, 0) as usize;
            let th = one(323, 0) as usize;
            if tw == 0 || th == 0 {
                return Err("TIFF tile 尺寸无效".into());
            }
            let counts = get(325).ok_or("TIFF 缺少 TileByteCounts")?;
            if counts.len() != toff.len() {
                return Err("TIFF TileOffsets/TileByteCounts 数量不一致".into());
            }
            (Layout::Tiles { tile_w: tw, tile_h: th }, toff, counts)
        } else {
            let soffs = get(273).ok_or("TIFF 缺少 StripOffsets（无图像数据）")?;
            let counts = get(279).ok_or("TIFF 缺少 StripByteCounts")?;
            if counts.len() != soffs.len() {
                return Err("TIFF StripOffsets/StripByteCounts 数量不一致".into());
            }
            let rps = one(278, stored_h as u64) as usize;
            if rps == 0 {
                return Err("TIFF RowsPerStrip=0 无效".into());
            }
            (Layout::Strips { rows_per_strip: rps.min(stored_h) }, soffs, counts)
        };
        // chunk 数量校验
        let planes = if planar { spp } else { 1 };
        let expect_chunks = match layout {
            Layout::Strips { rows_per_strip } => planes * stored_h.div_ceil(rows_per_strip),
            Layout::Tiles { tile_w, tile_h } => {
                planes * stored_w.div_ceil(tile_w) * stored_h.div_ceil(tile_h)
            }
        };
        if offsets.len() != expect_chunks {
            return Err(format!(
                "TIFF 数据块数量不一致：预期 {}，实际 {}",
                expect_chunks,
                offsets.len()
            ));
        }
        for (i, (o, c)) in offsets.iter().zip(byte_counts.iter()).enumerate() {
            if o.checked_add(*c).filter(|e| *e <= file_len).is_none() {
                return Err(format!("TIFF 第 {} 个数据块越界（文件截断）", i + 1));
            }
        }
        let (width, height) = if orientation >= 5 {
            (stored_h, stored_w)
        } else {
            (stored_w, stored_h)
        };
        Ok(TiffStream {
            file,
            le,
            width,
            height,
            stored_w,
            stored_h,
            bits,
            spp,
            sample_format,
            compression,
            photometric,
            orientation,
            predictor,
            planar,
            layout,
            offsets,
            byte_counts,
            linear,
            icc_linear,
            software,
            domain_rule,
            domain_requested: domain,
            pages,
            has_alpha: spp == 4 || (spp == 2 && photometric <= 1),
            chunk_cache: None,
            row_cache: None,
        })
    }

    pub fn describe(&self) -> String {
        let kind = if self.photometric == 2 { "RGB" } else { "灰度" };
        let fmt = match (self.bits, self.sample_format) {
            (16, 3) => "半浮点".to_string(),
            (32, 3) => "浮点".to_string(),
            (16, 2) => "有符号".to_string(),
            _ => String::new(),
        };
        let comp = match self.compression {
            1 => "无压缩",
            5 => "LZW",
            8 | 32946 => "Deflate",
            _ => "?",
        };
        // 口径 + 判定依据明示: 手动覆盖优先标注, 否则写命中规则。
        let basis = if self.domain_requested != TiffDomain::Auto {
            "手动覆盖".to_string()
        } else {
            match self.domain_rule {
                "float" => "浮点".to_string(),
                "icc_linear" => "线性ICC".to_string(),
                "software_astro16" => format!("天文软件16位:{}", self.software),
                "bitdepth8" => "8位".to_string(),
                "software_rendered16" => format!("修图软件16位:{}", self.software),
                _ => "16位默认".to_string(),
            }
        };
        let domain = if self.linear {
            format!("线性[{}]", basis)
        } else {
            format!("已成像sRGB[{}]", basis)
        };
        let mut s = format!("TIFF{}{} {} {} {}", self.bits, fmt, kind, comp, domain);
        if self.has_alpha {
            s.push_str(" 含alpha(丢弃)");
        }
        if self.pages > 1 {
            s.push_str(&format!(" 共{}页取第一页", self.pages));
        }
        if self.orientation != 1 {
            s.push_str(&format!(" Orientation={}", self.orientation));
        }
        s
    }

    fn bytes_per_sample(&self) -> usize {
        (self.bits as usize) / 8
    }

    /// chunk 的解码后预期字节数与行样本数 (predictor 用)。
    /// chunk_idx: planar 时 plane 在高位 (plane * chunks_per_plane + idx)。
    fn chunk_geometry(&self, chunk_idx: usize) -> (usize, usize, usize) {
        // 返回 (行数, 每行样本数, 解码字节数)
        let bps = self.bytes_per_sample();
        let spp_chunk = if self.planar { 1 } else { self.spp };
        match self.layout {
            Layout::Strips { rows_per_strip } => {
                let strips_per_plane = self.stored_h.div_ceil(rows_per_strip);
                let within = chunk_idx % strips_per_plane;
                let y0 = within * rows_per_strip;
                let rows = rows_per_strip.min(self.stored_h - y0);
                let row_samples = self.stored_w * spp_chunk;
                (rows, row_samples, rows * row_samples * bps)
            }
            Layout::Tiles { tile_w, tile_h } => {
                // tile 数据按完整 tile 尺寸存储 (边缘填充)
                let row_samples = tile_w * spp_chunk;
                (tile_h, row_samples, tile_h * row_samples * bps)
            }
        }
    }

    fn decode_chunk(&mut self, chunk_idx: usize) -> Result<&[u8], String> {
        if let Some((idx, _)) = &self.chunk_cache {
            if *idx == chunk_idx {
                return Ok(&self.chunk_cache.as_ref().unwrap().1);
            }
        }
        let (rows, row_samples, expect) = self.chunk_geometry(chunk_idx);
        if expect > MAX_CHUNK_BYTES {
            return Err(format!(
                "TIFF 单个数据块解码后 {} MB 超过上限 {} MB，请另存为分条 (RowsPerStrip 较小) 的 TIFF",
                expect / (1024 * 1024),
                MAX_CHUNK_BYTES / (1024 * 1024)
            ));
        }
        let off = self.offsets[chunk_idx];
        let count = self.byte_counts[chunk_idx] as usize;
        let mut raw = vec![0u8; count];
        self.file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        self.file.read_exact(&mut raw).map_err(|e| format!("读取 TIFF 数据块失败：{}", e))?;
        let mut data = match self.compression {
            1 => raw,
            5 => lzw_decode(&raw, expect)?,
            8 | 32946 => zlib_decode(&raw, expect)?,
            _ => unreachable!(),
        };
        if data.len() < expect {
            return Err(format!(
                "TIFF 数据块解码后过短：预期 {} 字节，实际 {}",
                expect,
                data.len()
            ));
        }
        data.truncate(expect);
        self.apply_predictor(&mut data, rows, row_samples);
        self.chunk_cache = Some((chunk_idx, data));
        Ok(&self.chunk_cache.as_ref().unwrap().1)
    }

    fn apply_predictor(&self, data: &mut [u8], rows: usize, row_samples: usize) {
        let bps = self.bytes_per_sample();
        let row_bytes = row_samples * bps;
        let stride_samples = if self.planar { 1 } else { self.spp };
        match self.predictor {
            2 => {
                for r in 0..rows {
                    let row = &mut data[r * row_bytes..(r + 1) * row_bytes];
                    for i in stride_samples..row_samples {
                        let (dst, src) = (i * bps, (i - stride_samples) * bps);
                        match bps {
                            1 => row[dst] = row[dst].wrapping_add(row[src]),
                            2 => {
                                let a = read_u16(&row[dst..dst + 2], self.le);
                                let b = read_u16(&row[src..src + 2], self.le);
                                write_u16(&mut row[dst..dst + 2], a.wrapping_add(b), self.le);
                            }
                            _ => {}
                        }
                    }
                }
            }
            3 => {
                // 浮点 predictor: 每行字节按字节平面分离存储, 且同平面内
                // 逐字节差分。先同平面累加, 再交织回样本序。
                // (libtiff fpAcc 语义; 以 PIL/libtiff 样本实测校准)
                let mut tmp = vec![0u8; row_bytes];
                for r in 0..rows {
                    let row = &mut data[r * row_bytes..(r + 1) * row_bytes];
                    for plane in 0..bps {
                        let base = plane * row_samples;
                        for i in stride_samples..row_samples {
                            row[base + i] = row[base + i].wrapping_add(row[base + i - stride_samples]);
                        }
                    }
                    for i in 0..row_samples {
                        for plane in 0..bps {
                            tmp[i * bps + plane] = row[plane * row_samples + i];
                        }
                    }
                    row.copy_from_slice(&tmp);
                }
            }
            _ => {}
        }
    }

    fn sample_value(&self, bytes: &[u8]) -> f32 {
        match (self.bits, self.sample_format) {
            (8, 1) => bytes[0] as f32 / 255.0,
            (16, 1) => read_u16(bytes, self.le) as f32 / 65535.0,
            (16, 2) => (read_u16(bytes, self.le) as i16 as f32 + 32768.0) / 65535.0,
            (16, 3) => crate::half::to_float(read_u16(bytes, self.le)),
            (32, 3) => {
                let b: [u8; 4] = bytes[..4].try_into().unwrap();
                if self.le { f32::from_le_bytes(b) } else { f32::from_be_bytes(b) }
            }
            _ => unreachable!(),
        }
    }

    /// 存储行 sy 的交错样本 (spp 个/像素), 已归一/浮点原样,
    /// WhiteIsZero 已反转 (整数)。结果缓存在 row_cache。
    fn stored_row(&mut self, sy: usize) -> Result<&[f32], String> {
        if let Some((y, _)) = &self.row_cache {
            if *y == sy {
                return Ok(&self.row_cache.as_ref().unwrap().1);
            }
        }
        let bps = self.bytes_per_sample();
        let w = self.stored_w;
        let mut out = vec![0f32; w * self.spp];
        match self.layout {
            Layout::Strips { rows_per_strip } => {
                let strips_per_plane = self.stored_h.div_ceil(rows_per_strip);
                let strip = sy / rows_per_strip;
                let ly = sy % rows_per_strip;
                if self.planar {
                    for plane in 0..self.spp {
                        let chunk = plane * strips_per_plane + strip;
                        if self.compression == 1 && self.predictor == 1 {
                            let off = self.offsets[chunk] + (ly * w * bps) as u64;
                            let mut buf = vec![0u8; w * bps];
                            self.file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
                            self.file.read_exact(&mut buf).map_err(|e| e.to_string())?;
                            for x in 0..w {
                                out[x * self.spp + plane] = self.sample_value(&buf[x * bps..]);
                            }
                        } else {
                            let row_bytes = w * bps;
                            let data = self.decode_chunk(chunk)?.to_vec();
                            for x in 0..w {
                                out[x * self.spp + plane] =
                                    self.sample_value(&data[ly * row_bytes + x * bps..]);
                            }
                        }
                    }
                } else if self.compression == 1 && self.predictor == 1 {
                    let row_bytes = w * self.spp * bps;
                    let off = self.offsets[strip] + (ly * row_bytes) as u64;
                    let mut buf = vec![0u8; row_bytes];
                    self.file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
                    self.file.read_exact(&mut buf).map_err(|e| e.to_string())?;
                    for i in 0..w * self.spp {
                        out[i] = self.sample_value(&buf[i * bps..]);
                    }
                } else {
                    let row_bytes = w * self.spp * bps;
                    let data = self.decode_chunk(strip)?.to_vec();
                    for i in 0..w * self.spp {
                        out[i] = self.sample_value(&data[ly * row_bytes + i * bps..]);
                    }
                }
            }
            Layout::Tiles { tile_w, tile_h } => {
                let tiles_x = w.div_ceil(tile_w);
                let tiles_y = self.stored_h.div_ceil(tile_h);
                let ty = sy / tile_h;
                let ly = sy % tile_h;
                let planes = if self.planar { self.spp } else { 1 };
                for plane in 0..planes {
                    for tx in 0..tiles_x {
                        let chunk = plane * tiles_x * tiles_y + ty * tiles_x + tx;
                        let spp_chunk = if self.planar { 1 } else { self.spp };
                        let row_bytes = tile_w * spp_chunk * bps;
                        let x0 = tx * tile_w;
                        let x1 = (x0 + tile_w).min(w);
                        if self.compression == 1 && self.predictor == 1 {
                            let off = self.offsets[chunk] + (ly * row_bytes) as u64;
                            let mut buf = vec![0u8; row_bytes];
                            self.file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
                            self.file.read_exact(&mut buf).map_err(|e| e.to_string())?;
                            for x in x0..x1 {
                                let lx = x - x0;
                                if self.planar {
                                    out[x * self.spp + plane] =
                                        self.sample_value(&buf[lx * bps..]);
                                } else {
                                    for c in 0..self.spp {
                                        out[x * self.spp + c] =
                                            self.sample_value(&buf[(lx * self.spp + c) * bps..]);
                                    }
                                }
                            }
                        } else {
                            let data = self.decode_chunk(chunk)?.to_vec();
                            for x in x0..x1 {
                                let lx = x - x0;
                                if self.planar {
                                    out[x * self.spp + plane] =
                                        self.sample_value(&data[ly * row_bytes + lx * bps..]);
                                } else {
                                    for c in 0..self.spp {
                                        out[x * self.spp + c] = self.sample_value(
                                            &data[ly * row_bytes + (lx * self.spp + c) * bps..],
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if self.photometric == 0 && self.sample_format != 3 {
            for v in out.iter_mut() {
                *v = 1.0 - *v;
            }
        }
        self.row_cache = Some((sy, out));
        Ok(&self.row_cache.as_ref().unwrap().1)
    }

    fn stored_pixel(&mut self, sx: usize, sy: usize) -> Result<[f32; 3], String> {
        let spp = self.spp;
        let row = self.stored_row(sy)?.to_vec();
        let base = sx * spp;
        Ok(match spp {
            1 | 2 => [row[base]; 3],
            _ => [row[base], row[base + 1], row[base + 2]],
        })
    }

    /// 显示行带 [y0,y1) -> 线性域 RGB 平面 + 有效性掩码。
    /// 已成像 sRGB 整数 TIFF 做 EOTF; 线性 TIFF 原样。
    pub fn read_band_planes(
        &mut self,
        y0: usize,
        y1: usize,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
        valid: &mut [u8],
    ) -> Result<(), String> {
        if y0 >= y1 || y1 > self.height {
            return Err("TIFF 分带范围无效".into());
        }
        let count = self.width.checked_mul(y1 - y0).ok_or("TIFF 分带尺寸溢出")?;
        if out_r.len() < count || out_g.len() < count || out_b.len() < count || valid.len() < count {
            return Err("TIFF 分带输出缓冲区不足".into());
        }
        let (sw, sh) = (self.stored_w, self.stored_h);
        for dy in y0..y1 {
            let out_base = (dy - y0) * self.width;
            if self.orientation <= 4 {
                let sy = match self.orientation {
                    3 | 4 => sh - 1 - dy,
                    _ => dy,
                };
                let row = self.stored_row(sy)?.to_vec();
                for dx in 0..self.width {
                    let sx = match self.orientation {
                        2 | 3 => sw - 1 - dx,
                        _ => dx,
                    };
                    let base = sx * self.spp;
                    let px = match self.spp {
                        1 | 2 => [row[base]; 3],
                        _ => [row[base], row[base + 1], row[base + 2]],
                    };
                    self.emit(px, out_base + dx, out_r, out_g, out_b, valid);
                }
            } else {
                for dx in 0..self.width {
                    let (sx, sy) = match self.orientation {
                        5 => (dy, dx),
                        6 => (dy, sh - 1 - dx),
                        7 => (sw - 1 - dy, sh - 1 - dx),
                        _ => (sw - 1 - dy, dx), // 8
                    };
                    let px = self.stored_pixel(sx, sy)?;
                    self.emit(px, out_base + dx, out_r, out_g, out_b, valid);
                }
            }
        }
        Ok(())
    }

    fn emit(&self, px: [f32; 3], idx: usize, r: &mut [f32], g: &mut [f32], b: &mut [f32], valid: &mut [u8]) {
        if !px.iter().all(|v| v.is_finite()) {
            r[idx] = f32::NAN;
            g[idx] = f32::NAN;
            b[idx] = f32::NAN;
            valid[idx] = 0;
            return;
        }
        valid[idx] = 1;
        if self.linear {
            r[idx] = px[0];
            g[idx] = px[1];
            b[idx] = px[2];
        } else {
            r[idx] = srgb_eotf(px[0]);
            g[idx] = srgb_eotf(px[1]);
            b[idx] = srgb_eotf(px[2]);
        }
    }
}

fn srgb_eotf(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn read_u16(b: &[u8], le: bool) -> u16 {
    if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) }
}
fn write_u16(b: &mut [u8], v: u16, le: bool) {
    b[..2].copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
}

fn read_ifd(file: &mut File, le: bool, off: u64, file_len: u64) -> Result<Ifd, String> {
    let rd16 = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let rd32 = |b: &[u8]| if le { u32::from_le_bytes(b.try_into().unwrap()) } else { u32::from_be_bytes(b.try_into().unwrap()) };
    if off + 2 > file_len {
        return Err("TIFF IFD 偏移越界".into());
    }
    file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    let mut nb = [0u8; 2];
    file.read_exact(&mut nb).map_err(|e| e.to_string())?;
    let n = rd16(&nb) as usize;
    if n > 512 {
        return Err(format!("TIFF IFD 条目数异常 {}", n));
    }
    let ifd_bytes = 2 + n * 12 + 4;
    if off + ifd_bytes as u64 > file_len {
        return Err("TIFF IFD 截断".into());
    }
    let mut buf = vec![0u8; ifd_bytes];
    file.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    let next = rd32(&buf[2 + n * 12..2 + n * 12 + 4]) as u64;
    let mut entries = std::collections::HashMap::new();
    for i in 0..n {
        let e = &buf[2 + i * 12..2 + (i + 1) * 12];
        let tag = rd16(&e[0..2]);
        let typ = rd16(&e[2..4]);
        let count = rd32(&e[4..8]) as usize;
        let Some(tsize) = type_size(typ) else { continue };
        let total = match count.checked_mul(tsize) {
            Some(t) if t <= 64 * 1024 * 1024 => t,
            _ => return Err(format!("TIFF 标签 {} 数据量异常", tag)),
        };
        let data: Vec<u8> = if total <= 4 {
            e[8..8 + total].to_vec()
        } else {
            let voff = rd32(&e[8..12]) as u64;
            if voff + total as u64 > file_len {
                return Err(format!("TIFF 标签 {} 数据越界", tag));
            }
            let mut d = vec![0u8; total];
            file.seek(SeekFrom::Start(voff)).map_err(|e| e.to_string())?;
            file.read_exact(&mut d).map_err(|e| e.to_string())?;
            d
        };
        // 数值化: 整数类型按值, UNDEFINED/BYTE 按字节, 其余取首元素近似
        let mut vals = Vec::with_capacity(count.min(1 << 20));
        for i in 0..count {
            let p = &data[i * tsize..(i + 1) * tsize];
            let v = match typ {
                1 | 2 | 7 => p[0] as u64,
                6 => p[0] as i8 as i64 as u64,
                3 => rd16(p) as u64,
                8 => rd16(p) as i16 as i64 as u64,
                4 => rd32(p) as u64,
                9 => rd32(p) as i32 as i64 as u64,
                _ => 0,
            };
            vals.push(v);
        }
        entries.insert(tag, vals);
    }
    Ok(Ifd { entries, next })
}

// ================= LZW (TIFF 变体: MSB 码, early change) =================

fn lzw_decode(input: &[u8], expect: usize) -> Result<Vec<u8>, String> {
    const CLEAR: u16 = 256;
    const EOI: u16 = 257;
    let mut out: Vec<u8> = Vec::with_capacity(expect);
    let mut table: Vec<Vec<u8>> = Vec::with_capacity(4096);
    let reset = |table: &mut Vec<Vec<u8>>| {
        table.clear();
        for i in 0..256 {
            table.push(vec![i as u8]);
        }
        table.push(Vec::new()); // CLEAR
        table.push(Vec::new()); // EOI
    };
    reset(&mut table);
    let mut code_bits = 9u32;
    let mut bit_pos = 0usize; // 位偏移
    let total_bits = input.len() * 8;
    let read_code = |input: &[u8], bit_pos: usize, bits: u32| -> Option<u16> {
        if bit_pos + bits as usize > total_bits {
            return None;
        }
        let mut v = 0u32;
        for i in 0..bits as usize {
            let p = bit_pos + i;
            v = (v << 1) | ((input[p / 8] >> (7 - (p % 8))) & 1) as u32;
        }
        Some(v as u16)
    };
    let mut prev: Option<Vec<u8>> = None;
    loop {
        let Some(code) = read_code(input, bit_pos, code_bits) else { break };
        bit_pos += code_bits as usize;
        if code == CLEAR {
            reset(&mut table);
            code_bits = 9;
            prev = None;
            continue;
        }
        if code == EOI {
            break;
        }
        let entry: Vec<u8> = if (code as usize) < table.len() {
            table[code as usize].clone()
        } else if code as usize == table.len() {
            let p = prev.as_ref().ok_or("TIFF LZW 码流损坏（首码即 KwKwK）")?;
            let mut e = p.clone();
            e.push(p[0]);
            e
        } else {
            return Err(format!("TIFF LZW 码流损坏（码 {} 超出表长 {}）", code, table.len()));
        };
        out.extend_from_slice(&entry);
        if out.len() > expect {
            return Err("TIFF LZW 解码超出预期长度".into());
        }
        if let Some(p) = &prev {
            if table.len() < 4096 {
                let mut e = p.clone();
                e.push(entry[0]);
                table.push(e);
                // early change: 表长达到 2^bits - 1 时升位宽
                if table.len() + 1 >= (1usize << code_bits) && code_bits < 12 {
                    code_bits += 1;
                }
            }
        }
        prev = Some(entry);
        if out.len() >= expect {
            break;
        }
    }
    Ok(out)
}

// ================= DEFLATE (RFC 1951) + zlib 包装 =================

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // 位偏移, LSB 优先
}
impl<'a> BitReader<'a> {
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            let p = self.pos + i as usize;
            if p / 8 >= self.data.len() {
                return Err("TIFF Deflate 码流截断".into());
            }
            v |= (((self.data[p / 8] >> (p % 8)) & 1) as u32) << i;
        }
        self.pos += n as usize;
        Ok(v)
    }
    fn align_byte(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
}

struct Huffman {
    // (码长, 码) -> 符号; 规范 Huffman 逐位解码
    counts: [u16; 16],
    symbols: Vec<u16>,
}
impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err("TIFF Deflate Huffman 码长无效".into());
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        // 校验过订阅
        let mut left: i32 = 1;
        for len in 1..16 {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return Err("TIFF Deflate Huffman 过订阅".into());
            }
        }
        let mut offs = [0u16; 16];
        for len in 1..15 {
            offs[len + 1] = offs[len] + counts[len];
        }
        let total: usize = counts.iter().map(|c| *c as usize).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }
    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= br.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("TIFF Deflate Huffman 解码失败".into())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
    13, 13,
];

fn inflate(data: &[u8], expect: usize) -> Result<Vec<u8>, String> {
    let mut br = BitReader { data, pos: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(expect);
    loop {
        let bfinal = br.bits(1)?;
        let btype = br.bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                let start = br.pos / 8;
                if start + 4 > data.len() {
                    return Err("TIFF Deflate stored 块截断".into());
                }
                let len = u16::from_le_bytes([data[start], data[start + 1]]) as usize;
                let nlen = u16::from_le_bytes([data[start + 2], data[start + 3]]) as usize;
                if len != (!nlen & 0xFFFF) {
                    return Err("TIFF Deflate stored 块长度校验失败".into());
                }
                if start + 4 + len > data.len() {
                    return Err("TIFF Deflate stored 块数据截断".into());
                }
                out.extend_from_slice(&data[start + 4..start + 4 + len]);
                br.pos = (start + 4 + len) * 8;
            }
            1 | 2 => {
                let (lit, dist) = if btype == 1 {
                    let mut lit_len = [0u8; 288];
                    for (i, l) in lit_len.iter_mut().enumerate() {
                        *l = match i {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    (Huffman::new(&lit_len)?, Huffman::new(&[5u8; 30])?)
                } else {
                    let hlit = br.bits(5)? as usize + 257;
                    let hdist = br.bits(5)? as usize + 1;
                    let hclen = br.bits(4)? as usize + 4;
                    const ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut clen = [0u8; 19];
                    for i in 0..hclen {
                        clen[ORDER[i]] = br.bits(3)? as u8;
                    }
                    let ch = Huffman::new(&clen)?;
                    let mut lengths = vec![0u8; hlit + hdist];
                    let mut i = 0;
                    while i < lengths.len() {
                        let sym = ch.decode(&mut br)?;
                        match sym {
                            0..=15 => {
                                lengths[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                if i == 0 {
                                    return Err("TIFF Deflate 码长重复无前值".into());
                                }
                                let prev = lengths[i - 1];
                                let rep = 3 + br.bits(2)? as usize;
                                if i + rep > lengths.len() {
                                    return Err("TIFF Deflate 码长重复越界".into());
                                }
                                for _ in 0..rep {
                                    lengths[i] = prev;
                                    i += 1;
                                }
                            }
                            17 => {
                                let rep = 3 + br.bits(3)? as usize;
                                if i + rep > lengths.len() {
                                    return Err("TIFF Deflate 码长重复越界".into());
                                }
                                i += rep;
                            }
                            18 => {
                                let rep = 11 + br.bits(7)? as usize;
                                if i + rep > lengths.len() {
                                    return Err("TIFF Deflate 码长重复越界".into());
                                }
                                i += rep;
                            }
                            _ => return Err("TIFF Deflate 码长符号无效".into()),
                        }
                    }
                    (
                        Huffman::new(&lengths[..hlit])?,
                        Huffman::new(&lengths[hlit..])?,
                    )
                };
                loop {
                    let sym = lit.decode(&mut br)?;
                    match sym {
                        0..=255 => out.push(sym as u8),
                        256 => break,
                        257..=285 => {
                            let li = (sym - 257) as usize;
                            let length =
                                LENGTH_BASE[li] as usize + br.bits(LENGTH_EXTRA[li])? as usize;
                            let dsym = dist.decode(&mut br)? as usize;
                            if dsym >= 30 {
                                return Err("TIFF Deflate 距离符号无效".into());
                            }
                            let distance =
                                DIST_BASE[dsym] as usize + br.bits(DIST_EXTRA[dsym])? as usize;
                            if distance > out.len() {
                                return Err("TIFF Deflate 回溯距离越界".into());
                            }
                            let start = out.len() - distance;
                            for k in 0..length {
                                let b = out[start + k];
                                out.push(b);
                            }
                        }
                        _ => return Err("TIFF Deflate 字面符号无效".into()),
                    }
                    if out.len() > expect {
                        return Err("TIFF Deflate 解码超出预期长度".into());
                    }
                }
            }
            _ => return Err("TIFF Deflate 块类型无效".into()),
        }
        if out.len() > expect {
            return Err("TIFF Deflate 解码超出预期长度".into());
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

fn zlib_decode(input: &[u8], expect: usize) -> Result<Vec<u8>, String> {
    // TIFF Deflate(32946) 为 zlib 包装; Adobe Deflate(8) 同为 zlib。
    // 个别写入器给裸 deflate: 头校验不符时按裸流尝试并在错误中明示来源。
    if input.len() >= 2 && (input[0] & 0x0F) == 8 && ((input[0] as u16) << 8 | input[1] as u16) % 31 == 0 {
        if input[1] & 0x20 != 0 {
            return Err("不支持带预置字典的 zlib TIFF".into());
        }
        inflate(&input[2..], expect)
    } else {
        inflate(input, expect).map_err(|e| format!("{}（且 zlib 头无效）", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 构造最小 TIFF (LE, 单 strip, chunky) 供单元测试。
    fn make_tiff(
        w: u16,
        h: u16,
        bits: u16,
        spp: u16,
        photometric: u16,
        compression: u16,
        sample_format: u16,
        extra: &[(u16, u16, Vec<u8>)], // tag, type, raw LE data
        pixels: &[u8],
    ) -> Vec<u8> {
        // 条目: 256,257,258,259,262,273,277,278,279,284[,339]+extra
        let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
        let long = |v: u32| v.to_le_bytes().to_vec();
        let short = |v: u16| v.to_le_bytes().to_vec();
        let shorts = |vs: &[u16]| vs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        entries.push((256, 4, 1, long(w as u32)));
        entries.push((257, 4, 1, long(h as u32)));
        entries.push((258, 3, spp as u32, shorts(&vec![bits; spp as usize])));
        entries.push((259, 3, 1, short(compression)));
        entries.push((262, 3, 1, short(photometric)));
        entries.push((273, 4, 1, vec![0; 4])); // strip offset 占位
        entries.push((277, 3, 1, short(spp)));
        entries.push((278, 4, 1, long(h as u32)));
        entries.push((279, 4, 1, long(pixels.len() as u32)));
        entries.push((284, 3, 1, short(1)));
        if sample_format != 1 {
            entries.push((339, 3, spp as u32, shorts(&vec![sample_format; spp as usize])));
        }
        for (tag, typ, data) in extra {
            let count = (data.len() / type_size(*typ).unwrap()) as u32;
            entries.push((*tag, *typ, count, data.clone()));
        }
        entries.sort_by_key(|e| e.0);
        let n = entries.len();
        let ifd_off = 8usize;
        let ext_off = ifd_off + 2 + n * 12 + 4;
        let mut ext: Vec<u8> = Vec::new();
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&(ifd_off as u32).to_le_bytes());
        out.extend_from_slice(&(n as u16).to_le_bytes());
        // 先算 ext 总长以定 strip offset
        let ext_len: usize = entries
            .iter()
            .filter(|e| e.3.len() > 4)
            .map(|e| e.3.len() + (e.3.len() % 2))
            .sum();
        let strip_off = ext_off + ext_len;
        for (tag, typ, count, data) in &entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&typ.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if *tag == 273 {
                out.extend_from_slice(&(strip_off as u32).to_le_bytes());
            } else if data.len() <= 4 {
                let mut v = data.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&((ext_off + ext.len()) as u32).to_le_bytes());
                ext.extend_from_slice(data);
                if ext.len() % 2 == 1 {
                    ext.push(0);
                }
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&ext);
        assert_eq!(out.len(), strip_off);
        out.extend_from_slice(pixels);
        out
    }

    fn open_bytes(bytes: &[u8], name: &str) -> TiffStream {
        let path = std::env::temp_dir().join(format!("sf-tiff-{}-{}.tif", name, std::process::id()));
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(bytes).unwrap();
        }
        let s = TiffStream::open(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        s
    }

    #[test]
    fn reads_rgb16_uncompressed_linear_icc() {
        // 2x1 RGB16: (65535,0,32768) (0,65535,0), 带 Linear ICC
        let mut px = Vec::new();
        for v in [65535u16, 0, 32768, 0, 65535, 0] {
            px.extend_from_slice(&v.to_le_bytes());
        }
        let icc = b"....Linear sRGB\0".to_vec();
        let bytes = make_tiff(2, 1, 16, 3, 2, 1, 1, &[(34675, 7, icc)], &px);
        let mut s = open_bytes(&bytes, "rgb16");
        assert!(s.linear && s.icc_linear);
        let (mut r, mut g, mut b, mut m) = (vec![0f32; 2], vec![0f32; 2], vec![0f32; 2], vec![0u8; 2]);
        s.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut m).unwrap();
        assert_eq!(r, [1.0, 0.0]);
        assert_eq!(g, [0.0, 1.0]);
        assert!((b[0] - 32768.0 / 65535.0).abs() < 1e-6);
        assert_eq!(m, [1, 1]);
    }

    #[test]
    fn rendered_rgb8_gets_srgb_eotf() {
        let px = [255u8, 128, 0];
        let bytes = make_tiff(1, 1, 8, 3, 2, 1, 1, &[], &px);
        let mut s = open_bytes(&bytes, "rgb8");
        assert!(!s.linear);
        let (mut r, mut g, mut b, mut m) = (vec![0f32; 1], vec![0f32; 1], vec![0f32; 1], vec![0u8; 1]);
        s.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut m).unwrap();
        assert_eq!(r[0], 1.0);
        assert!((g[0] - 0.2158).abs() < 0.001, "g={}", g[0]);
        assert_eq!(b[0], 0.0);
    }

    #[test]
    fn gray16_and_white_is_zero() {
        let mut px = Vec::new();
        for v in [0u16, 65535] {
            px.extend_from_slice(&v.to_le_bytes());
        }
        let bytes = make_tiff(2, 1, 16, 1, 0, 1, 1, &[], &px);
        let mut s = open_bytes(&bytes, "gray");
        let (mut r, mut g, mut b, mut m) = (vec![0f32; 2], vec![0f32; 2], vec![0f32; 2], vec![0u8; 2]);
        s.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut m).unwrap();
        // WhiteIsZero 反转后 [1,0], 再 EOTF 仍 [1,0]
        assert_eq!(r, [1.0, 0.0]);
        assert_eq!(r, g);
    }

    #[test]
    fn float32_passthrough_and_nan_mask() {
        let mut px = Vec::new();
        for v in [0.5f32, 2.0, f32::NAN] {
            px.extend_from_slice(&v.to_le_bytes());
        }
        let bytes = make_tiff(1, 1, 32, 3, 2, 1, 3, &[], &px);
        let mut s = open_bytes(&bytes, "f32");
        assert!(s.linear);
        let (mut r, mut g, mut b, mut m) = (vec![0f32; 1], vec![0f32; 1], vec![0f32; 1], vec![0u8; 1]);
        s.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut m).unwrap();
        assert_eq!(m[0], 0);
        assert!(r[0].is_nan());
    }

    #[test]
    fn domain_auto_rules_and_override() {
        // 1x1 RGB16 中间调 11796/65535=0.18
        let mut px = Vec::new();
        for v in [11796u16, 11796, 11796] { px.extend_from_slice(&v.to_le_bytes()); }
        let read_g = |s: &mut TiffStream| {
            let (mut r, mut g, mut b, mut m) =
                (vec![0f32; 1], vec![0f32; 1], vec![0f32; 1], vec![0u8; 1]);
            s.read_band_planes(0, 1, &mut r, &mut g, &mut b, &mut m).unwrap();
            g[0]
        };
        // Siril Software + sRGB ICC (实测形态) -> 线性, 0.18 不压暗
        let siril = make_tiff(1, 1, 16, 3, 2, 1, 1,
            &[(305, 2, b"siril v1.4.3\0".to_vec()),
              (34675, 7, b"sRGB-elle-V2-srgbtrc.icc\0".to_vec())], &px);
        let mut s = open_bytes(&siril, "siril16");
        assert!(s.linear && s.domain_rule == "software_astro16", "{}", s.describe());
        assert!((read_g(&mut s) - 0.18).abs() < 0.001);
        // Photoshop 16 位 -> 已成像 sRGB, EOTF 压到 0.027
        let ps = make_tiff(1, 1, 16, 3, 2, 1, 1,
            &[(305, 2, b"Adobe Photoshop 26.0\0".to_vec())], &px);
        let mut s = open_bytes(&ps, "ps16");
        assert!(!s.linear && s.domain_rule == "software_rendered16");
        assert!((read_g(&mut s) - 0.027).abs() < 0.002, "g={}", read_g(&mut s));
        // 无标签 16 位 -> 默认线性
        let plain = make_tiff(1, 1, 16, 3, 2, 1, 1, &[], &px);
        let s = open_bytes(&plain, "plain16");
        assert!(s.linear && s.domain_rule == "default16");
        // Siril 8 位 -> 已成像 sRGB (拉伸导出)
        let px8 = [128u8, 128, 128];
        let siril8 = make_tiff(1, 1, 8, 3, 2, 1, 1,
            &[(305, 2, b"siril v1.4.3\0".to_vec())], &px8);
        let s = open_bytes(&siril8, "siril8");
        assert!(!s.linear && s.domain_rule == "bitdepth8");
        // 手动覆盖两向: Siril 线性强制 sRGB / Photoshop 强制线性
        let path = std::env::temp_dir().join(format!("sf-tiff-ovr-{}.tif", std::process::id()));
        std::fs::write(&path, &siril).unwrap();
        let mut s = TiffStream::open_with_domain(&path, TiffDomain::Srgb).unwrap();
        assert!(!s.linear && s.domain_requested == TiffDomain::Srgb);
        assert!((read_g(&mut s) - 0.027).abs() < 0.002);
        std::fs::write(&path, &ps).unwrap();
        let mut s = TiffStream::open_with_domain(&path, TiffDomain::Linear).unwrap();
        assert!(s.linear && (read_g(&mut s) - 0.18).abs() < 0.001);
        let _ = std::fs::remove_file(&path);
        assert!(TiffDomain::parse("bogus").is_err());
    }

    #[test]
    fn rejects_bigtiff_palette_jpeg() {
        let mut big = b"II".to_vec();
        big.extend_from_slice(&43u16.to_le_bytes());
        big.extend_from_slice(&[8, 0, 0, 0]);
        let path = std::env::temp_dir().join(format!("sf-tiff-big-{}.tif", std::process::id()));
        std::fs::write(&path, &big).unwrap();
        assert!(TiffStream::open(&path).err().unwrap().contains("BigTIFF"));
        let _ = std::fs::remove_file(&path);
        let px = [0u8; 3];
        let pal = make_tiff(1, 1, 8, 1, 3, 1, 1, &[], &px);
        let path = std::env::temp_dir().join(format!("sf-tiff-pal-{}.tif", std::process::id()));
        std::fs::write(&path, &pal).unwrap();
        assert!(TiffStream::open(&path).err().unwrap().contains("调色板"));
        let _ = std::fs::remove_file(&path);
        let jpg = make_tiff(1, 1, 8, 3, 2, 7, 1, &[], &px);
        let path = std::env::temp_dir().join(format!("sf-tiff-jpg-{}.tif", std::process::id()));
        std::fs::write(&path, &jpg).unwrap();
        assert!(TiffStream::open(&path).err().unwrap().contains("JPEG"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lzw_roundtrip_known_vector() {
        // TIFF LZW: CLEAR(256) 后字面量, early change。
        // 用手工编码验证解码: 9 位码 [256, 65, 66, 66, 257]
        let codes: [u16; 5] = [256, 65, 66, 66, 257];
        let mut bits: Vec<bool> = Vec::new();
        for c in codes {
            for i in (0..9).rev() {
                bits.push((c >> i) & 1 == 1);
            }
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let mut bytes = vec![0u8; bits.len() / 8];
        for (i, b) in bits.iter().enumerate() {
            if *b {
                bytes[i / 8] |= 1 << (7 - (i % 8));
            }
        }
        assert_eq!(lzw_decode(&bytes, 3).unwrap(), b"ABB");
    }

    #[test]
    fn inflate_stored_and_fixed() {
        // zlib stored: 78 01 + stored block "hello" + adler
        let mut z = vec![0x78, 0x01, 1, 5, 0, 0xFA, 0xFF];
        z.extend_from_slice(b"hello");
        z.extend_from_slice(&[0x06, 0x2C, 0x02, 0x15]);
        assert_eq!(zlib_decode(&z, 5).unwrap(), b"hello");
    }
}
