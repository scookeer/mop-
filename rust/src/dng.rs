//! 纯 Rust DNG (RAW) 解码器 — Java 版 DngDecoder 的逐式移植。
//!
//! 支持布局与探测口径与 Java 版完全一致: Compression 7 (无损 JPEG,
//! 无 DRI) 或 1 (未压缩 10/12/14/16 位); CFA 2x2; 必须有 DNGVersion /
//! BlackLevel / WhiteLevel / AsShotNeutral / ColorMatrix1; ActiveArea
//! 奇数偏移判不支持。解码链: Bayer -> 减黑/归一化 -> 双线性去马赛克
//! -> WB -> ColorMatrix1^-1 -> Bradford 适应 D65 -> 线性 sRGB ->
//! Orientation 到显示方向。与 LibRaw 逐像素 bit 级一致 (Bayer 层)。

use std::fmt;

#[derive(Debug, Clone)]
pub struct DngError(pub String);
impl fmt::Display for DngError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for DngError {}
type Res<T> = Result<T, DngError>;
fn err<T>(msg: &str) -> Res<T> {
    Err(DngError(msg.to_string()))
}

#[derive(Debug, Clone)]
pub struct Probe {
    pub supported: bool,
    pub reason: Option<String>,
    pub width: i32,
    pub height: i32,
    pub orientation: i32,
    pub display_width: i32,
    pub display_height: i32,
    pub compression: i32,
    pub bits_per_sample: i32,
    /// [2][2] 通道映射 0=R 1=G 2=B
    pub cfa_ch: [[i32; 2]; 2],
    pub black: [[f64; 2]; 2],
    pub white_level: f64,
    pub neutral: [f64; 3],
    pub color_matrix1: [[f64; 3]; 3],
    /// {offset, length, chunkW, chunkH, originX, originY}
    pub chunks: Vec<[i64; 6]>,
    pub ljpeg_nf: i32,
    pub ljpeg_prec: i32,
    pub little_endian: bool,
    /// OpcodeList 诊断 (镜头暗角 GainMap 等); 空串表示无
    pub lens_note: String,
    /// OpcodeList2 的 GainMap (镜头暗角/色彩阴影), 在原始拜耳数据上应用。
    pub gain_maps: std::sync::Arc<Vec<GainMap>>,
}

impl Probe {
    fn bad(why: &str) -> Probe {
        Probe {
            supported: false,
            reason: Some(why.to_string()),
            width: 0,
            height: 0,
            orientation: 1,
            display_width: 0,
            display_height: 0,
            compression: 0,
            bits_per_sample: 0,
            cfa_ch: [[0; 2]; 2],
            black: [[0.0; 2]; 2],
            white_level: 0.0,
            neutral: [0.0; 3],
            color_matrix1: [[0.0; 3]; 3],
            chunks: Vec::new(),
            ljpeg_nf: 0,
            ljpeg_prec: 0,
            little_endian: true,
            lens_note: String::new(),
            gain_maps: Default::default(),
        }
    }
}

// 解码入口的纵深校验：Probe 是公开结构体，不能假定调用者一定来自 probe()。
// 统一限制像素规模，并校验显示尺寸、CFA 与颜色标定参数，避免伪造/过期 Probe
// 在分配缓冲区或进入像素循环后才触发溢出、越界或 NaN 传播。
fn validate_decode_probe(d: &[u8], p: &Probe) -> Res<usize> {
    if !p.supported {
        return err(&format!("unsupported DNG: {}", p.reason.clone().unwrap_or_default()));
    }
    if d.len() < 8 || !((d[0] == b'I' && d[1] == b'I') || (d[0] == b'M' && d[1] == b'M')) {
        return err("DNG 数据头无效或已截断");
    }
    if (d[0] == b'I') != p.little_endian {
        return err("DNG 字节序与 Probe 不一致");
    }
    if p.width <= 0 || p.height <= 0 {
        return err("DNG 图像尺寸必须为正数");
    }
    let pixels = (p.width as usize).checked_mul(p.height as usize)
        .ok_or_else(|| DngError("DNG 像素数量溢出".into()))?;
    if pixels == 0 || pixels > 250_000_000 {
        return err("DNG 像素数量超出安全上限");
    }
    let (expected_w, expected_h) = if (5..=8).contains(&p.orientation) {
        (p.height, p.width)
    } else if (1..=4).contains(&p.orientation) {
        (p.width, p.height)
    } else {
        return err("DNG Orientation 非法");
    };
    if p.display_width != expected_w || p.display_height != expected_h {
        return err("DNG 显示尺寸与原始尺寸/方向不一致");
    }
    if p.cfa_ch.iter().flatten().any(|&v| !(0..=2).contains(&v)) {
        return err("DNG CFA 通道映射非法");
    }
    if p.chunks.is_empty() {
        return err("DNG 未包含可解码的数据块");
    }
    for c in &p.chunks {
        let (off, len, cw, ch, ox, oy) = (c[0], c[1], c[2], c[3], c[4], c[5]);
        if off < 0 || len <= 0 || cw <= 0 || ch <= 0 || ox < 0 || oy < 0
            || ox.checked_add(cw).map_or(true, |v| v > p.width as i64)
            || oy.checked_add(ch).map_or(true, |v| v > p.height as i64)
            || off.checked_add(len).map_or(true, |v| v > d.len() as i64) {
            return err("DNG 数据块偏移、长度或几何范围非法");
        }
    }
    if !p.white_level.is_finite() || p.white_level <= 0.0
        || p.black.iter().flatten().any(|v| !v.is_finite() || *v >= p.white_level)
        || p.color_matrix1.iter().flatten().any(|v| !v.is_finite())
        || p.neutral.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return err("DNG 黑电平、白电平或颜色标定参数非法");
    }
    let m = &p.color_matrix1;
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det.abs() < 1.0e-12 {
        return err("DNG ColorMatrix1 不可逆或数值病态");
    }
    let transform = cam_to_srgb_matrix(p);
    if transform.iter().flatten().any(|v| !v.is_finite()) {
        return err("DNG 白平衡/色彩适应矩阵产生非有限数值");
    }
    Ok(pixels)
}

fn validate_region(p: &Probe, sx0: i32, sy0: i32, sx1: i32, sy1: i32) -> Res<usize> {
    if sx0 < 0 || sy0 < 0 || sx1 > p.width || sy1 > p.height || sx0 >= sx1 || sy0 >= sy1 {
        return err("DNG 区域坐标越界或区域为空");
    }
    let w = (sx1 - sx0) as usize;
    let h = (sy1 - sy0) as usize;
    w.checked_mul(h).ok_or_else(|| DngError("DNG 区域像素数量溢出".into()))
}

// ================= TIFF 工具 =================

struct Tiff<'a> {
    d: &'a [u8],
    le: bool,
}
impl<'a> Tiff<'a> {
    fn new(d: &'a [u8]) -> Tiff<'a> {
        Tiff { d, le: d[0] == b'I' && d[1] == b'I' }
    }
    fn u16(&self, o: usize) -> i32 {
        if self.le {
            (self.d[o] as i32) | ((self.d[o + 1] as i32) << 8)
        } else {
            ((self.d[o] as i32) << 8) | (self.d[o + 1] as i32)
        }
    }
    fn s16(&self, o: usize) -> i32 {
        self.u16(o) as i16 as i32
    }
    fn u32(&self, o: usize) -> i64 {
        if self.le {
            (self.d[o] as i64)
                | ((self.d[o + 1] as i64) << 8)
                | ((self.d[o + 2] as i64) << 16)
                | ((self.d[o + 3] as i64) << 24)
        } else {
            ((self.d[o] as i64) << 24)
                | ((self.d[o + 1] as i64) << 16)
                | ((self.d[o + 2] as i64) << 8)
                | (self.d[o + 3] as i64)
        }
    }
    fn s32(&self, o: usize) -> i32 {
        self.u32(o) as i32
    }
    fn f32(&self, o: usize) -> f32 {
        f32::from_bits(self.u32(o) as u32)
    }
    fn f64(&self, o: usize) -> f64 {
        let mut bits: u64 = 0;
        if self.le {
            for i in 0..8 {
                bits |= (self.d[o + i] as u64) << (8 * i);
            }
        } else {
            for i in 0..8 {
                bits |= (self.d[o + i] as u64) << (8 * (7 - i));
            }
        }
        f64::from_bits(bits)
    }
    fn tsize(t: i32) -> i64 {
        match t {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        }
    }
    /// IFD 解析: tag -> (type, count, valueOffset)
    /// 在读取任何 IFD 字段前验证目录表和所有外部值区间。
    /// DNG 文件来自相册/外部分享，不能把损坏的 TIFF 偏移直接交给切片索引。
    fn validate_ifd(&self, off: usize) -> Res<()> {
        let head_end = off.checked_add(2).ok_or_else(|| DngError("IFD 偏移溢出".into()))?;
        if head_end > self.d.len() {
            return err("IFD 目录偏移越界");
        }
        let n = self.u16(off) as usize;
        if n > 4096 {
            return err("IFD 条目数量异常");
        }
        let table_bytes = n.checked_mul(12).and_then(|v| v.checked_add(6))
            .ok_or_else(|| DngError("IFD 表长度溢出".into()))?;
        let table_end = off.checked_add(table_bytes)
            .ok_or_else(|| DngError("IFD 表偏移溢出".into()))?;
        if table_end > self.d.len() {
            return err("IFD 目录表不完整");
        }
        for i in 0..n {
            let e = off + 2 + i * 12;
            let ty = self.u16(e + 2);
            let count = self.u32(e + 4);
            if count < 0 || count > 4_000_000 {
                return err("TIFF 字段元素数量异常");
            }
            let unit = match ty {
                1 | 2 | 6 | 7 => 1usize,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                // 保留旧解析器对厂商私有类型的兼容口径：按 1 字节边界检查，
                // 未识别字段不会参与 DNG 核心参数解读。
                _ => 1,
            };
            let total = unit.checked_mul(count as usize)
                .ok_or_else(|| DngError("TIFF 字段长度溢出".into()))?;
            if total > 4 {
                let value_off = self.u32(e + 8) as usize;
                let value_end = value_off.checked_add(total)
                    .ok_or_else(|| DngError("TIFF 字段偏移溢出".into()))?;
                if value_end > self.d.len() {
                    return err("TIFF 字段数据越界");
                }
            }
        }
        Ok(())
    }

    fn ifd(&self, off: usize) -> std::collections::BTreeMap<i32, (i32, i64, usize)> {
        let mut m = std::collections::BTreeMap::new();
        let n = self.u16(off);
        for i in 0..n {
            let e = off + 2 + (i as usize) * 12;
            let tag = self.u16(e);
            let ty = self.u16(e + 2);
            let cnt = self.u32(e + 4);
            let total = Tiff::tsize(ty) * cnt;
            let vo = if total <= 4 { e + 8 } else { self.u32(e + 8) as usize };
            m.insert(tag, (ty, cnt, vo));
        }
        m
    }
    fn ints(&self, ifd: &std::collections::BTreeMap<i32, (i32, i64, usize)>, tag: i32) -> Option<Vec<i64>> {
        let &(ty, cnt, vo) = ifd.get(&tag)?;
        let cnt = cnt as usize;
        let mut out = vec![0i64; cnt];
        let sz = Tiff::tsize(ty) as usize;
        for k in 0..cnt {
            let p = vo + k * sz;
            out[k] = match ty {
                1 | 2 | 6 | 7 => self.d[p] as i64,
                3 => self.u16(p) as i64,
                8 => self.s16(p) as i64,
                4 | 13 => self.u32(p),
                9 => self.s32(p) as i64,
                _ => 0,
            };
        }
        Some(out)
    }
    fn doubles(&self, ifd: &std::collections::BTreeMap<i32, (i32, i64, usize)>, tag: i32) -> Option<Vec<f64>> {
        let &(ty, cnt, vo) = ifd.get(&tag)?;
        let cnt = cnt as usize;
        let mut out = vec![0f64; cnt];
        for k in 0..cnt {
            out[k] = match ty {
                5 => {
                    let n = self.u32(vo + k * 8);
                    let dn = self.u32(vo + k * 8 + 4);
                    if dn == 0 { 0.0 } else { n as f64 / dn as f64 }
                }
                10 => {
                    let n = self.s32(vo + k * 8);
                    let dn = self.s32(vo + k * 8 + 4);
                    if dn == 0 { 0.0 } else { n as f64 / dn as f64 }
                }
                11 => self.f32(vo + k * 4) as f64,
                12 => self.f64(vo + k * 8),
                _ => {
                    let iv = self.ints(ifd, tag)?;
                    *iv.get(k)? as f64
                }
            };
        }
        Some(out)
    }
}

// ================= 探测 =================

pub fn probe(d: &[u8]) -> Probe {
    match probe_inner(d) {
        Ok(p) => p,
        Err(e) => Probe::bad(&format!("解析失败: {}", e.0)),
    }
}

fn probe_inner(d: &[u8]) -> Res<Probe> {
    if d.len() < 8 {
        return Ok(Probe::bad("文件过小"));
    }
    if !((d[0] == b'I' && d[1] == b'I' && d[2] == 42 && d[3] == 0)
        || (d[0] == b'M' && d[1] == b'M' && d[2] == 0 && d[3] == 42))
    {
        return Ok(Probe::bad("不是 TIFF/DNG 文件"));
    }
    let t = Tiff::new(d);
    let ifd_offset = t.u32(4) as usize;
    t.validate_ifd(ifd_offset)?;
    let ifd = t.ifd(ifd_offset);
    if !ifd.contains_key(&50706) {
        return Ok(Probe::bad("缺少 DNGVersion (不是 DNG)"));
    }
    let photo = t.ints(&ifd, 262);
    if photo.as_ref().and_then(|v| v.first()).copied() != Some(32803) {
        return Ok(Probe::bad("Photometric 非 CFA"));
    }
    let spp = t.ints(&ifd, 277);
    if spp.as_ref().and_then(|v| v.first()).map_or(false, |v| *v != 1) {
        return Ok(Probe::bad("SamplesPerPixel 非 1"));
    }
    let wa = t.ints(&ifd, 256);
    let ha = t.ints(&ifd, 257);
    if wa.as_ref().and_then(|v| v.first()).is_none() || ha.as_ref().and_then(|v| v.first()).is_none() {
        return Ok(Probe::bad("缺少宽高"));
    }
    let mut p = Probe::bad("");
    p.reason = None;
    p.little_endian = t.le;
    p.width = wa.as_ref().unwrap()[0].try_into().unwrap_or(0);
    p.height = ha.as_ref().unwrap()[0].try_into().unwrap_or(0);
    let pixels = (p.width as i64).checked_mul(p.height as i64);
    if p.width <= 0 || p.height <= 0 || pixels.is_none() || pixels.unwrap() > 250_000_000 {
        return Ok(Probe::bad("宽高非法或像素总量超过安全上限"));
    }
    let ori = t.ints(&ifd, 274);
    p.orientation = ori.and_then(|v| v.first().copied()).map(|v| v as i32).unwrap_or(1);
    if p.orientation < 1 || p.orientation > 8 {
        p.orientation = 1;
    }
    let swap = p.orientation >= 5;
    p.display_width = if swap { p.height } else { p.width };
    p.display_height = if swap { p.width } else { p.height };

    let cfa_dim = t.ints(&ifd, 33421);
    let cfa_pat = t.ints(&ifd, 33422);
    if cfa_pat.is_none() || cfa_pat.as_ref().unwrap().len() < 4 {
        return Ok(Probe::bad("缺少 CFAPattern"));
    }
    let cfa_pat = cfa_pat.unwrap();
    if let Some(cd) = &cfa_dim {
        if cd.len() < 2 || cd[0] != 2 || cd[1] != 2 {
            return Ok(Probe::bad("CFA 模式非 2x2"));
        }
    }
    let plane_color = t.ints(&ifd, 50710);
    let pc: [i32; 3] = match &plane_color {
        Some(v) if v.len() >= 3 => [v[0] as i32, v[1] as i32, v[2] as i32],
        _ => [0, 1, 2],
    };
    if pc.iter().any(|&v| !(0..=2).contains(&v)) {
        return Ok(Probe::bad("CFA PlaneColor 映射非法"));
    }
    for i in 0..4 {
        let idx = cfa_pat[i] as i32;
        if idx < 0 || idx > 2 {
            return Ok(Probe::bad("CFAPattern 值非法"));
        }
        p.cfa_ch[i / 2][i % 2] = pc[idx as usize];
    }
    let aa = t.ints(&ifd, 50829);
    if let Some(aa) = &aa {
        if aa.len() >= 4 && ((aa[0] & 1) != 0 || (aa[1] & 1) != 0) {
            return Ok(Probe::bad("ActiveArea 奇数偏移 (CFA 相位不一致)"));
        }
    }
    let black = t.doubles(&ifd, 50714);
    if black.is_none() || black.as_ref().unwrap().is_empty() {
        return Ok(Probe::bad("缺少 BlackLevel"));
    }
    let black = black.unwrap();
    let rep_dim = t.ints(&ifd, 50713);
    let (rep_r, rep_c) = match &rep_dim {
        Some(v) if v.len() >= 2 && v[0] > 0 && v[1] > 0 && v[0] <= 64 && v[1] <= 64 => (v[0] as i32, v[1] as i32),
        Some(v) if v.len() >= 2 => return Ok(Probe::bad("BlackLevelRepeatDim 非法")),
        _ => (1, 1),
    };
    for py in 0..2 {
        for px in 0..2 {
            p.black[py][px] = if black.len() == 1 {
                black[0]
            } else if black.len() >= (rep_r * rep_c) as usize {
                black[((py as i32 % rep_r) * rep_c + (px as i32 % rep_c)) as usize]
            } else if black.len() >= 4 {
                black[py * 2 + px]
            } else {
                black[0]
            };
        }
    }
    let white = t.ints(&ifd, 50717);
    match white {
        Some(w) if !w.is_empty() => p.white_level = w[0] as f64,
        Some(_) => return Ok(Probe::bad("WhiteLevel 为空")),
        None => {
            let wd = t.doubles(&ifd, 50717);
            match wd {
                Some(w) if !w.is_empty() => p.white_level = w[0],
                _ => return Ok(Probe::bad("缺少 WhiteLevel")),
            }
        }
    }
    if !p.white_level.is_finite() || p.white_level <= 0.0 || p.black.iter().flatten().any(|v| !v.is_finite() || *v >= p.white_level) {
        return Ok(Probe::bad("WhiteLevel 非法"));
    }
    let neutral = t.doubles(&ifd, 50728);
    if neutral.is_none() || neutral.as_ref().unwrap().len() < 3 {
        return Ok(Probe::bad("缺少 AsShotNeutral"));
    }
    let neutral = neutral.unwrap();
    for i in 0..3 {
        if !neutral[i].is_finite() || neutral[i] <= 0.0 {
            return Ok(Probe::bad("AsShotNeutral 非法"));
        }
        p.neutral[i] = neutral[i];
    }
    let cm = t.doubles(&ifd, 50721);
    if cm.is_none() || cm.as_ref().unwrap().len() < 9 {
        return Ok(Probe::bad("缺少 ColorMatrix1"));
    }
    let cm = cm.unwrap();
    for i in 0..9 {
        if !cm[i].is_finite() {
            return Ok(Probe::bad("ColorMatrix1 含非法数值"));
        }
        p.color_matrix1[i / 3][i % 3] = cm[i];
    }
    let comp = t.ints(&ifd, 259);
    if comp.is_none() {
        return Ok(Probe::bad("缺少 Compression"));
    }
    p.compression = match comp.and_then(|v| v.first().copied()) {
        Some(v) => v as i32,
        None => return Ok(Probe::bad("Compression 字段为空")),
    };
    let bps = t.ints(&ifd, 258);
    p.bits_per_sample = bps.and_then(|v| v.first().copied()).map(|v| v as i32).unwrap_or(16);

    // 几何: 分块优先, 否则条带
    let mut chunks: Vec<[i64; 6]> = Vec::new();
    let tile_w = t.ints(&ifd, 322);
    let tile_h = t.ints(&ifd, 323);
    let tile_off = t.ints(&ifd, 324);
    let tile_cnt = t.ints(&ifd, 325);
    if tile_w.is_some() && tile_h.is_some() && tile_off.is_some() && tile_cnt.is_some() {
        let tw = tile_w.as_ref().and_then(|v| v.first()).copied().unwrap_or(0) as i32;
        let th = tile_h.as_ref().and_then(|v| v.first()).copied().unwrap_or(0) as i32;
        if tw <= 0 || th <= 0 {
            return Ok(Probe::bad("TileWidth/TileLength 非法"));
        }
        let tile_off = tile_off.unwrap();
        let tile_cnt = tile_cnt.unwrap();
        let tiles_x = ((p.width as i64 + tw as i64 - 1) / tw as i64) as usize;
        let tiles_y = ((p.height as i64 + th as i64 - 1) / th as i64) as usize;
        let expected_tiles = tiles_x.checked_mul(tiles_y);
        if tile_off.len() != tile_cnt.len() || expected_tiles != Some(tile_off.len()) {
            return Ok(Probe::bad("分块表数量不一致"));
        }
        for i in 0..tile_off.len() {
            let tx = i % tiles_x;
            let ty = i / tiles_x;
            let tx_px = (tx as i64 * tw as i64) as i32;
            let ty_px = (ty as i64 * th as i64) as i32;
            let cw = i32::min(tw, p.width - tx_px);
            let chh = i32::min(th, p.height - ty_px);
            chunks.push([
                tile_off[i],
                tile_cnt[i],
                cw as i64,
                chh as i64,
                tx_px as i64,
                ty_px as i64,
            ]);
        }
    } else {
        let s_off = t.ints(&ifd, 273);
        let s_cnt = t.ints(&ifd, 279);
        let rps = t.ints(&ifd, 278);
        if s_off.is_none() || s_cnt.is_none() {
            return Ok(Probe::bad("缺少分块/条带表"));
        }
        let s_off = s_off.unwrap();
        let s_cnt = s_cnt.unwrap();
        if s_off.is_empty() || s_off.len() != s_cnt.len() {
            return Ok(Probe::bad("条带偏移/长度表不一致"));
        }
        let mut rows = rps.and_then(|v| v.first().copied()).map(|v| v as i32).unwrap_or(p.height);
        if rows <= 0 {
            rows = p.height;
        }
        let expected_strips = ((p.height as i64 + rows as i64 - 1) / rows as i64) as usize;
        if s_off.len() != expected_strips {
            return Ok(Probe::bad("条带数量与图像高度不匹配"));
        }
        for i in 0..s_off.len() {
            let y0 = (i as i32) * rows;
            let chh = i32::min(rows, p.height - y0);
            if chh <= 0 {
                break;
            }
            chunks.push([s_off[i], s_cnt[i], p.width as i64, chh as i64, 0, y0 as i64]);
        }
    }
    if chunks.is_empty() {
        return Ok(Probe::bad("无数据块"));
    }
    for c in &chunks {
        if c[0] < 0 || c[1] <= 0 || c[0].checked_add(c[1]).is_none()
            || c[0] + c[1] > d.len() as i64 || c[2] <= 0 || c[3] <= 0
            || c[4] < 0 || c[5] < 0 || c[4] + c[2] > p.width as i64 || c[5] + c[3] > p.height as i64 {
            return Ok(Probe::bad("图像数据块偏移、长度或范围非法"));
        }
    }
    p.chunks = chunks;

    if p.compression == 7 {
        let c0 = p.chunks[0];
        let sof = scan_jpeg_header(d, c0[0] as usize, c0[1] as usize);
        if sof.is_none() {
            return Ok(Probe::bad("无损 JPEG 头不完整"));
        }
        let sof = sof.unwrap();
        if sof[3] != 0 {
            return Ok(Probe::bad("无损 JPEG 带重启标记 (DRI), 暂不支持"));
        }
        p.ljpeg_prec = sof[0];
        p.ljpeg_nf = sof[2];
        if p.ljpeg_prec < 10 || p.ljpeg_prec > 16 {
            return Ok(Probe::bad(&format!("无损 JPEG 精度 {} 不支持", p.ljpeg_prec)));
        }
        if p.ljpeg_nf != 1 && p.ljpeg_nf != 2 && p.ljpeg_nf != 4 {
            return Ok(Probe::bad(&format!("无损 JPEG 分量数 {} 不支持", p.ljpeg_nf)));
        }
        if sof[4] != 0 {
            return Ok(Probe::bad("无损 JPEG 分量采样非 1x1"));
        }
    } else if p.compression == 1 {
        if p.bits_per_sample != 16 && p.bits_per_sample != 10 && p.bits_per_sample != 12 && p.bits_per_sample != 14 {
            return Ok(Probe::bad(&format!("未压缩位深 {} 不支持", p.bits_per_sample)));
        }
    } else {
        return Ok(Probe::bad(&format!("DNG 压缩方式 {} 暂不支持（例如 JPEG-XL 压缩 DNG）。请用 Adobe DNG Converter 重新转换为“无压缩”或“无损压缩”的 DNG 后重试", p.compression)));
    }
    p.lens_note = lens_note(&t, &ifd);
    if let Some(&(_, c, vo)) = ifd.get(&51009) {
        if let Some(b) = usize::try_from(c).ok().and_then(|c| vo.checked_add(c)).and_then(|e| t.d.get(vo..e)) {
            p.gain_maps = std::sync::Arc::new(gain_maps_from_list(b));
        }
    }
    p.supported = true;
    Ok(p)
}

// ================= OpcodeList (镜头暗角 GainMap) 诊断 =================

/// 单个 GainMap 的摘要。
#[derive(Clone, Debug, PartialEq)]
pub struct GainMapInfo {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
    pub plane: u32,
    pub planes: u32,
    pub points_v: u32,
    pub points_h: u32,
    pub map_planes: u32,
    pub min_gain: f32,
    pub max_gain: f32,
    pub center_gain: f32,
    pub corner_gain: f32,
}

const OPCODE_LIST_PARSE_ERROR_ID: u32 = u32::MAX;
const MAX_OPCODE_LIST_ENTRIES: usize = 64;
// Bound aggregate GainMap work per list, not only each individual map.
// This prevents a valid-looking list of many large maps from causing excessive CPU work.
const MAX_GAIN_MAP_SAMPLES_PER_LIST: usize = 4_000_000;

fn be32(b: &[u8], o: usize) -> Option<u32> {
    let end = o.checked_add(4)?;
    b.get(o..end).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]))
}

/// 解析 DNG OpcodeList (固定大端): 返回 (GainMap 列表, 其他 opcode id 列表)。
pub fn parse_opcode_list(b: &[u8]) -> (Vec<GainMapInfo>, Vec<u32>) {
    let mut maps = Vec::new();
    let mut others = Vec::new();
    let n = match be32(b, 0) {
        Some(n) => n as usize,
        None => {
            others.push(OPCODE_LIST_PARSE_ERROR_ID);
            return (maps, others);
        }
    };
    if n > MAX_OPCODE_LIST_ENTRIES {
        others.push(OPCODE_LIST_PARSE_ERROR_ID);
        return (maps, others);
    }
    let mut o = 4usize;
    let mut total_gain_samples = 0usize;
    for _ in 0..n {
        let header_end = match o.checked_add(16) {
            Some(v) if v <= b.len() => v,
            _ => {
                others.push(OPCODE_LIST_PARSE_ERROR_ID);
                break;
            }
        };
        let (id, size) = match (be32(b, o), be32(b, o + 12)) {
            (Some(id), Some(sz)) => (id, sz as usize),
            _ => {
                others.push(OPCODE_LIST_PARSE_ERROR_ID);
                break;
            }
        };
        let d0 = header_end;
        let end = match d0.checked_add(size) {
            Some(v) if v <= b.len() => v,
            _ => {
                others.push(OPCODE_LIST_PARSE_ERROR_ID);
                break;
            }
        };
        if id == 9 && size >= 76 {
            let g = |k: usize| be32(b, d0 + k * 4).unwrap_or(0);
            let (top, left, bottom, right, plane, planes) =
                (g(0), g(1), g(2), g(3), g(4), g(5));
            let (pv, ph, mp) = (g(8), g(9), g(18));
            let cnt = (pv as usize).checked_mul(ph as usize)
                .and_then(|v| v.checked_mul(mp as usize));
            let bytes = cnt.and_then(|v| v.checked_mul(4));
            let valid_geometry = bottom > top && right > left && planes > 0;
            if let (Some(cnt), Some(bytes)) = (cnt, bytes) {
                let next_total = total_gain_samples.checked_add(cnt);
                if pv > 0 && ph > 0 && mp > 0 && mp <= 16 && valid_geometry
                    && cnt <= MAX_GAIN_MAP_SAMPLES_PER_LIST
                    && next_total.map_or(false, |v| v <= MAX_GAIN_MAP_SAMPLES_PER_LIST)
                    && bytes <= size.saturating_sub(76) {
                    total_gain_samples = next_total.unwrap_or(total_gain_samples);
                    let fl = |i: usize| {
                        f32::from_bits(be32(b, d0 + 76 + i * 4).unwrap_or(0))
                    };
                    let mut mn = f32::MAX;
                    let mut mx = f32::MIN;
                    let mut all_valid = true;
                    for i in 0..cnt {
                        let v = fl(i);
                        if !v.is_finite() || v <= 0.0 {
                            all_valid = false;
                            break;
                        }
                        mn = mn.min(v);
                        mx = mx.max(v);
                    }
                    // Compute indices in usize with checked arithmetic. The
                    // dimensions were bounded above, but multiplying in u32
                    // first could still wrap before the cast on hostile tags.
                    let at = |v: u32, h: u32| -> Option<f32> {
                        let index = (v as usize).checked_mul(ph as usize)?
                            .checked_add(h as usize)?
                            .checked_mul(mp as usize)?;
                        if index >= cnt { return None; }
                        Some(fl(index))
                    };
                    let center = at(pv / 2, ph / 2).unwrap_or(f32::NAN);
                    let corner = (at(0, 0).unwrap_or(f32::NAN)
                        + at(0, ph - 1).unwrap_or(f32::NAN)
                        + at(pv - 1, 0).unwrap_or(f32::NAN)
                        + at(pv - 1, ph - 1).unwrap_or(f32::NAN)) * 0.25;
                    if all_valid && center.is_finite() && corner.is_finite() {
                        maps.push(GainMapInfo {
                            top, left, bottom, right, plane, planes,
                            points_v: pv, points_h: ph, map_planes: mp,
                            min_gain: mn, max_gain: mx,
                            center_gain: center, corner_gain: corner,
                        });
                    } else {
                        others.push(id);
                    }
                } else {
                    others.push(id);
                }
            } else {
                others.push(id);
            }
        } else {
            others.push(id);
        }
        o = end;
    }
    // The TIFF tag count is the exact OpcodeList byte length. Trailing bytes are
    // not silently ignored because they can indicate a malformed or mis-sized tag.
    if o != b.len() && !others.contains(&OPCODE_LIST_PARSE_ERROR_ID) {
        others.push(OPCODE_LIST_PARSE_ERROR_ID);
    }
    (maps, others)
}

/// 单个可应用的 GainMap (取第 0 个网格平面)。
#[derive(Clone, Debug)]
pub struct GainMap {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
    pub row_pitch: u32,
    pub col_pitch: u32,
    pub points_v: usize,
    pub points_h: usize,
    pub spacing: [f64; 2],
    pub origin: [f64; 2],
    pub gains: Vec<f32>,
}

/// OpcodeList → 可应用的 GainMap。列表结构异常时整体放弃。
fn gain_maps_from_list(b: &[u8]) -> Vec<GainMap> {
    let mut out = Vec::new();
    let (maps, others) = parse_opcode_list(b);
    if maps.is_empty() || others.contains(&OPCODE_LIST_PARSE_ERROR_ID) {
        return out;
    }
    let f64_at = |o: usize| match (be32(b, o), be32(b, o + 4)) {
        (Some(h), Some(l)) => f64::from_bits(((h as u64) << 32) | l as u64),
        _ => f64::NAN,
    };
    // 结构已由 parse_opcode_list 验证
    let mut o = 4usize;
    for _ in 0..be32(b, 0).unwrap_or(0) {
        let (id, size) = (be32(b, o).unwrap_or(0), be32(b, o + 12).unwrap_or(0) as usize);
        let d0 = o + 16;
        o = d0 + size;
        if id != 9 || size < 76 {
            continue;
        }
        let g = |k: usize| be32(b, d0 + k * 4).unwrap_or(0);
        let (pv, ph, mp) = (g(8) as usize, g(9) as usize, g(18) as usize);
        let spacing = [f64_at(d0 + 40), f64_at(d0 + 48)];
        let origin = [f64_at(d0 + 56), f64_at(d0 + 64)];
        let cnt = pv.saturating_mul(ph).saturating_mul(mp);
        if pv == 0 || ph == 0 || mp == 0 || cnt > (size - 76) / 4 || g(6) == 0 || g(7) == 0
            || (pv > 1 && !(spacing[0] > 0.0)) || (ph > 1 && !(spacing[1] > 0.0))
            || !origin.iter().all(|v| v.is_finite())
        {
            continue;
        }
        let gains: Vec<f32> = (0..pv * ph).map(|i| f32::from_bits(be32(b, d0 + 76 + i * mp * 4).unwrap_or(0))).collect();
        if gains.iter().any(|v| !v.is_finite() || *v <= 0.0 || *v > 32.0) {
            continue;
        }
        out.push(GainMap {
            top: g(0), left: g(1), bottom: g(2), right: g(3), row_pitch: g(6), col_pitch: g(7),
            points_v: pv, points_h: ph, spacing, origin, gains,
        });
    }
    out
}

/// 对一块拜耳数据应用暗角增益 (左上角为传感器坐标 (ox, oy), 行宽 stride)。
/// raw' = 黑电平 + (raw − 黑电平) × 增益, 按 DNG 规范截到白电平。
pub fn apply_gain_maps(bayer: &mut [u16], p: &Probe, ox: i32, oy: i32, stride: i32) {
    if p.gain_maps.is_empty() || stride <= 0 {
        return;
    }
    let rows = bayer.len() / stride as usize;
    let white = p.white_level as f32;
    let cell = |rel: f64, origin: f64, spacing: f64, n: usize| -> (usize, usize, f32) {
        if n < 2 {
            return (0, 0, 0.0);
        }
        let f = ((rel - origin) / spacing).clamp(0.0, (n - 1) as f64);
        let i = (f as usize).min(n - 2);
        (i, i + 1, (f - i as f64) as f32)
    };
    let first = |from: u32, start: u32, pitch: u32| -> u32 {
        if from <= start { start } else { start + (from - start + pitch - 1) / pitch * pitch }
    };
    for m in p.gain_maps.iter() {
        let cols: Vec<(usize, usize, usize, f32)> = (first(ox as u32, m.left, m.col_pitch)
            ..m.right.min(ox as u32 + stride as u32))
            .step_by(m.col_pitch as usize)
            .map(|x| {
                let (a, b, t) = cell((x as f64 + 0.5) / p.width as f64, m.origin[1], m.spacing[1], m.points_h);
                ((x as i32 - ox) as usize, a, b, t)
            })
            .collect();
        let mut y = first(oy as u32, m.top, m.row_pitch);
        while y < m.bottom.min(oy as u32 + rows as u32) {
            let (v0, v1, tv) = cell((y as f64 + 0.5) / p.height as f64, m.origin[0], m.spacing[0], m.points_v);
            let line: Vec<f32> = (0..m.points_h)
                .map(|h| {
                    let a = m.gains[v0 * m.points_h + h];
                    a + (m.gains[v1 * m.points_h + h] - a) * tv
                })
                .collect();
            let row = (y as i32 - oy) as usize * stride as usize;
            let black = [p.black[(y & 1) as usize][0] as f32, p.black[(y & 1) as usize][1] as f32];
            for &(x, a, b, t) in &cols {
                let g = line[a] + (line[b] - line[a]) * t;
                let bl = black[(x + ox as usize) & 1];
                let v = &mut bayer[row + x];
                *v = (bl + (*v as f32 - bl) * g).clamp(0.0, white).round() as u16;
            }
            y += m.row_pitch;
        }
    }
}

/// CFA 校准后 f32 平面的暗角增益 (无平场时用; 有平场时平场已含
/// 暗角, 调用方跳过增益图防双重校正)。信号乘增益, 负残差保留,
/// 上限截到白电平 (与 u16 版同口径)。
pub fn apply_gain_maps_f32(bayer: &mut [f32], p: &Probe, ox: i32, oy: i32, stride: i32) {
    if p.gain_maps.is_empty() || stride <= 0 {
        return;
    }
    let rows = bayer.len() / stride as usize;
    let white = p.white_level as f32;
    let cell = |rel: f64, origin: f64, spacing: f64, n: usize| -> (usize, usize, f32) {
        if n < 2 {
            return (0, 0, 0.0);
        }
        let f = ((rel - origin) / spacing).clamp(0.0, (n - 1) as f64);
        let i = (f as usize).min(n - 2);
        (i, i + 1, (f - i as f64) as f32)
    };
    let first = |from: u32, start: u32, pitch: u32| -> u32 {
        if from <= start { start } else { start + (from - start + pitch - 1) / pitch * pitch }
    };
    for m in p.gain_maps.iter() {
        let cols: Vec<(usize, usize, usize, f32)> = (first(ox as u32, m.left, m.col_pitch)
            ..m.right.min(ox as u32 + stride as u32))
            .step_by(m.col_pitch as usize)
            .map(|x| {
                let (a, b, t) = cell((x as f64 + 0.5) / p.width as f64, m.origin[1], m.spacing[1], m.points_h);
                ((x as i32 - ox) as usize, a, b, t)
            })
            .collect();
        let mut y = first(oy as u32, m.top, m.row_pitch);
        while y < m.bottom.min(oy as u32 + rows as u32) {
            let (v0, v1, tv) = cell((y as f64 + 0.5) / p.height as f64, m.origin[0], m.spacing[0], m.points_v);
            let line: Vec<f32> = (0..m.points_h)
                .map(|h| {
                    let a = m.gains[v0 * m.points_h + h];
                    a + (m.gains[v1 * m.points_h + h] - a) * tv
                })
                .collect();
            let row = (y as i32 - oy) as usize * stride as usize;
            let black = [p.black[(y & 1) as usize][0] as f32, p.black[(y & 1) as usize][1] as f32];
            for &(x, a, b, t) in &cols {
                let g = line[a] + (line[b] - line[a]) * t;
                let bl = black[(x + ox as usize) & 1];
                let v = &mut bayer[row + x];
                *v = (bl + (*v - bl) * g).min(white);
            }
            y += m.row_pitch;
        }
    }
}

fn lens_note(t: &Tiff, ifd: &std::collections::BTreeMap<i32, (i32, i64, usize)>) -> String {
    let mut out = String::new();
    let mut invalid_tag_ranges = Vec::new();
    for (tag, name) in [(51008, "OpcodeList1"), (51009, "OpcodeList2"), (51022, "OpcodeList3")] {
        let (count, vo) = match ifd.get(&tag) {
            Some(&(_, c, vo)) => (c, vo),
            None => continue,
        };
        let cnt = match usize::try_from(count) {
            Ok(v) => v,
            Err(_) => {
                invalid_tag_ranges.push(name);
                continue;
            }
        };
        let end = match vo.checked_add(cnt) {
            Some(e) if e <= t.d.len() => e,
            _ => {
                invalid_tag_ranges.push(name);
                continue;
            }
        };
        let (maps, others) = parse_opcode_list(&t.d[vo..end]);
        if let Some(m) = maps.first() {
            let mn = maps.iter().map(|m| m.min_gain).fold(f32::MAX, f32::min);
            let mx = maps.iter().map(|m| m.max_gain).fold(f32::MIN, f32::max);
            out.push_str(&format!(
                "  [诊断] {} 含镜头暗角 GainMap × {}: 网格 {}×{} · 增益范围 {:.2}~{:.2} — {}\n",
                name, maps.len(), m.points_h, m.points_v, mn, mx,
                if tag == 51009 { "已用于暗角校正" } else { "未应用" }
            ));
        }
        if others.contains(&OPCODE_LIST_PARSE_ERROR_ID) {
            out.push_str(&format!("  [诊断] {} OpcodeList 结构异常或条目数量超出安全上限，未继续解析\n", name));
        }
        let ids: Vec<String> = others.iter()
            .filter(|&&id| id != OPCODE_LIST_PARSE_ERROR_ID)
            .map(|i| i.to_string()).collect();
        if !ids.is_empty() {
            out.push_str(&format!("  [诊断] {} 其他 opcode id: {}\n", name, ids.join(",")));
        }
    }
    for name in invalid_tag_ranges {
        out.push_str(&format!("  [诊断] {} TIFF 标签偏移/长度无效，无法安全读取\n", name));
    }
    if out.is_empty() {
        out.push_str("  [诊断] DNG 内未发现镜头暗角 GainMap (OpcodeList 为空)\n");
    }
    out
}

/// 扫一个 JPEG 流的头段 (SOS 之前): 返回 {precision, sofWidth, components, hasDRI, badSampling}
fn scan_jpeg_header(d: &[u8], off: usize, len: usize) -> Option<[i32; 5]> {
    let mut p = off;
    let end = off + len;
    let (mut prec, mut sw, mut nc, mut dri, mut bad_samp) = (-1i32, -1i32, -1i32, 0i32, 0i32);
    let mut saw_sof = false;
    while p + 3 < end {
        if d[p] != 0xFF {
            p += 1;
            continue;
        }
        let marker = d[p + 1] as i32;
        if marker == 0xD8 {
            p += 2;
            continue;
        }
        if marker == 0xDA {
            break;
        }
        if marker == 0xDD {
            dri = 1;
        }
        let seglen = ((d[p + 2] as i32) << 8) | (d[p + 3] as i32);
        if seglen < 2 {
            return None;
        }
        let seg_end = p.checked_add(2 + seglen as usize)?;
        if seg_end > end {
            return None;
        }
        if marker == 0xC3 {
            if seglen < 11 {
                return None;
            }
            prec = d[p + 4] as i32;
            sw = ((d[p + 7] as i32) << 8) | (d[p + 8] as i32);
            nc = d[p + 9] as i32;
            let required = 8usize.checked_add(3usize.checked_mul(nc as usize)?)?;
            if nc <= 0 || (seglen as usize) < required {
                return None;
            }
            saw_sof = true;
            for k in 0..nc {
                let hv = d[p + 11 + 3 * (k as usize)] as i32;
                if hv != 0x11 {
                    bad_samp = 1;
                }
            }
        }
        p = seg_end;
    }
    if !saw_sof {
        return None;
    }
    Some([prec, sw, nc, dri, bad_samp])
}

// ================= 无损 JPEG =================

struct Huff {
    min_code: [i32; 17],
    max_code: [i32; 17],
    val_ptr: [i32; 17],
    syms: Vec<i32>,
}
impl Huff {
    fn new(counts: &[i32], syms: Vec<i32>) -> Huff {
        let mut h = Huff {
            min_code: [0; 17],
            max_code: [0; 17],
            val_ptr: [0; 17],
            syms,
        };
        let mut code = 0i32;
        let mut idx = 0i32;
        for l in 1..=16usize {
            if counts[l - 1] > 0 {
                h.val_ptr[l] = idx;
                h.min_code[l] = code;
                idx += counts[l - 1];
                code += counts[l - 1];
                h.max_code[l] = code - 1;
            } else {
                h.max_code[l] = -1;
            }
            code <<= 1;
        }
        h
    }
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit_buf: i32,
    bit_cnt: i32,
}
impl<'a> Bits<'a> {
    fn new(d: &'a [u8], off: usize) -> Bits<'a> {
        Bits { d, pos: off, bit_buf: 0, bit_cnt: 0 }
    }
    fn next_byte(&mut self) -> i32 {
        let b = self.d[self.pos] as i32;
        self.pos += 1;
        if b == 0xFF {
            let b2 = self.d[self.pos] as i32;
            if b2 == 0x00 {
                self.pos += 1;
            }
        }
        b
    }
    fn get_bit(&mut self) -> i32 {
        if self.bit_cnt == 0 {
            self.bit_buf = self.next_byte();
            self.bit_cnt = 8;
        }
        let bit = (self.bit_buf >> 7) & 1;
        self.bit_buf <<= 1;
        self.bit_cnt -= 1;
        bit
    }
    fn get_bits(&mut self, n: i32) -> i32 {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.get_bit();
        }
        v
    }
    fn decode(&mut self, h: &Huff) -> Res<i32> {
        let mut code = 0i32;
        for l in 1..=16usize {
            code = (code << 1) | self.get_bit();
            if h.max_code[l] >= 0 && code <= h.max_code[l] && code >= h.min_code[l] {
                return Ok(h.syms[(h.val_ptr[l] + (code - h.min_code[l])) as usize]);
            }
        }
        err("bad huffman code")
    }
}

fn extend(v: i32, s: i32) -> i32 {
    if s == 0 {
        return 0;
    }
    if v < (1 << (s - 1)) {
        v - (1 << s) + 1
    } else {
        v
    }
}

/// 可并行写入的共享 Bayer 缓冲 (块间写不相交区域, 与 Java 版线程池口径一致)。
pub struct SharedBayer {
    ptr: *mut u16,
    len: usize,
}
unsafe impl Send for SharedBayer {}
unsafe impl Sync for SharedBayer {}
impl SharedBayer {
    fn new(buf: &mut [u16]) -> SharedBayer {
        SharedBayer { ptr: buf.as_mut_ptr(), len: buf.len() }
    }
    #[inline]
    fn set(&self, idx: usize, v: u16) {
        debug_assert!(idx < self.len);
        unsafe { *self.ptr.add(idx) = v }
    }
}

/// LJPEG 块解码 (目标映射: dstStride/dstOx/dstOy + 裁剪矩形), 与 Java decodeLjpegChunkX 逐式一致。
#[allow(clippy::too_many_arguments)]
fn decode_ljpeg_chunk_x(
    d: &[u8],
    chunk: &[i64; 6],
    dst: &SharedBayer,
    dst_stride: i32,
    dst_ox: i32,
    dst_oy: i32,
    cx0: i32,
    cy0: i32,
    cx1: i32,
    cy1: i32,
    nf: i32,
) -> Res<()> {
    let off = chunk[0] as usize;
    let len = chunk[1] as usize;
    let ox = chunk[4] as i32;
    let oy = chunk[5] as i32;
    let mut p = off;
    let end = off + len;
    let mut huffs: [Option<Huff>; 4] = [None, None, None, None];
    let (mut prec, mut sw, mut sh, mut nc) = (16i32, 0i32, 0i32, 0i32);
    let mut comp_table = [0i32; 4];
    let mut bits: Option<Bits> = None;
    while p < end {
        if d[p] != 0xFF {
            p += 1;
            continue;
        }
        let marker = d[p + 1] as i32;
        if marker == 0xD8 {
            p += 2;
            continue;
        }
        if marker == 0xDA {
            let slen = ((d[p + 2] as i32) << 8) | (d[p + 3] as i32);
            let ns = d[p + 4] as i32;
            for i in 0..ns {
                let cs = d[p + 5 + (i as usize) * 2] as i32;
                let tt = d[p + 6 + (i as usize) * 2] as i32;
                if cs < 4 {
                    comp_table[cs as usize] = tt >> 4;
                }
            }
            bits = Some(Bits::new(d, p + 2 + slen as usize));
            break;
        }
        let seglen = ((d[p + 2] as i32) << 8) | (d[p + 3] as i32);
        if marker == 0xC4 {
            let mut q = p + 4;
            let qend = p + 2 + seglen as usize;
            while q < qend {
                let tc_th = d[q] as i32;
                let tc = tc_th >> 4;
                let th = tc_th & 0xF;
                let mut counts = [0i32; 16];
                let mut tot = 0i32;
                for i in 0..16 {
                    counts[i] = d[q + 1 + i] as i32;
                    tot += counts[i];
                }
                let mut syms = vec![0i32; tot as usize];
                for i in 0..tot {
                    syms[i as usize] = d[q + 17 + i as usize] as i32;
                }
                if tc == 0 && th < 4 {
                    huffs[th as usize] = Some(Huff::new(&counts, syms));
                }
                q += 17 + tot as usize;
            }
        } else if marker == 0xC3 {
            prec = d[p + 4] as i32;
            sh = ((d[p + 5] as i32) << 8) | (d[p + 6] as i32);
            sw = ((d[p + 7] as i32) << 8) | (d[p + 8] as i32);
            nc = d[p + 9] as i32;
        }
        p += 2 + seglen as usize;
    }
    let mut bits = match bits {
        Some(b) => b,
        None => return err("ljpeg: no SOS"),
    };
    if nc != nf {
        return err("ljpeg: component count changed between chunks");
    }
    let swu = sw as usize;
    let mut prev_row = vec![0i32; (nc as usize) * swu];
    let mut cur_row = vec![0i32; (nc as usize) * swu];
    let base_init = 1 << (prec - 1);
    for r in 0..sh {
        for i in 0..sw {
            for c in 0..nc {
                let huff = huffs[comp_table[c as usize] as usize]
                    .as_ref()
                    .ok_or_else(|| DngError("ljpeg: missing huffman table".into()))?;
                let ssss = bits.decode(huff)?;
                let diff = extend(bits.get_bits(ssss), ssss);
                let pred = if i > 0 {
                    cur_row[(c as usize) * swu + (i as usize) - 1]
                } else if r > 0 {
                    prev_row[(c as usize) * swu]
                } else {
                    base_init
                };
                let val = (pred + diff) & 0xFFFF;
                cur_row[(c as usize) * swu + (i as usize)] = val;
                let (bx, by) = if nc == 1 {
                    (ox + i, oy + r)
                } else if nc == 2 {
                    (ox + 2 * i + c, oy + r)
                } else {
                    (ox + 2 * i + (c & 1), oy + 2 * r + (c >> 1))
                };
                if bx >= cx0 && bx < cx1 && by >= cy0 && by < cy1 {
                    dst.set(
                        ((by - dst_oy) * dst_stride + (bx - dst_ox)) as usize,
                        val as u16,
                    );
                }
            }
        }
        std::mem::swap(&mut prev_row, &mut cur_row);
    }
    Ok(())
}

/// 未压缩块解码, 目标映射同上。bps 16 直读; 10/12/14 整块连续 MSB 优先位打包。
#[allow(clippy::too_many_arguments)]
fn decode_raw_chunk_x(
    d: &[u8],
    chunk: &[i64; 6],
    dst: &SharedBayer,
    dst_stride: i32,
    dst_ox: i32,
    dst_oy: i32,
    cx0: i32,
    cy0: i32,
    cx1: i32,
    cy1: i32,
    le: bool,
    bps: i32,
) -> Res<()> {
    let off = chunk[0] as usize;
    let len = chunk[1] as i32;
    let cw = chunk[2] as i32;
    let chh = chunk[3] as i32;
    let ox = chunk[4] as i32;
    let oy = chunk[5] as i32;
    if bps == 16 {
        let need = cw * chh * 2;
        if len < need {
            return err("raw chunk truncated");
        }
        for r in 0..chh {
            let by = oy + r;
            if by < cy0 || by >= cy1 {
                continue;
            }
            let src_row = off + (r * cw * 2) as usize;
            let dst_row = (by - dst_oy) * dst_stride - dst_ox;
            for i in 0..cw {
                let bx = ox + i;
                if bx < cx0 || bx >= cx1 {
                    continue;
                }
                let q = src_row + (i * 2) as usize;
                let v = if le {
                    (d[q] as i32) | ((d[q + 1] as i32) << 8)
                } else {
                    ((d[q] as i32) << 8) | (d[q + 1] as i32)
                };
                dst.set((dst_row + bx) as usize, v as u16);
            }
        }
    } else {
        let mut bit_pos: i64 = 0;
        let total_bits = (len as i64) * 8;
        let mask = (1 << bps) - 1;
        for r in 0..chh {
            let by = oy + r;
            let dst_row = (by - dst_oy) * dst_stride - dst_ox;
            for i in 0..cw {
                if bit_pos + (bps as i64) > total_bits {
                    return err("raw chunk truncated");
                }
                let mut v = 0i32;
                for b in 0..bps {
                    let bp = bit_pos + (b as i64);
                    let byte_v = d[off + (bp >> 3) as usize] as i32;
                    v = (v << 1) | ((byte_v >> (7 - (bp & 7))) & 1);
                }
                bit_pos += bps as i64;
                let bx = ox + i;
                if by >= cy0 && by < cy1 && bx >= cx0 && bx < cx1 {
                    dst.set((dst_row + bx) as usize, (v & mask) as u16);
                }
            }
        }
    }
    Ok(())
}

fn decode_chunk(d: &[u8], chunk: &[i64; 6], dst: &SharedBayer, p: &Probe, le: bool) -> Res<()> {
    if p.compression == 7 {
        decode_ljpeg_chunk_x(d, chunk, dst, p.width, 0, 0, 0, 0, p.width, p.height, p.ljpeg_nf)
    } else {
        decode_raw_chunk_x(d, chunk, dst, p.width, 0, 0, 0, 0, p.width, p.height, le, p.bits_per_sample)
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_chunk_x(
    d: &[u8],
    chunk: &[i64; 6],
    dst: &SharedBayer,
    p: &Probe,
    le: bool,
    dst_stride: i32,
    dst_ox: i32,
    dst_oy: i32,
    cx0: i32,
    cy0: i32,
    cx1: i32,
    cy1: i32,
) -> Res<()> {
    if p.compression == 7 {
        decode_ljpeg_chunk_x(d, chunk, dst, dst_stride, dst_ox, dst_oy, cx0, cy0, cx1, cy1, p.ljpeg_nf)
    } else {
        decode_raw_chunk_x(d, chunk, dst, dst_stride, dst_ox, dst_oy, cx0, cy0, cx1, cy1, le, p.bits_per_sample)
    }
}

/// v3.1.5: 解码内部线程预算旋钮 (帧间/条带并行段置 1, 并发由外层
/// worker 数提供; 串行段恢复 0 = 默认)。解码按文件自身的块结构
/// 分工、各块写不交叠区域, 输出与线程分组无关 (逐值不变)。
pub static DECODE_CAP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 并行度: 与 Java 版同为最多 4 线程 (块 >= 8 时)。
pub fn num_threads() -> usize {
    let cap = DECODE_CAP.load(std::sync::atomic::Ordering::Relaxed);
    if cap > 0 {
        cap.min(4).max(1)
    } else {
        4
    }
}

fn decode_chunks_parallel(
    d: &[u8],
    chunks: &[&[i64; 6]],
    dst: &SharedBayer,
    p: &Probe,
    le: bool,
    xform: Option<(i32, i32, i32, i32, i32, i32, i32)>, // stride, ox, oy, cx0, cy0, cx1, cy1
) -> Res<()> {
    let run_one = |chunk: &[i64; 6]| -> Res<()> {
        match xform {
            None => decode_chunk(d, chunk, dst, p, le),
            Some((s, ox, oy, a, b, c, dd)) => decode_chunk_x(d, chunk, dst, p, le, s, ox, oy, a, b, c, dd),
        }
    };
    if chunks.len() >= 8 {
        let nth = num_threads().min(chunks.len());
        let per = (chunks.len() + nth - 1) / nth;
        std::thread::scope(|sc| {
            let mut handles = Vec::new();
            for grp in chunks.chunks(per) {
                let run_one = &run_one;
                let h = sc.spawn(move || {
                    for ch in grp {
                        run_one(ch)?;
                    }
                    Ok::<(), DngError>(())
                });
                handles.push(h);
            }
            for h in handles {
                match h.join() {
                    Ok(r) => r?,
                    Err(_) => return err("decode thread panicked"),
                }
            }
            Ok::<(), DngError>(())
        })?;
    } else {
        for ch in chunks {
            run_one(ch)?;
        }
    }
    Ok(())
}

/// 解码 Bayer 平面 (原始样本值)。
pub fn decode_bayer(d: &[u8], p: &Probe) -> Res<Vec<u16>> {
    let pixels = validate_decode_probe(d, p)?;
    let mut bayer = vec![0u16; pixels];
    let le = p.little_endian;
    {
        let shared = SharedBayer::new(&mut bayer);
        let chunks: Vec<&[i64; 6]> = p.chunks.iter().collect();
        decode_chunks_parallel(d, &chunks, &shared, p, le, None)?;
    }
    Ok(bayer)
}

/// 只解码与存储域矩形相交的数据块, 其余区域留 0 (整帧尺寸数组)。
pub fn decode_bayer_region(
    d: &[u8],
    p: &Probe,
    sx0: i32,
    sy0: i32,
    sx1: i32,
    sy1: i32,
) -> Res<Vec<u16>> {
    let pixels = validate_decode_probe(d, p)?;
    validate_region(p, sx0, sy0, sx1, sy1)?;
    let mut bayer = vec![0u16; pixels];
    let le = p.little_endian;
    {
        let shared = SharedBayer::new(&mut bayer);
        let sel: Vec<&[i64; 6]> = p
            .chunks
            .iter()
            .filter(|c| {
                let (ox, oy) = (c[4] as i32, c[5] as i32);
                let (cw, chh) = (c[2] as i32, c[3] as i32);
                ox < sx1 && ox + cw > sx0 && oy < sy1 && oy + chh > sy0
            })
            .collect();
        decode_chunks_parallel(d, &sel, &shared, p, le, None)?;
    }
    Ok(bayer)
}

/// 紧凑区域解码: 返回仅含矩形 [sx0,sx1) x [sy0,sy1) 的数组 (行距 sx1-sx0)。
pub fn decode_bayer_region_compact(
    d: &[u8],
    p: &Probe,
    sx0: i32,
    sy0: i32,
    sx1: i32,
    sy1: i32,
) -> Res<Vec<u16>> {
    validate_decode_probe(d, p)?;
    let region_pixels = validate_region(p, sx0, sy0, sx1, sy1)?;
    let rw = sx1 - sx0;
    let mut bayer = vec![0u16; region_pixels];
    let le = p.little_endian;
    {
        let shared = SharedBayer::new(&mut bayer);
        let sel: Vec<&[i64; 6]> = p
            .chunks
            .iter()
            .filter(|c| {
                let (ox, oy) = (c[4] as i32, c[5] as i32);
                let (cw, chh) = (c[2] as i32, c[3] as i32);
                ox < sx1 && ox + cw > sx0 && oy < sy1 && oy + chh > sy0
            })
            .collect();
        decode_chunks_parallel(d, &sel, &shared, p, le, Some((rw, sx0, sy0, sx0, sy0, sx1, sy1)))?;
    }
    Ok(bayer)
}

// ================= 去马赛克 + 色彩 =================

pub fn inv3(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let (a, b, c) = (m[0][0], m[0][1], m[0][2]);
    let (dd, e, f) = (m[1][0], m[1][1], m[1][2]);
    let (g, h, i) = (m[2][0], m[2][1], m[2][2]);
    let big_a = e * i - f * h;
    let big_b = -(dd * i - f * g);
    let big_c = dd * h - e * g;
    let det = a * big_a + b * big_b + c * big_c;
    [
        [big_a / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [big_b / det, (a * i - c * g) / det, (c * dd - a * f) / det],
        [big_c / det, (b * g - a * h) / det, (a * e - b * dd) / det],
    ]
}

/// 相机 RGB -> 线性 sRGB 组合矩阵 (含白平衡除法与 Bradford 色适应)。
pub fn cam_to_srgb_matrix(p: &Probe) -> [[f64; 3]; 3] {
    let cm_inv = inv3(&p.color_matrix1);
    let xyz2srgb: [[f64; 3]; 3] = [
        [3.2406, -1.5372, -0.4986],
        [-0.9689, 1.8758, 0.0415],
        [0.0557, -0.2040, 1.0570],
    ];
    let mut w = [0f64; 3];
    for i in 0..3 {
        w[i] = cm_inv[i][0] + cm_inv[i][1] + cm_inv[i][2];
    }
    let brad: [[f64; 3]; 3] = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let brad_inv = inv3(&brad);
    let d65 = [0.95047, 1.0, 1.08883];
    let (mut src, mut dst) = ([0f64; 3], [0f64; 3]);
    for i in 0..3 {
        for k in 0..3 {
            src[i] += brad[i][k] * w[k];
            dst[i] += brad[i][k] * d65[k];
        }
    }
    let mut adapt = [[0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let mut s = 0.0;
            for k in 0..3 {
                s += brad_inv[i][k] * (dst[k] / src[k]) * brad[k][j];
            }
            adapt[i][j] = s;
        }
    }
    let mut m = [[0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let mut s = 0.0;
            for k in 0..3 {
                for l in 0..3 {
                    s += xyz2srgb[i][k] * adapt[k][l] * cm_inv[l][j];
                }
            }
            m[i][j] = s;
        }
    }
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] /= p.neutral[j];
        }
    }
    m
}

/// 边缘 tap 反射镜像 (reflect101): -1->1, n->n-2, 保持 tap 的
/// 拜耳相位正确。旧 clamp 把边缘像素自身当对侧邻点通道, 在最外
/// 1px 产生 R 高/G 低相位串扰图样 (M42 CFA 边缘亮点 2859 个,
/// calib 排查 §5); 镜像后内区 tap 不触边, 逐字节不变。
fn clamp_idx(v: i32, n: i32) -> i32 {
    if n <= 1 {
        0
    } else if v < 0 {
        (-v).min(n - 1)
    } else if v >= n {
        (2 * n - 2 - v).max(0)
    } else {
        v
    }
}

/// Bayer -> 相机线性 RGB (存储方向, 交错 float)。与 Java decodeCameraRgb 逐式一致。
pub fn decode_camera_rgb(d: &[u8], p: &Probe) -> Res<Vec<f32>> {
    let bayer = decode_bayer(d, p)?;
    let (w, h) = (p.width, p.height);
    let mut plane = vec![0f32; (w * h) as usize];
    for y in 0..h {
        let py = (y & 1) as usize;
        let base = (y * w) as usize;
        for x in 0..w {
            let blk = p.black[py][(x & 1) as usize];
            let range = p.white_level - blk;
            let f = (((bayer[base + x as usize] as i32) as f64 - blk) / range) as f32;
            plane[base + x as usize] = if f < 0.0 { 0.0 } else { f };
        }
    }
    let mut rgb = vec![0f32; (w * h * 3) as usize];
    let cfa = &p.cfa_ch;
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            let ch = cfa[(y & 1) as usize][(x & 1) as usize];
            let c = plane[idx];
            let xl = clamp_idx(x - 1, w);
            let xr = clamp_idx(x + 1, w);
            let yu = clamp_idx(y - 1, h);
            let yd = clamp_idx(y + 1, h);
            let up = plane[(yu * w + x) as usize];
            let dn = plane[(yd * w + x) as usize];
            let lf = plane[(y * w + xl) as usize];
            let rt = plane[(y * w + xr) as usize];
            let ul = plane[(yu * w + xl) as usize];
            let ur = plane[(yu * w + xr) as usize];
            let dl = plane[(yd * w + xl) as usize];
            let dr = plane[(yd * w + xr) as usize];
            let (r, g, b);
            if ch == 0 {
                r = c;
                g = (up + dn + lf + rt) * 0.25;
                b = (ul + ur + dl + dr) * 0.25;
            } else if ch == 2 {
                b = c;
                g = (up + dn + lf + rt) * 0.25;
                r = (ul + ur + dl + dr) * 0.25;
            } else {
                g = c;
                let h_ch = cfa[(y & 1) as usize][((x & 1) ^ 1) as usize];
                if h_ch == 0 {
                    r = (lf + rt) * 0.5;
                    b = (up + dn) * 0.5;
                } else {
                    b = (lf + rt) * 0.5;
                    r = (up + dn) * 0.5;
                }
            }
            rgb[idx * 3] = r;
            rgb[idx * 3 + 1] = g;
            rgb[idx * 3 + 2] = b;
        }
    }
    Ok(rgb)
}

/// 相机 RGB (交错) -> 线性 sRGB (交错), 就地, 负值钳 0。
pub fn apply_color_matrix(rgb: &mut [f32], m: &[[f64; 3]; 3]) {
    let mut i = 0;
    while i < rgb.len() {
        let (r, g, b) = (rgb[i] as f64, rgb[i + 1] as f64, rgb[i + 2] as f64);
        let sr = m[0][0] * r + m[0][1] * g + m[0][2] * b;
        let sg = m[1][0] * r + m[1][1] * g + m[1][2] * b;
        let sb = m[2][0] * r + m[2][1] * g + m[2][2] * b;
        rgb[i] = sr.max(0.0) as f32;
        rgb[i + 1] = sg.max(0.0) as f32;
        rgb[i + 2] = sb.max(0.0) as f32;
        i += 3;
    }
}

/// 按 EXIF Orientation 把交错 RGB 旋到显示方向。
pub fn apply_orientation(rgb: &[f32], w: i32, h: i32, orientation: i32) -> Vec<f32> {
    if orientation == 1 {
        return rgb.to_vec();
    }
    let swap = orientation >= 5;
    let (w2, h2) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0f32; rgb.len()];
    for y in 0..h2 {
        for x in 0..w2 {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => (x, y),
            };
            let s = ((sy * w + sx) * 3) as usize;
            let q = ((y * w2 + x) * 3) as usize;
            out[q] = rgb[s];
            out[q + 1] = rgb[s + 1];
            out[q + 2] = rgb[s + 2];
        }
    }
    out
}

pub struct LinearImage {
    pub rgb: Vec<f32>,
    pub w: i32,
    pub h: i32,
}

/// 完整 RAW 解码: Bayer -> 线性 sRGB (显示方向)。与 Java decodeLinear 逐式一致。
pub fn decode_linear(d: &[u8], p: &Probe) -> Res<LinearImage> {
    let bayer = decode_bayer(d, p)?;
    let (w, h) = (p.width, p.height);
    let mut plane = vec![0f32; (w * h) as usize];
    for y in 0..h {
        let py = (y & 1) as usize;
        let base = (y * w) as usize;
        for x in 0..w {
            let blk = p.black[py][(x & 1) as usize];
            let range = p.white_level - blk;
            let f = (((bayer[base + x as usize] as i32) as f64 - blk) / range) as f32;
            plane[base + x as usize] = if f < 0.0 { 0.0 } else { f };
        }
    }
    let m = cam_to_srgb_matrix(p);
    let cfa = &p.cfa_ch;
    let ori = p.orientation;
    let dw = p.display_width;
    let mut out = vec![0f32; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            let ch = cfa[(y & 1) as usize][(x & 1) as usize];
            let c = plane[idx];
            let xl = clamp_idx(x - 1, w);
            let xr = clamp_idx(x + 1, w);
            let yu = clamp_idx(y - 1, h);
            let yd = clamp_idx(y + 1, h);
            let up = plane[(yu * w + x) as usize];
            let dn = plane[(yd * w + x) as usize];
            let lf = plane[(y * w + xl) as usize];
            let rt = plane[(y * w + xr) as usize];
            let ul = plane[(yu * w + xl) as usize];
            let ur = plane[(yu * w + xr) as usize];
            let dl = plane[(yd * w + xl) as usize];
            let dr = plane[(yd * w + xr) as usize];
            let (r, g, b);
            if ch == 0 {
                r = c;
                g = (up + dn + lf + rt) * 0.25;
                b = (ul + ur + dl + dr) * 0.25;
            } else if ch == 2 {
                b = c;
                g = (up + dn + lf + rt) * 0.25;
                r = (ul + ur + dl + dr) * 0.25;
            } else {
                g = c;
                let h_ch = cfa[(y & 1) as usize][((x & 1) ^ 1) as usize];
                if h_ch == 0 {
                    r = (lf + rt) * 0.5;
                    b = (up + dn) * 0.5;
                } else {
                    b = (lf + rt) * 0.5;
                    r = (up + dn) * 0.5;
                }
            }
            let sr = m[0][0] * (r as f64) + m[0][1] * (g as f64) + m[0][2] * (b as f64);
            let sg = m[1][0] * (r as f64) + m[1][1] * (g as f64) + m[1][2] * (b as f64);
            let sb = m[2][0] * (r as f64) + m[2][1] * (g as f64) + m[2][2] * (b as f64);
            let (dx, dy) = match ori {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let q = ((dy * dw + dx) * 3) as usize;
            out[q] = sr.max(0.0) as f32;
            out[q + 1] = sg.max(0.0) as f32;
            out[q + 2] = sb.max(0.0) as f32;
        }
    }
    Ok(LinearImage { rgb: out, w: p.display_width, h: p.display_height })
}

// ================= 热像素过滤 =================

const HOT_K: f64 = 5.0;
const HOT_FLOOR_FRAC: f64 = 0.04;
const HOT_SUPPORT_FRAC: f64 = 0.20;

/// 距离 2 同色环 (≤8 采样) 中位数; 环完全不在帧内时返回 NaN。
fn ring_median(bayer: &[u16], stride: i32, ox: i32, oy: i32, w: i32, h: i32, x: i32, y: i32) -> f32 {
    let mut ring = [0f32; 8];
    let mut n = 0usize;
    let mut dy = -2;
    while dy <= 2 {
        let yy = y + dy;
        if yy >= 0 && yy < h {
            let qbase = (yy - oy) * stride - ox;
            let mut dx = -2;
            while dx <= 2 {
                if !(dx == 0 && dy == 0) {
                    let xx = x + dx;
                    if xx >= 0 && xx < w {
                        ring[n] = bayer[(qbase + xx) as usize] as f32;
                        n += 1;
                    }
                }
                dx += 2;
            }
        }
        dy += 2;
    }
    if n == 0 {
        return f32::NAN;
    }
    for i in 1..n {
        let t = ring[i];
        let mut j = i as i32 - 1;
        while j >= 0 && ring[j as usize] > t {
            ring[(j + 1) as usize] = ring[j as usize];
            j -= 1;
        }
        ring[(j + 1) as usize] = t;
    }
    if (n & 1) == 1 {
        ring[n / 2]
    } else {
        (ring[n / 2 - 1] + ring[n / 2]) / 2.0
    }
}

fn mad_sigma_arr(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let med = s[s.len() / 2];
    let mut dev: Vec<f64> = s.iter().map(|x| (x - med).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    1.4826 * dev[dev.len() / 2]
}

/// Bayer 域热像素过滤 (整帧版)。
pub fn filter_hot_pixels(bayer: &mut [u16], p: &Probe) -> i32 {
    filter_hot_pixels_rect(bayer, p, 0, 0, p.width, p.height)
}

pub fn filter_hot_pixels_rect(
    bayer: &mut [u16],
    p: &Probe,
    rx0: i32,
    ry0: i32,
    rx1: i32,
    ry1: i32,
) -> i32 {
    filter_hot_pixels_x(bayer, p, p.width, 0, 0, rx0, ry0, rx1, ry1)
}

/// 紧凑版: bayer 只含矩形 [ox,oy) 起的一块 (行距 stride)。
#[allow(clippy::too_many_arguments)]
pub fn filter_hot_pixels_compact(
    bayer: &mut [u16],
    p: &Probe,
    ox: i32,
    oy: i32,
    stride: i32,
    rx0: i32,
    ry0: i32,
    rx1: i32,
    ry1: i32,
) -> i32 {
    filter_hot_pixels_x(bayer, p, stride, ox, oy, rx0, ry0, rx1, ry1)
}

#[allow(clippy::too_many_arguments)]
fn filter_hot_pixels_x(
    bayer: &mut [u16],
    p: &Probe,
    stride: i32,
    ox: i32,
    oy: i32,
    rx0: i32,
    ry0: i32,
    rx1: i32,
    ry1: i32,
) -> i32 {
    let (w, h) = (p.width, p.height);
    let rx0 = rx0.max(0);
    let ry0 = ry0.max(0);
    let rx1 = rx1.min(w);
    let ry1 = ry1.min(h);
    if rx1 - rx0 < 3 || ry1 - ry0 < 3 {
        return 0;
    }
    // σ 预估计: 步长 8 网格
    let mut dv: [Vec<f64>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut y = ry0;
    while y < ry1 {
        let mut x = rx0;
        while x < rx1 {
            let m = ring_median(bayer, stride, ox, oy, w, h, x, y);
            if !m.is_nan() {
                let par = ((y & 1) * 2 + (x & 1)) as usize;
                dv[par].push((bayer[((y - oy) * stride + (x - ox)) as usize] as i32) as f64 - (m as f64));
            }
            x += 8;
        }
        y += 8;
    }
    let mut thr = [0f64; 4];
    for par in 0..4 {
        let px = (par & 1) as usize;
        let py = ((par >> 1) & 1) as usize;
        let range = p.white_level - p.black[py][px];
        let mut sig = 0.0;
        if dv[par].len() >= 16 {
            sig = mad_sigma_arr(&dv[par]);
        }
        thr[par] = (HOT_K * sig).max(HOT_FLOOR_FRAC * range);
    }
    // 主遍: 64 行条带
    let mut replaced = 0i32;
    const STRIP: i32 = 64;
    let mx0 = (rx0 - 1).max(0);
    let mx1 = (rx1 + 1).min(w);
    let mw = mx1 - mx0;
    let mut med_buf = vec![0f32; ((STRIP + 2) * mw) as usize];
    // 中位数非负, -1 表示尚未计算
    const UNSET: f32 = -1.0;
    let mut cands: Vec<(i32, i32, f32, f64)> = Vec::new();
    let mut sy0 = ry0;
    while sy0 < ry1 {
        let sy1 = (sy0 + STRIP).min(ry1);
        let my0 = (sy0 - 1).max(0);
        let my1 = (sy1 + 1).min(h);
        // 中位数只在需要时计算: d = v - 中位 > thr 要求环上至少一半采样低于
        // v - thr, 先用计数筛掉绝大多数像素。结果与逐像素全算完全一致。
        med_buf.fill(UNSET);
        let at = |xx: i32, yy: i32| ((yy - my0) * mw + (xx - mx0)) as usize;
        cands.clear();
        for yy in sy0..sy1 {
            let base = (yy - oy) * stride - ox;
            let par0 = ((yy & 1) * 2) as usize;
            let inner_y = yy >= 2 && yy < h - 2;
            for xx in rx0..rx1 {
                let v = bayer[(base + xx) as usize];
                let t = thr[par0 + (xx & 1) as usize];
                if inner_y && xx >= 2 && xx < w - 2 {
                    let lim = v as f64 - t;
                    if lim <= 0.0 {
                        continue;
                    }
                    // 整数比较: s < lim  <=>  s < ceil(lim)
                    let lim = lim.ceil() as i32;
                    let c = (base + xx) as usize;
                    let r = 2 * stride as usize;
                    let below = |i: usize| ((bayer[i] as i32) < lim) as u32;
                    let n = below(c - r - 2) + below(c - r) + below(c - r + 2)
                        + below(c - 2) + below(c + 2)
                        + below(c + r - 2) + below(c + r) + below(c + r + 2);
                    if n < 4 {
                        continue;
                    }
                }
                let m = ring_median(bayer, stride, ox, oy, w, h, xx, yy);
                if m.is_nan() {
                    continue;
                }
                let d = (v as i32) as f64 - m as f64;
                if d <= t {
                    continue;
                }
                // 邻居中位数必须在任何替换发生前算好
                for ny in (yy - 1).max(my0)..(yy + 2).min(my1) {
                    for nx in (xx - 1).max(mx0)..(xx + 2).min(mx1) {
                        let k = at(nx, ny);
                        if med_buf[k] == UNSET {
                            med_buf[k] = ring_median(bayer, stride, ox, oy, w, h, nx, ny);
                        }
                    }
                }
                cands.push((xx, yy, m, d));
            }
        }
        for &(xx, yy, m, d) in &cands {
            // 孤立确认: 距离 1 邻居 (异色) 的最大超出
            let mut max_sup = 0f64;
            for ny in (yy - 1).max(my0)..(yy + 2).min(my1) {
                let qb = (ny - oy) * stride - ox;
                for nx in (xx - 1).max(mx0)..(xx + 2).min(mx1) {
                    if nx == xx && ny == yy {
                        continue;
                    }
                    let qm = med_buf[at(nx, ny)];
                    if qm.is_nan() {
                        continue;
                    }
                    let qd = (bayer[(qb + nx) as usize] as i32) as f64 - (qm as f64);
                    if qd > max_sup {
                        max_sup = qd;
                    }
                }
            }
            if max_sup < HOT_SUPPORT_FRAC * d {
                bayer[((yy - oy) * stride - ox + xx) as usize] = m.round() as u16;
                replaced += 1;
            }
        }
        sy0 += STRIP;
    }
    replaced
}

// ================= 按带去马赛克 =================

/// 显示方向行带 [y0,y1) 对应的存储域矩形 {sx0, sy0, sx1, sy1} (含 1px 边缘)。
pub fn display_band_to_storage_rect(p: &Probe, y0: i32, y1: i32) -> [i32; 4] {
    let (w, h) = (p.width, p.height);
    let (mut sx0, mut sy0, mut sx1, mut sy1);
    match p.orientation {
        3 | 4 => {
            sx0 = 0;
            sx1 = w;
            sy0 = h - y1;
            sy1 = h - y0;
        }
        5 | 6 => {
            sx0 = y0;
            sx1 = y1;
            sy0 = 0;
            sy1 = h;
        }
        7 | 8 => {
            sx0 = w - y1;
            sx1 = w - y0;
            sy0 = 0;
            sy1 = h;
        }
        _ => {
            sx0 = 0;
            sx1 = w;
            sy0 = y0;
            sy1 = y1;
        }
    }
    sx0 = (sx0 - 1).max(0);
    sy0 = (sy0 - 1).max(0);
    sx1 = (sx1 + 1).min(w);
    sy1 = (sy1 + 1).min(h);
    [sx0, sy0, sx1, sy1]
}

/// 按带去马赛克 (整帧 Bayer 版): 显示方向行 [y0,y1) -> outR/outG/outB。
pub fn decode_band_to_planar(
    bayer: &[u16],
    p: &Probe,
    y0: i32,
    y1: i32,
    out_r: &mut [f32],
    out_g: &mut [f32],
    out_b: &mut [f32],
) {
    decode_band_to_planar_region(bayer, p, 0, 0, p.width, y0, y1, out_r, out_g, out_b);
}

/// 按带去马赛克 (紧凑区域版)。
#[allow(clippy::too_many_arguments)]
pub fn decode_band_to_planar_region(
    bayer: &[u16],
    p: &Probe,
    ox: i32,
    oy: i32,
    stride: i32,
    y0: i32,
    y1: i32,
    out_r: &mut [f32],
    out_g: &mut [f32],
    out_b: &mut [f32],
) {
    let rows = if stride > 0 { (bayer.len() / stride as usize) as i32 } else { 0 };
    if stride <= 0 || rows <= 0 {
        return;
    }
    let (blk, inv_range) = black_inv_range(p);
    let lin_neg = lin_neg_mode();
    let clamp = tap_clamp(p, ox, oy, stride, rows, y0, y1);
    let tap = |x: i32, y: i32| -> f32 {
        let (x, y) = clamp_xy(clamp, ox, oy, stride, rows, x, y);
        let f = ((bayer[((y - oy) * stride + (x - ox)) as usize] as i32) as f64
            - blk[(y & 1) as usize][(x & 1) as usize])
            * inv_range[(y & 1) as usize][(x & 1) as usize];
        if f < 0.0 && lin_neg < 2 {
            0.0
        } else {
            f as f32
        }
    };
    decode_band_to_planar_x(p, y0, y1, out_r, out_g, out_b, lin_neg, tap);
}

/// CFA 校准后 f32 Bayer 平面去马赛克 (整帧版)。
/// 平面值为 DN 等效 (黑电平+校准信号, 见 calib::CfaCalib);
/// tap 不钳零: 暗/偏相减后的负噪声残差保留, 避免钳零正偏
/// (等价 SF_LIN_NEG=2 的 tap 语义, 矩阵输出钳零仍按 lin_neg)。
/// 前提是平面黑电平与探针一致: 相机 RAW 探针阶段 LibRaw 不
/// 报告黑电平 (Canon 实测 0, 解码后 2048), CFA 构建/施加时
/// 必须用解码探针/校准帧黑电平, 否则 tap 整体负偏约
/// black/range, 矩阵相消后 R/B 塌零只剩绿 (M42 子集实测)。
#[allow(clippy::too_many_arguments)]
pub fn decode_band_to_planar_f32(
    bayer: &[f32],
    p: &Probe,
    y0: i32,
    y1: i32,
    out_r: &mut [f32],
    out_g: &mut [f32],
    out_b: &mut [f32],
) {
    decode_band_to_planar_f32_region(bayer, p, 0, 0, p.width, y0, y1, out_r, out_g, out_b);
}

/// CFA 校准后 f32 Bayer 平面去马赛克 (紧凑区域版)。
#[allow(clippy::too_many_arguments)]
pub fn decode_band_to_planar_f32_region(
    bayer: &[f32],
    p: &Probe,
    ox: i32,
    oy: i32,
    stride: i32,
    y0: i32,
    y1: i32,
    out_r: &mut [f32],
    out_g: &mut [f32],
    out_b: &mut [f32],
) {
    let rows = if stride > 0 { (bayer.len() / stride as usize) as i32 } else { 0 };
    if stride <= 0 || rows <= 0 {
        return;
    }
    let (blk, inv_range) = black_inv_range(p);
    let lin_neg = lin_neg_mode();
    let clamp = tap_clamp(p, ox, oy, stride, rows, y0, y1);
    let tap = |x: i32, y: i32| -> f32 {
        let (x, y) = clamp_xy(clamp, ox, oy, stride, rows, x, y);
        ((bayer[((y - oy) * stride + (x - ox)) as usize] as f64
            - blk[(y & 1) as usize][(x & 1) as usize])
            * inv_range[(y & 1) as usize][(x & 1) as usize]) as f32
    };
    decode_band_to_planar_x(p, y0, y1, out_r, out_g, out_b, lin_neg, tap);
}

fn black_inv_range(p: &Probe) -> ([[f64; 2]; 2], [[f64; 2]; 2]) {
    let mut inv_range = [[0f64; 2]; 2];
    let mut blk = [[0f64; 2]; 2];
    for py in 0..2 {
        for px in 0..2 {
            blk[py][px] = p.black[py][px];
            inv_range[py][px] = 1.0 / (p.white_level - p.black[py][px]);
        }
    }
    (blk, inv_range)
}

/// v68.40 C线②: 线性负值钳零是 M45 顶边彩噪带主因。单帧
/// 实测 (EOS 60D CR2, 天空约 12DN): 色彩矩阵 G 行近相消
/// (sg=-0.45r+1.67g-0.73b), 单帧 sg 37-40% 为负被钳零,
/// 均值正偏约 +40%; 内区 28 帧平均后中位≈钳后均值, 低
/// 覆盖边缘 (feather+漂移, 有效帧数约 1-3) 中位塌到近零,
/// R/B 行不相消故不塌 -> 顶/右约 30-60px 品红彩噪带
/// (lin32 顶行 G 中位 0.00105 vs 内区 0.00262, R/B 不变;
/// allpost0 顶行 G 中位精确 0、零值占比 57%)。Siril 线性
/// 栈保留负值, 顶行三通道中位齐平。SF_LIN_NEG: 0=旧钳零
/// (逐字节回锚), 1=矩阵输出保留负值, 2=另 Bayer 黑电平
/// 以下也保留 (tap 不钳)。默认待子集/全量证据定版。
/// CFA 校准 f32 平面 tap 恒不钳 (校准信号可为负, 见上)。
fn lin_neg_mode() -> i32 {
    std::env::var("SF_LIN_NEG")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0)
}

/// 区域版契约: bayer 只含 [ox,ox+stride)×[oy,oy+rows) 一块,
/// 调用方须保证本带存储域矩形 (含 1px 边缘) 被区域包含。万一
/// begin/read 两次带范围不一致 (大位移下 source_range 回退曾
/// 造成此事, 已在 accum::source_range 修复), 采样坐标钳到区域
/// 边缘复制, 而不是 (y-oy)*stride 负数回绕 panic; 正常路径
/// clamp=false, 与原逐值一致。
fn tap_clamp(p: &Probe, ox: i32, oy: i32, stride: i32, rows: i32, y0: i32, y1: i32) -> bool {
    let rect = display_band_to_storage_rect(p, y0, y1);
    ox > rect[0] || oy > rect[1] || ox + stride < rect[2] || oy + rows < rect[3]
}

fn clamp_xy(clamp: bool, ox: i32, oy: i32, stride: i32, rows: i32, x: i32, y: i32) -> (i32, i32) {
    if clamp {
        (x.clamp(ox, ox + stride - 1), y.clamp(oy, oy + rows - 1))
    } else {
        (x, y)
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_band_to_planar_x<F: Fn(i32, i32) -> f32>(
    p: &Probe,
    y0: i32,
    y1: i32,
    out_r: &mut [f32],
    out_g: &mut [f32],
    out_b: &mut [f32],
    lin_neg: i32,
    tap: F,
) {
    let (w, h, dw) = (p.width, p.height, p.display_width);
    let m = cam_to_srgb_matrix(p);
    let cfa = &p.cfa_ch;
    let ori = p.orientation;
    for dy in y0..y1 {
        let band_base = ((dy - y0) * dw) as usize;
        for dx in 0..dw {
            let (x, y) = match ori {
                2 => (w - 1 - dx, dy),
                3 => (w - 1 - dx, h - 1 - dy),
                4 => (dx, h - 1 - dy),
                5 => (dy, dx),
                6 => (dy, h - 1 - dx),
                7 => (w - 1 - dy, h - 1 - dx),
                8 => (w - 1 - dy, dx),
                _ => (dx, dy),
            };
            let ch = cfa[(y & 1) as usize][(x & 1) as usize];
            let c = tap(x, y);
            let xl = clamp_idx(x - 1, w);
            let xr = clamp_idx(x + 1, w);
            let yu = clamp_idx(y - 1, h);
            let yd = clamp_idx(y + 1, h);
            let up = tap(x, yu);
            let dn = tap(x, yd);
            let lf = tap(xl, y);
            let rt = tap(xr, y);
            let ul = tap(xl, yu);
            let ur = tap(xr, yu);
            let dl = tap(xl, yd);
            let dr = tap(xr, yd);
            let (r, g, b);
            if ch == 0 {
                r = c;
                g = (up + dn + lf + rt) * 0.25;
                b = (ul + ur + dl + dr) * 0.25;
            } else if ch == 2 {
                b = c;
                g = (up + dn + lf + rt) * 0.25;
                r = (ul + ur + dl + dr) * 0.25;
            } else {
                g = c;
                let h_ch = cfa[(y & 1) as usize][((x & 1) ^ 1) as usize];
                if h_ch == 0 {
                    r = (lf + rt) * 0.5;
                    b = (up + dn) * 0.5;
                } else {
                    b = (lf + rt) * 0.5;
                    r = (up + dn) * 0.5;
                }
            }
            let sr = m[0][0] * (r as f64) + m[0][1] * (g as f64) + m[0][2] * (b as f64);
            let sg = m[1][0] * (r as f64) + m[1][1] * (g as f64) + m[1][2] * (b as f64);
            let sb = m[2][0] * (r as f64) + m[2][1] * (g as f64) + m[2][2] * (b as f64);
            let q = band_base + (dx as usize);
            if lin_neg >= 1 {
                out_r[q] = sr as f32;
                out_g[q] = sg as f32;
                out_b[q] = sb as f32;
            } else {
                out_r[q] = sr.max(0.0) as f32;
                out_g[q] = sg.max(0.0) as f32;
                out_b[q] = sb.max(0.0) as f32;
            }
        }
    }
}

#[cfg(test)]
mod opcode_tests {
    use super::*;

    fn push32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn push64(v: &mut Vec<u8>, x: f64) {
        v.extend_from_slice(&x.to_be_bytes());
    }

    fn gain_map_list(pv: u32, ph: u32, planes: u32, f: impl Fn(u32, u32) -> f32) -> Vec<u8> {
        let mut data = Vec::new();
        for x in [0u32, 0, 3000, 4000, 0, 4, 2, 2, pv, ph] {
            push32(&mut data, x);
        }
        for x in [1.0f64 / pv as f64, 1.0 / ph as f64, 0.0, 0.0] {
            push64(&mut data, x);
        }
        push32(&mut data, planes);
        for v in 0..pv {
            for h in 0..ph {
                for _ in 0..planes {
                    data.extend_from_slice(&f(v, h).to_bits().to_be_bytes());
                }
            }
        }
        let mut l = Vec::new();
        push32(&mut l, 2); // 两个 opcode: GainMap + 一个别的
        push32(&mut l, 9);
        push32(&mut l, 0x01030000);
        push32(&mut l, 1);
        push32(&mut l, data.len() as u32);
        l.extend_from_slice(&data);
        push32(&mut l, 4); // FixBadPixelsConstant
        push32(&mut l, 0x01030000);
        push32(&mut l, 1);
        push32(&mut l, 8);
        push32(&mut l, 0);
        push32(&mut l, 0);
        l
    }

    #[test]
    fn parses_gain_map_and_other_opcode() {
        let l = gain_map_list(9, 13, 4, |v, h| {
            let dy = v as f32 - 4.0;
            let dx = h as f32 - 6.0;
            1.0 + 0.02 * (dx * dx + dy * dy).sqrt()
        });
        let (maps, others) = parse_opcode_list(&l);
        assert_eq!(maps.len(), 1);
        assert_eq!(others, vec![4]);
        let m = &maps[0];
        assert_eq!((m.points_v, m.points_h, m.map_planes), (9, 13, 4));
        assert!((m.center_gain - 1.0).abs() < 1e-4);
        assert!(m.corner_gain > 1.13 && m.max_gain >= m.corner_gain - 1e-4);
    }

    #[test]
    fn rejects_non_finite_or_non_positive_gain_samples() {
        for bad_gain in [f32::NAN, f32::INFINITY, 0.0, -0.5] {
            let l = gain_map_list(3, 3, 1, |v, h| if v == 1 && h == 1 { bad_gain } else { 1.0 });
            let (maps, others) = parse_opcode_list(&l);
            assert!(maps.is_empty(), "invalid gain sample must not be accepted: {bad_gain}");
            assert_eq!(others.first(), Some(&9));
        }
    }

    #[test]
    fn rejects_invalid_gain_map_geometry_and_dimensions() {
        let mut l = gain_map_list(3, 3, 1, |_, _| 1.0);
        // GainMap payload starts after list header + opcode header.
        let payload = 4 + 16;
        l[payload..payload + 4].copy_from_slice(&10u32.to_be_bytes());
        l[payload + 8..payload + 12].copy_from_slice(&5u32.to_be_bytes());
        let (maps, others) = parse_opcode_list(&l);
        assert!(maps.is_empty());
        assert_eq!(others.first(), Some(&9));

        let mut l = gain_map_list(3, 3, 1, |_, _| 1.0);
        l[payload + 32..payload + 36].copy_from_slice(&u32::MAX.to_be_bytes());
        l[payload + 36..payload + 40].copy_from_slice(&u32::MAX.to_be_bytes());
        l[payload + 72..payload + 76].copy_from_slice(&u32::MAX.to_be_bytes());
        let (maps, _) = parse_opcode_list(&l);
        assert!(maps.is_empty());
    }

    #[test]
    fn oversized_opcode_count_is_reported_without_partial_trust() {
        let mut list = Vec::new();
        push32(&mut list, (MAX_OPCODE_LIST_ENTRIES as u32) + 1);
        let (maps, others) = parse_opcode_list(&list);
        assert!(maps.is_empty());
        assert_eq!(others, vec![OPCODE_LIST_PARSE_ERROR_ID]);
    }

    #[test]
    fn truncated_opcode_header_and_payload_are_reported() {
        let mut header = Vec::new();
        push32(&mut header, 1);
        header.extend_from_slice(&[0u8; 7]);
        assert_eq!(parse_opcode_list(&header).1, vec![OPCODE_LIST_PARSE_ERROR_ID]);

        let mut payload = Vec::new();
        push32(&mut payload, 1);
        push32(&mut payload, 1234);
        push32(&mut payload, 0x01030000);
        push32(&mut payload, 1);
        push32(&mut payload, 128);
        payload.extend_from_slice(&[0u8; 8]);
        assert_eq!(parse_opcode_list(&payload).1, vec![OPCODE_LIST_PARSE_ERROR_ID]);
    }

    #[test]
    fn be32_rejects_unrepresentable_ranges() {
        assert_eq!(be32(&[1, 2, 3, 4], 0), Some(0x01020304));
        assert_eq!(be32(&[1, 2, 3, 4], usize::MAX), None);
    }

    #[test]
    fn truncated_or_empty_list_is_safe() {
        assert!(parse_opcode_list(&[]).0.is_empty());
        let l = gain_map_list(3, 3, 1, |_, _| 1.0);
        for cut in 0..l.len() {
            // Every prefix must be handled without panic. A fully present first
            // opcode may be retained even if a later opcode is truncated.
            let _ = parse_opcode_list(&l[..cut]);
        }
        let mut bad = vec![0xFFu8; 64];
        bad[0..4].copy_from_slice(&5u32.to_be_bytes());
        let _ = parse_opcode_list(&bad);
    }

    #[test]
    fn reports_unconsumed_trailing_bytes() {
        let mut list = Vec::new();
        push32(&mut list, 0);
        list.extend_from_slice(&[0xAA, 0x55]);
        let (maps, others) = parse_opcode_list(&list);
        assert!(maps.is_empty());
        assert_eq!(others, vec![OPCODE_LIST_PARSE_ERROR_ID]);
    }

    #[test]
    fn empty_opcode_list_is_valid_only_when_exactly_empty_after_count() {
        let mut list = Vec::new();
        push32(&mut list, 0);
        let (maps, others) = parse_opcode_list(&list);
        assert!(maps.is_empty());
        assert!(others.is_empty());
    }
}


#[cfg(test)]
mod probe_safety_tests {
    use super::*;

    #[test]
    fn rejects_truncated_ifd_without_panicking() {
        let d = b"II*\0\x04\0\0\0";
        let p = probe(d);
        assert!(!p.supported);
        assert!(p.reason.unwrap().contains("IFD"));
    }

    #[test]
    fn rejects_invalid_tiff_headers_and_tiny_inputs() {
        for d in [&[][..], &[0u8; 3][..], &b"not-a-dng"[..]] {
            assert!(!probe(d).supported);
        }
    }

    #[test]
    fn rejects_truncated_lossless_jpeg_sof_segment() {
        let d = [0xFF, 0xC3, 0x00, 0x02, 0x00, 0x00];
        assert!(scan_jpeg_header(&d, 0, d.len()).is_none());
        let d2 = [0xFF, 0xC3, 0x00, 0x0B, 0x0C, 0x00, 0x10, 0x00, 0x10, 0x01, 0x01];
        assert!(scan_jpeg_header(&d2, 0, d2.len()).is_none());
    }

    #[test]
    fn validates_ifd_external_value_ranges() {
        // TIFF header -> IFD at 8; one LONG[2] field points beyond EOF.
        let mut d = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&256u16.to_le_bytes());
        d.extend_from_slice(&4u16.to_le_bytes());
        d.extend_from_slice(&2u32.to_le_bytes());
        d.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        let p = probe(&d);
        assert!(!p.supported);
        assert!(p.reason.unwrap().contains("越界"));
    }
}


#[cfg(test)]
mod v37_decode_entry_tests {
    use super::*;

    fn valid_probe() -> Probe {
        let mut p = Probe::bad("");
        p.supported = true;
        p.reason = None;
        p.width = 16; p.height = 12;
        p.orientation = 1; p.display_width = 16; p.display_height = 12;
        p.white_level = 4095.0;
        p.black = [[64.0; 2]; 2];
        p.neutral = [1.0; 3];
        p.color_matrix1 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        p.cfa_ch = [[0, 1], [1, 2]];
        p.little_endian = true;
        p.chunks = vec![[7, 1, 16, 12, 0, 0]];
        p
    }

    #[test]
    fn decode_rejects_forged_probe_dimensions() {
        let mut p = valid_probe();
        p.width = i32::MAX;
        let e = validate_decode_probe(b"II*\0\0\0\0\0", &p).unwrap_err();
        assert!(e.0.contains("安全上限") || e.0.contains("溢出"));
    }

    #[test]
    fn decode_rejects_probe_and_input_endian_mismatch() {
        let mut p = valid_probe();
        p.little_endian = false;
        let e = validate_decode_probe(b"II*\0\0\0\0\0", &p).unwrap_err();
        assert!(e.0.contains("字节序"));
    }

    #[test]
    fn region_decoder_rejects_empty_and_out_of_bounds_rectangles() {
        let p = valid_probe();
        assert!(validate_region(&p, 4, 4, 4, 8).is_err());
        assert!(validate_region(&p, -1, 0, 4, 4).is_err());
        assert!(validate_region(&p, 0, 0, 17, 4).is_err());
        assert_eq!(validate_region(&p, 2, 3, 8, 9).unwrap(), 36);
    }

    #[test]
    fn band_decode_clamps_when_region_does_not_cover_band() {
        // begin/read 带范围不一致时采样钳到区域边缘, 不得 panic
        // (M31 大位移累积段曾在此负索引回绕)。
        let p = valid_probe();
        // 区域只含行 8..12 (oy=8, 4 行), 却请求读带 0..4
        let bayer = vec![1000u16; 16 * 4];
        let (mut r, mut g, mut b) = (vec![0f32; 64], vec![0f32; 64], vec![0f32; 64]);
        decode_band_to_planar_region(&bayer, &p, 0, 8, 16, 0, 4, &mut r, &mut g, &mut b);
        assert!(r.iter().all(|v| v.is_finite() && *v > 0.0));
        // 空区域直接返回, 不 panic
        decode_band_to_planar_region(&[], &p, 0, 0, 16, 0, 4, &mut r, &mut g, &mut b);
    }

    #[test]
    fn decode_rejects_singular_color_matrix() {
        let mut p = valid_probe();
        p.color_matrix1 = [[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 0.0, 0.0]];
        let e = validate_decode_probe(b"II*\0\0\0\0\0", &p).unwrap_err();
        assert!(e.0.contains("不可逆"));
    }

    #[test]
    fn decode_rejects_forged_chunk_ranges() {
        let mut p = valid_probe();
        p.chunks[0][0] = i64::MAX;
        let e = validate_decode_probe(b"II*\0\0\0\0\0", &p).unwrap_err();
        assert!(e.0.contains("数据块"));
    }

    #[test]
    fn decode_rejects_non_finite_color_calibration() {
        let mut p = valid_probe();
        p.color_matrix1[1][2] = f64::NAN;
        let e = validate_decode_probe(b"II*\0\0\0\0\0", &p).unwrap_err();
        assert!(e.0.contains("颜色标定"));
    }

}

// ===================== 拍摄时间 (仅诊断用) =====================
// 只读 TIFF 头与两张 IFD (IFD0 / ExifIFD), 不碰像素数据, 失败一律返回 None。
// 用于在摘要里给出"相邻帧拍摄间隔", 判断中间是否缺了照片。

fn tiff_u16(b: &[u8], le: bool) -> u16 {
    if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) }
}
fn tiff_u32(b: &[u8], le: bool) -> u32 {
    if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
}

struct IfdEntry {
    tag: u16,
    typ: u16,
    count: u32,
    val: [u8; 4],
}

fn read_ifd<R: std::io::Read + std::io::Seek>(f: &mut R, off: u64, le: bool) -> Option<Vec<IfdEntry>> {
    f.seek(std::io::SeekFrom::Start(off)).ok()?;
    let mut nb = [0u8; 2];
    f.read_exact(&mut nb).ok()?;
    let n = tiff_u16(&nb, le) as usize;
    if n == 0 || n > 1024 {
        return None;
    }
    let mut buf = vec![0u8; n * 12];
    f.read_exact(&mut buf).ok()?;
    Some(
        buf.chunks_exact(12)
            .map(|e| IfdEntry {
                tag: tiff_u16(&e[0..2], le),
                typ: tiff_u16(&e[2..4], le),
                count: tiff_u32(&e[4..8], le),
                val: [e[8], e[9], e[10], e[11]],
            })
            .collect(),
    )
}

fn entry_ascii<R: std::io::Read + std::io::Seek>(f: &mut R, e: &IfdEntry, le: bool) -> Option<String> {
    if e.typ != 2 || e.count == 0 || e.count > 256 {
        return None;
    }
    let bytes: Vec<u8> = if e.count <= 4 {
        e.val[..e.count as usize].to_vec()
    } else {
        f.seek(std::io::SeekFrom::Start(tiff_u32(&e.val, le) as u64)).ok()?;
        let mut v = vec![0u8; e.count as usize];
        f.read_exact(&mut v).ok()?;
        v
    };
    let s: String = bytes.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
    Some(s.trim().to_string())
}

/// "YYYY:MM:DD HH:MM:SS" -> 自 1970-01-01 起的秒数 (按同一本地时区比较间隔, 不换算时区)。
pub fn parse_exif_datetime(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse::<i64>().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hh, mi, ss) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || hh > 23 || mi > 59 || ss > 60 || y < 1970 {
        return None;
    }
    // days_from_civil
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + hh * 3600 + mi * 60 + ss) as f64)
}

/// 读 EXIF 有效曝光 EV = log2(曝光秒 × ISO/100 / 光圈²) (HDR 包围增益
/// 真值源; 线性域信号 ∝ 秒×ISO增益/光圈²)。TIFF 系 (CR2/NEF/ARW/DNG)
/// 与 JPEG APP1 均可; CR3 (ISO-BMFF) / 无 EXIF 返回 None, 调用方回退
/// 星流量估计并明示。ISO 缺失按 100、光圈缺失/为 0 按 1 (同组同机时
/// 常量因子在增益比中抵消); 曝光秒缺失或非正返回 None。
pub fn read_exposure_ev(path: &std::path::Path) -> Option<f64> {
    let mut f = std::fs::File::open(path).ok()?;
    exposure_ev_from(&mut f)
}

fn entry_rational<R: std::io::Read + std::io::Seek>(f: &mut R, e: &IfdEntry, le: bool) -> Option<f64> {
    if e.count == 0 { return None; }
    let off = if (e.typ == 5 && e.count == 1) || (e.typ == 10 && e.count == 1) {
        tiff_u32(&e.val, le) as u64
    } else { return None; };
    f.seek(std::io::SeekFrom::Start(off)).ok()?;
    let mut b = [0u8; 8];
    f.read_exact(&mut b).ok()?;
    let (num, den) = if e.typ == 5 {
        (tiff_u32(&b[0..4], le) as f64, tiff_u32(&b[4..8], le) as f64)
    } else {
        (tiff_u32(&b[0..4], le) as i32 as f64, tiff_u32(&b[4..8], le) as i32 as f64)
    };
    if den == 0.0 { None } else { Some(num / den) }
}

fn entry_int(e: &IfdEntry, le: bool) -> Option<f64> {
    if e.count == 0 { return None; }
    match e.typ {
        3 => Some(tiff_u16(&e.val[0..2], le) as f64),
        4 => Some(tiff_u32(&e.val, le) as f64),
        9 => Some(tiff_u32(&e.val, le) as i32 as f64),
        _ => None,
    }
}

pub fn exposure_ev_from<R: std::io::Read + std::io::Seek>(f: &mut R) -> Option<f64> {
    // JPEG: 扫 APP1 Exif 段定位内嵌 TIFF 头; TIFF 系文件头即 TIFF。
    let mut hd = [0u8; 2];
    f.read_exact(&mut hd).ok()?;
    let tiff_base: u64 = if hd == [0xFF, 0xD8] {
        let mut base = None;
        for _ in 0..32 {
            let mut m = [0u8; 4];
            if f.read_exact(&mut m).is_err() { break; }
            if m[0] != 0xFF { break; }
            let len = ((m[2] as usize) << 8 | m[3] as usize).saturating_sub(2);
            if m[1] == 0xE1 && len >= 6 {
                let mut tag = [0u8; 6];
                f.read_exact(&mut tag).ok()?;
                if &tag == b"Exif\0\0" {
                    base = Some(f.stream_position().ok()?);
                    break;
                }
                f.seek(std::io::SeekFrom::Current(len as i64 - 6)).ok()?;
            } else if m[1] == 0xDA || m[1] == 0xD9 {
                break;
            } else {
                f.seek(std::io::SeekFrom::Current(len as i64)).ok()?;
            }
        }
        base?
    } else { 0 };
    f.seek(std::io::SeekFrom::Start(tiff_base)).ok()?;
    let mut th = [0u8; 8];
    f.read_exact(&mut th).ok()?;
    let le = match &th[0..2] { b"II" => true, b"MM" => false, _ => return None };
    if tiff_u16(&th[2..4], le) != 42 { return None; }
    // 注: IFD 内偏移相对 TIFF 头; JPEG 内嵌时须加 tiff_base。
    let read_ifd_at = |f: &mut R, off: u32| -> Option<Vec<IfdEntry>> {
        read_ifd(f, tiff_base + off as u64, le)
    };
    let ifd0 = read_ifd_at(f, tiff_u32(&th[4..8], le))?;
    let mut entries = ifd0;
    if let Some(e) = entries.iter().find(|e| e.tag == 0x8769) {
        let off = tiff_u32(&e.val, le);
        if let Some(exif) = read_ifd_at(f, off) {
            entries.extend(exif);
        }
    }
    // entry_rational 的值偏移同样相对 TIFF 头: 借道偏移修正的包装读取。
    let rat = |f: &mut R, tag: u16| -> Option<f64> {
        let e = entries.iter().find(|e| e.tag == tag)?;
        if tiff_base == 0 {
            entry_rational(f, e, le)
        } else {
            let mut e2 = IfdEntry { tag: e.tag, typ: e.typ, count: e.count, val: e.val };
            let off = tiff_u32(&e2.val, le) as u64 + tiff_base;
            e2.val = (off as u32).to_le_bytes();
            // entry_rational 按 le 解 val; 大端 JPEG 罕见, 仅小端走此路。
            if le { entry_rational(f, &e2, le) } else { None }
        }
    };
    let secs = rat(f, 0x829A)?;
    if !(secs > 0.0 && secs.is_finite()) { return None; }
    let iso = entries.iter().find(|e| e.tag == 0x8827)
        .and_then(|e| entry_int(e, le)).filter(|v| *v > 0.0).unwrap_or(100.0);
    let fnum = rat(f, 0x829D).filter(|v| *v > 0.0).unwrap_or(1.0);
    let eff = secs * (iso / 100.0) / (fnum * fnum);
    if eff > 0.0 && eff.is_finite() { Some(eff.log2()) } else { None }
}

/// 读拍摄时间 (秒, 含亚秒): 优先 ExifIFD 的 DateTimeOriginal(+SubSec), 其次 IFD0 的 DateTime。
pub fn read_capture_secs(path: &std::path::Path) -> Option<f64> {
    let mut f = std::fs::File::open(path).ok()?;
    capture_secs_from(&mut f)
}

pub fn capture_secs_from<R: std::io::Read + std::io::Seek>(f: &mut R) -> Option<f64> {
    let mut hd = [0u8; 8];
    f.read_exact(&mut hd).ok()?;
    let le = match &hd[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if tiff_u16(&hd[2..4], le) != 42 {
        return None;
    }
    let ifd0 = read_ifd(f, tiff_u32(&hd[4..8], le) as u64, le)?;
    let mut best: Option<f64> = None;
    if let Some(e) = ifd0.iter().find(|e| e.tag == 0x8769) {
        let off = tiff_u32(&e.val, le) as u64;
        if let Some(exif) = read_ifd(f, off, le) {
            if let Some(e) = exif.iter().find(|e| e.tag == 0x9003) {
                if let Some(t) = entry_ascii(f, e, le).and_then(|s| parse_exif_datetime(&s)) {
                    let sub = exif
                        .iter()
                        .find(|e| e.tag == 0x9291)
                        .and_then(|e| entry_ascii(f, e, le))
                        .and_then(|s| {
                            let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
                            if d.is_empty() { None } else { format!("0.{}", d).parse::<f64>().ok() }
                        })
                        .unwrap_or(0.0);
                    best = Some(t + sub);
                }
            }
        }
    }
    if best.is_none() {
        if let Some(e) = ifd0.iter().find(|e| e.tag == 0x0132) {
            best = entry_ascii(f, e, le).and_then(|s| parse_exif_datetime(&s));
        }
    }
    best
}

#[cfg(test)]
mod capture_time_tests {
    use super::*;

    /// 手工拼一个最小 TIFF: IFD0 {0x0132 DateTime, 0x8769 -> ExifIFD}, ExifIFD {0x9003, 0x9291}
    fn tiff(le: bool, dt0: &str, dto: &str, sub: &str) -> Vec<u8> {
        let p16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let p32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(if le { b"II" } else { b"MM" });
        b.extend_from_slice(&p16(42));
        b.extend_from_slice(&p32(8));
        // IFD0 @8: 2 项 -> 2+24+4 = 30 字节 -> 结束于 38
        let dt0_off = 38u32;
        let exif_off = dt0_off + 20;
        let dto_off = exif_off + 2 + 24 + 4;
        let sub_off = dto_off + 20;
        b.extend_from_slice(&p16(2));
        for (tag, typ, cnt, val) in [(0x0132u16, 2u16, 20u32, dt0_off), (0x8769, 4, 1, exif_off)] {
            b.extend_from_slice(&p16(tag));
            b.extend_from_slice(&p16(typ));
            b.extend_from_slice(&p32(cnt));
            b.extend_from_slice(&p32(val));
        }
        b.extend_from_slice(&p32(0));
        let mut d0 = dt0.as_bytes().to_vec();
        d0.push(0);
        b.extend_from_slice(&d0);
        // ExifIFD
        b.extend_from_slice(&p16(2));
        for (tag, cnt, val) in [(0x9003u16, 20u32, dto_off), (0x9291, 4, 0)] {
            b.extend_from_slice(&p16(tag));
            b.extend_from_slice(&p16(2));
            b.extend_from_slice(&p32(cnt));
            if tag == 0x9291 {
                let mut inline = [0u8; 4];
                inline[..sub.len().min(3)].copy_from_slice(&sub.as_bytes()[..sub.len().min(3)]);
                b.extend_from_slice(&inline);
            } else {
                b.extend_from_slice(&p32(val));
            }
        }
        b.extend_from_slice(&p32(0));
        let mut d1 = dto.as_bytes().to_vec();
        d1.push(0);
        b.extend_from_slice(&d1);
        let _ = sub_off;
        b
    }

    #[test]
    #[test]
    fn exposure_ev_from_tiff_exif() {
        // 手工 TIFF: IFD0 {0x8769 -> ExifIFD}, ExifIFD {曝光 30/1,
        // 光圈 28/10, ISO 800} -> EV=log2(30*8/2.8^2)=log2(30.61)
        let le = true;
        let p16 = |v: u16| v.to_le_bytes();
        let p32 = |v: u32| v.to_le_bytes();
        let mut b: Vec<u8> = Vec::new();
        b.extend(b"II"); b.extend(p16(42)); b.extend(p32(8));
        // IFD0 @8: 1 entry + next
        let exif_off = 8 + 2 + 12 + 4;
        b.extend(p16(1));
        b.extend(p16(0x8769)); b.extend(p16(4)); b.extend(p32(1)); b.extend(p32(exif_off));
        b.extend(p32(0));
        // ExifIFD: 3 entries; rational 数据跟在 IFD 后
        let rat_off = exif_off + 2 + 36 + 4;
        b.extend(p16(3));
        b.extend(p16(0x829A)); b.extend(p16(5)); b.extend(p32(1)); b.extend(p32(rat_off));
        b.extend(p16(0x829D)); b.extend(p16(5)); b.extend(p32(1)); b.extend(p32(rat_off + 8));
        b.extend(p16(0x8827)); b.extend(p16(3)); b.extend(p32(1));
        b.extend(p16(800)); b.extend(p16(0));
        b.extend(p32(0));
        b.extend(p32(30)); b.extend(p32(1));
        b.extend(p32(28)); b.extend(p32(10));
        let _ = le;
        let mut cur = std::io::Cursor::new(b);
        let ev = exposure_ev_from(&mut cur).unwrap();
        let expect = (30.0f64 * 8.0 / 7.84).log2();
        assert!((ev - expect).abs() < 1e-9, "ev={} expect={}", ev, expect);
        // 无曝光秒 -> None
        let mut cur2 = std::io::Cursor::new(b"II*\0\x08\0\0\0\0\0\0\0\0\0".to_vec());
        assert!(exposure_ev_from(&mut cur2).is_none());
    }

    #[test]
    fn parses_exif_datetime_both_endians_and_prefers_original() {
        for &le in &[true, false] {
            let t = tiff(le, "2026:12:10 21:00:00", "2026:12:10 20:15:30", "25");
            let secs = capture_secs_from(&mut std::io::Cursor::new(t)).expect("应读到时间");
            let base = parse_exif_datetime("2026:12:10 20:15:30").unwrap();
            assert!((secs - (base + 0.25)).abs() < 1e-6, "le={} secs={} base={}", le, secs, base);
        }
        let a = parse_exif_datetime("2026:12:10 20:15:30").unwrap();
        let b = parse_exif_datetime("2026:12:10 20:15:42").unwrap();
        assert_eq!(b - a, 12.0);
        let c = parse_exif_datetime("2026:12:11 00:00:00").unwrap();
        let d = parse_exif_datetime("2026:12:10 23:59:59").unwrap();
        assert_eq!(c - d, 1.0);
        assert!(parse_exif_datetime("garbage").is_none());
        assert!(capture_secs_from(&mut std::io::Cursor::new(vec![1u8, 2, 3])).is_none());
    }
}

#[cfg(test)]
mod hot_filter_equivalence_tests {
    use super::*;

    fn reference(bayer: &mut [u16], w: i32, h: i32, thr: f64) -> i32 {
        let mut n = 0;
        let mut sy0 = 0;
        while sy0 < h {
            let sy1 = (sy0 + 64).min(h);
            let med: Vec<f32> = (0..w * h).map(|i| ring_median(bayer, w, 0, 0, w, h, i % w, i / w)).collect();
            for y in sy0..sy1 {
                for x in 0..w {
                    let m = med[(y * w + x) as usize];
                    let d = bayer[(y * w + x) as usize] as f64 - m as f64;
                    if d <= thr {
                        continue;
                    }
                    let mut sup = 0f64;
                    for ny in (y - 1).max(0)..(y + 2).min(h) {
                        for nx in (x - 1).max(0)..(x + 2).min(w) {
                            if nx == x && ny == y {
                                continue;
                            }
                            let q = bayer[(ny * w + nx) as usize] as f64 - med[(ny * w + nx) as usize] as f64;
                            sup = sup.max(q);
                        }
                    }
                    if sup < HOT_SUPPORT_FRAC * d {
                        bayer[(y * w + x) as usize] = m.round() as u16;
                        n += 1;
                    }
                }
            }
            sy0 = sy1;
        }
        n
    }

    #[test]
    fn lazy_median_filter_matches_full_reference() {
        let (w, h) = (97i32, 150i32);
        let mut seed = 11u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 40) as u32
        };
        // 噪声底 + 热像素 + 两三个相邻的亮点
        let mut a: Vec<u16> = (0..w * h).map(|_| 100 + (rnd() % 7) as u16).collect();
        for _ in 0..400 {
            let i = (rnd() % (w * h) as u32) as usize;
            a[i] = 200 + (rnd() % 600) as u16;
            if rnd() % 3 == 0 && i + 1 < a.len() {
                a[i + 1] = a[i] / 2;
            }
        }
        let mut b = a.clone();
        let mut p = Probe::bad("test");
        p.width = w;
        p.height = h;
        p.white_level = 1023.0;
        p.black = [[64.0; 2]; 2];
        let got = filter_hot_pixels(&mut a, &p);
        // 与实现同样的阈值下限 (噪声很小, σ 项不起作用)
        let thr = HOT_FLOOR_FRAC * (1023.0 - 64.0);
        let want = reference(&mut b, w, h, thr);
        assert!(want > 100, "前提: 应有足够多的热像素 ({want})");
        assert_eq!(got, want);
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod edge_tap_tests {
    use super::clamp_idx;

    #[test]
    fn reflect101_keeps_bayer_phase() {
        // -1->1, n->n-2: tap 与目标像素同奇偶相位 (calib P8/边缘)
        assert_eq!(clamp_idx(-1, 6024), 1);
        assert_eq!(clamp_idx(6024, 6024), 6022);
        assert_eq!(clamp_idx(0, 6024), 0);
        assert_eq!(clamp_idx(6023, 6024), 6023);
        assert_eq!(clamp_idx(100, 6024), 100);
        for v in [-1, 6024] {
            assert_eq!(clamp_idx(v, 6024) & 1, v & 1);
        }
    }
}
