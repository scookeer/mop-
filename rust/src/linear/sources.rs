//! 线性帧数据源: DNG / .f16 夹具 / ARGB / 混合帧组。

use super::*;

// ================= 线性帧数据源 =================

/// Validate a requested image band before any decoder indexes its output buffers.
/// The native pipeline normally supplies exact-sized planes, but malformed task
/// geometry or a truncated temporary frame must return an error rather than panic.
pub(crate) fn checked_band_len(
    width: i32,
    height: i32,
    y0: i32,
    y1: i32,
    out_r: &[f32],
    out_g: &[f32],
    out_b: &[f32],
    source: &str,
) -> LRes<usize> {
    if width <= 0 || height <= 0 {
        return Err(format!("{} 图像尺寸无效：{}×{}", source, width, height));
    }
    if y0 < 0 || y1 <= y0 || y1 > height {
        return Err(format!(
            "{} 分带范围无效：y={}..{}，图像高度 {}",
            source, y0, y1, height
        ));
    }
    let pixels = (y1 - y0)
        .checked_mul(width)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| format!("{} 分带像素数量溢出", source))?;
    if out_r.len() < pixels || out_g.len() < pixels || out_b.len() < pixels {
        return Err(format!(
            "{} 分带输出缓冲区不足：需要 {}，实际 R/G/B={}/{}/{}",
            source, pixels, out_r.len(), out_g.len(), out_b.len()
        ));
    }
    Ok(pixels)
}

/// Validate the byte length of a packed temporary image before reading any bands.
pub(super) fn validate_temp_frame_file(
    path: &std::path::Path,
    width: i32,
    height: i32,
    bytes_per_pixel: u64,
    source: &str,
    index: i32,
) -> LRes<()> {
    if width <= 0 || height <= 0 {
        return Err(format!(
            "{} 第 {} 帧尺寸无效：{}×{}（{}）",
            source, index + 1, width, height, path.display()
        ));
    }
    let expected = (width as u64)
        .checked_mul(height as u64)
        .and_then(|v| v.checked_mul(bytes_per_pixel))
        .ok_or_else(|| format!("{} 第 {} 帧预期文件长度溢出（{}）", source, index + 1, path.display()))?;
    let actual = std::fs::metadata(path)
        .map_err(|e| format!("读取 {} 第 {} 帧文件信息失败（{}）：{}", source, index + 1, path.display(), e))?
        .len();
    if actual < expected {
        return Err(format!(
            "{} 第 {} 帧文件不完整（{}）：需要至少 {} 字节，实际 {} 字节",
            source, index + 1, path.display(), expected, actual
        ));
    }
    Ok(())
}

pub trait LinearSource: Send + Sync {
    fn count(&self) -> i32;
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn is_raw(&self, index: i32) -> bool;
    /// 线性科学数据 (FITS): 不是已成像图片, 输出走调性通路而非
    /// sRGB 直编码 (后者把线性 >1 硬截断, HDR 高光全失且
    /// tone_deepsky 静默不生效)。默认 false (argb 已成像帧)。
    fn is_linear_data(&self, _index: i32) -> bool { false }
    /// diag frame_sources 标签: 按真实输入 kind, 不得用 is_linear_data
    /// 推断格式 (TIFF 线性帧曾被误标 FITS, v71.1 真机 diag 抓到)。
    fn source_label(&self, index: i32) -> &'static str {
        if self.is_raw(index) { "RAW" }
        else if self.is_linear_data(index) { "FITS" }
        else { "预览" }
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()>;
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()>;
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()>;
    /// Read a band and return a per-pixel validity plane (1 = usable).
    /// The default preserves compatibility with existing sources and treats
    /// only finite RGB triplets as valid; format-specific sources may override
    /// this to preserve explicit invalid-pixel metadata.
    fn read_band_with_mask(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
        out_valid: &mut [u8],
    ) -> LRes<()> {
        let width_i = self.width();
        let height_i = self.height();
        if width_i <= 0 || height_i <= 0 || y0 < 0 || y1 <= y0 || y1 > height_i {
            return Err("线性帧源有效性掩码分带范围无效".into());
        }
        let width = usize::try_from(width_i).map_err(|_| "线性帧源宽度无效".to_string())?;
        let rows = usize::try_from(y1 - y0).map_err(|_| "线性帧源分带高度无效".to_string())?;
        let count = width.checked_mul(rows).ok_or_else(|| "线性帧源分带尺寸溢出".to_string())?;
        if out_r.len() < count || out_g.len() < count || out_b.len() < count || out_valid.len() < count {
            return Err("线性帧源有效性掩码缓冲区不足".into());
        }
        self.read_band(y0, y1, out_r, out_g, out_b)?;
        for i in 0..count {
            out_valid[i] = if out_r[i].is_finite() && out_g[i].is_finite() && out_b[i].is_finite() { 1 } else { 0 };
        }
        Ok(())
    }
    fn end_frame(&mut self);
    /// 检测/对齐相位开关 (calib 排查 P1): true 时校准帧源只除
    /// 平场不减 subtract (主帧图样噪声不注入检测星表), 累积
    /// 相位切回 false 全校准。无校准帧源默认无操作。
    fn set_calib_detect(&mut self, _detect: bool) {}
    /// v3.1.5: 派生一个状态独立的同类帧源 (供并行 worker 各持
    /// 一份); None = 不支持, 调用方回退串行。
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        None
    }
}

/// 删除一次运行的解码缓存文件 (含未完成的 .part)。
pub fn clear_dng_cache(dir: &std::path::Path, tag: &str, n: usize) {
    for i in 0..n {
        let f = dir.join(format!("sfbayer_{}_{}.u16", tag, i));
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_file(f.with_extension("part"));
    }
}

/// DNG 帧源: 探测失败的帧自动标记为回退 (由上层用预览源替换)。
pub struct DngSource {
    pub paths: Vec<PathBuf>,
    pub probes: Vec<dng::Probe>,
    pub hot_filter: bool,
    /// 混合帧组内允许各 DNG 显示尺寸不同 (由 MixedSource 逐帧归一到画布);
    /// 整组 DNG 路径保持严格同尺寸, 既有锚不变。
    pub varied_sizes: bool,
    /// 暗场坏点表 (见 calib::find_defects)。
    pub defects: Option<std::sync::Arc<Vec<u32>>>,
    /// CFA 拜耳域逐像素校准 (见 calib::CfaCalib); Some 时亮场
    /// 在去马赛克前校准为 f32 平面, None 时与旧路径逐字节一致。
    pub cfa: Option<std::sync::Arc<crate::calib::CfaCalib>>,
    pub(super) cur: i32,
    pub(super) bytes: Vec<u8>,
    pub(super) full_bayer: Option<Vec<u16>>,
    pub(super) region: Option<(Vec<u16>, i32, i32, i32)>, // bayer, ox, oy, stride
    pub(super) full_f32: Option<Vec<f32>>,
    pub(super) region_f32: Option<(Vec<f32>, i32, i32, i32)>,
    /// 解码缓存 (目录, 本次运行标签): 首次整帧解码时落盘为无压缩 u16 (存储方向, 未做热像素过滤),
    /// 之后的分带读取直接取缓存矩形, 免去重复的熵解码; 缺失/尺寸不符时自动回退原路径。
    pub(super) cache: Option<(PathBuf, String)>,
}

impl DngSource {
    pub fn new(paths: Vec<PathBuf>, hot_filter: bool) -> LRes<DngSource> {
        Self::new_inner(paths, hot_filter, false)
    }
    pub fn new_varied(paths: Vec<PathBuf>, hot_filter: bool) -> LRes<DngSource> {
        Self::new_inner(paths, hot_filter, true)
    }
    fn new_inner(paths: Vec<PathBuf>, hot_filter: bool, varied_sizes: bool) -> LRes<DngSource> {
        if paths.is_empty() {
            return Err("DNG 帧列表为空，无法创建 RAW 帧源".into());
        }
        let mut probes = Vec::with_capacity(paths.len());
        for (index, path) in paths.iter().enumerate() {
            let data = std::fs::read(path).map_err(|e| {
                format!("读取 DNG 第 {} 帧失败（{}）：{}", index + 1, path.display(), e)
            })?;
            probes.push(dng::probe(&data));
        }
        // 一个线性帧源只能使用统一画布。混入尺寸不同的 RAW 帧会让后续
        // 分带去马赛克按首帧尺寸写入缓冲区，既可能越界，也会产生错位数据。
        let reference = probes.iter().find(|probe| probe.supported);
        if !varied_sizes {
        if let Some(reference) = reference {
            for (index, probe) in probes.iter().enumerate() {
                if probe.supported
                    && (probe.display_width != reference.display_width
                        || probe.display_height != reference.display_height)
                {
                    return Err(format!(
                        "DNG 第 {} 帧尺寸不一致：{}×{}，当前组基准为 {}×{}；请将不同分辨率照片分组处理",
                        index + 1,
                        probe.display_width,
                        probe.display_height,
                        reference.display_width,
                        reference.display_height
                    ));
                }
            }
        }
        }
        Ok(DngSource {
            paths,
            probes,
            hot_filter,
            varied_sizes,
            defects: None,
            cfa: None,
            cur: -1,
            bytes: Vec::new(),
            full_bayer: None,
            region: None,
            full_f32: None,
            region_f32: None,
            cache: None,
        })
    }

    /// 启用解码缓存 (调用方负责先确认磁盘空间, 结束后调 clear_cache)。
    pub fn enable_cache(&mut self, dir: &std::path::Path, tag: &str) {
        self.cache = Some((dir.to_path_buf(), tag.to_string()));
    }

    pub fn cache_enabled(&self) -> bool {
        self.cache.is_some()
    }

    pub(super) fn cache_file(&self, idx: i32) -> Option<PathBuf> {
        self.cache
            .as_ref()
            .map(|(d, t)| d.join(format!("sfbayer_{}_{}.u16", t, idx)))
    }

    /// 删除本次运行的全部缓存文件。
    pub fn clear_cache(&self) {
        if let Some((d, t)) = &self.cache {
            clear_dng_cache(d, t, self.paths.len());
        }
    }

    pub fn cache_tag(&self) -> Option<(PathBuf, String)> {
        self.cache.clone()
    }

    pub(super) fn cache_write(&self, idx: i32, bayer: &[u16]) {
        use std::io::Write;
        let f = match self.cache_file(idx) {
            Some(f) => f,
            None => return,
        };
        if let Ok(m) = std::fs::metadata(&f) {
            if m.len() == bayer.len() as u64 * 2 {
                return;
            }
        }
        let part = f.with_extension("part");
        let ok = (|| -> std::io::Result<()> {
            let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
            let mut buf = Vec::with_capacity(1 << 16);
            for ch in bayer.chunks(1 << 15) {
                buf.clear();
                for v in ch {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                w.write_all(&buf)?;
            }
            w.flush()?;
            Ok(())
        })();
        if ok.is_ok() && std::fs::rename(&part, &f).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&f);
    }

    /// 从缓存读矩形 [ex0,ex1)×[ey0,ey1) (紧凑布局, 与区域解码输出一致); 不可用返回 None。
    pub(super) fn cache_region(&self, idx: i32, p: &dng::Probe, ex0: i32, ey0: i32, ex1: i32, ey1: i32) -> Option<Vec<u16>> {
        use std::io::{Read, Seek, SeekFrom};
        let path = self.cache_file(idx)?;
        let mut f = std::fs::File::open(&path).ok()?;
        let (w, h) = (p.width as u64, p.height as u64);
        if f.metadata().ok()?.len() != w * h * 2 || ex0 < 0 || ey0 < 0 || ex1 > p.width || ey1 > p.height || ex1 <= ex0 || ey1 <= ey0 {
            return None;
        }
        let (rw, rh) = ((ex1 - ex0) as usize, (ey1 - ey0) as usize);
        let mut out = vec![0u16; rw * rh];
        let mut bytes = vec![0u8; if ex0 == 0 && ex1 == p.width { rw * rh * 2 } else { rw * 2 }];
        if ex0 == 0 && ex1 == p.width {
            f.seek(SeekFrom::Start(ey0 as u64 * w * 2)).ok()?;
            f.read_exact(&mut bytes).ok()?;
            for (o, c) in out.iter_mut().zip(bytes.chunks_exact(2)) {
                *o = u16::from_le_bytes([c[0], c[1]]);
            }
        } else {
            for row in 0..rh {
                let off = ((ey0 as u64 + row as u64) * w + ex0 as u64) * 2;
                f.seek(SeekFrom::Start(off)).ok()?;
                f.read_exact(&mut bytes).ok()?;
                for (o, c) in out[row * rw..(row + 1) * rw].iter_mut().zip(bytes.chunks_exact(2)) {
                    *o = u16::from_le_bytes([c[0], c[1]]);
                }
            }
        }
        Some(out)
    }

    pub(super) fn probe(&self) -> &dng::Probe {
        &self.probes[self.cur as usize]
    }
}

impl LinearSource for DngSource {
    fn count(&self) -> i32 {
        self.paths.len() as i32
    }
    fn width(&self) -> i32 {
        self.probes[0].display_width
    }
    fn height(&self) -> i32 {
        self.probes[0].display_height
    }
    fn is_raw(&self, index: i32) -> bool {
        self.probes.get(index as usize).map(|p| p.supported).unwrap_or(false)
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        // A failed begin must invalidate the previous frame; otherwise a caller
        // that accidentally continues after the error could read stale pixels.
        self.cur = -1;
        self.bytes.clear();
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
        let path = self.paths.get(index as usize).ok_or_else(|| {
            format!("DNG 帧索引越界：{}（总帧数 {}）", index, self.paths.len())
        })?;
        self.cur = index;
        self.bytes = std::fs::read(path).map_err(|e| {
            format!("读取 DNG 第 {} 帧失败（{}）：{}", index + 1, path.display(), e)
        })?;
        let p = self.probe().clone();
        let mut bayer = dng::decode_bayer(&self.bytes, &p).map_err(|e| e.0)?;
        if self.cache.is_some() {
            self.cache_write(index, &bayer);
        }
        if let Some(d) = &self.defects {
            crate::calib::repair_defects(&mut bayer, d, p.width, 0, 0, p.width);
        }
        if self.hot_filter {
            dng::filter_hot_pixels(&mut bayer, &p);
        }
        if let Some(cfa) = &self.cfa {
            let mut plane = cfa.apply_region(&bayer, 0, 0, p.width, &p)?;
            // 有平场时平场已含暗角, 跳过增益图防双重校正
            if !cfa.has_flat() {
                dng::apply_gain_maps_f32(&mut plane, &p, 0, 0, p.width);
            }
            self.full_f32 = Some(plane);
            self.full_bayer = None;
        } else {
            dng::apply_gain_maps(&mut bayer, &p, 0, 0, p.width);
            self.full_bayer = Some(bayer);
        }
        self.region = None;
        self.region_f32 = None;
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        self.cur = -1;
        self.bytes.clear();
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
        if index < 0 || index as usize >= self.paths.len() {
            return Err(format!("DNG 分带帧索引越界：{}（总帧数 {}）", index, self.paths.len()));
        }
        self.cur = index;
        let p = self.probe().clone();
        let rect = dng::display_band_to_storage_rect(&p, y0, y1);
        let (sx0, sy0, sx1, sy1) = (rect[0], rect[1], rect[2], rect[3]);
        // 热像素过滤需矩形外 3px 上下文 (同色环半径 2 + 支撑邻居的环),
        // 与 Java ensureRawBand 同口径: 解码外扩矩形, 过滤只写内矩形。
        let (ex0, ey0) = ((sx0 - 3).max(0), (sy0 - 3).max(0));
        let (ex1, ey1) = ((sx1 + 3).min(p.width), (sy1 + 3).min(p.height));
        let mut bayer = match self.cache_region(index, &p, ex0, ey0, ex1, ey1) {
            Some(b) => {
                self.bytes = Vec::new();
                b
            }
            None => {
                let path = &self.paths[index as usize];
                self.bytes = std::fs::read(path).map_err(|e| {
                    format!("读取 DNG 第 {} 帧分带数据失败（{}）：{}", index + 1, path.display(), e)
                })?;
                dng::decode_bayer_region_compact(&self.bytes, &p, ex0, ey0, ex1, ey1)
                    .map_err(|e| e.0)?
            }
        };
        let stride = ex1 - ex0;
        if let Some(d) = &self.defects {
            crate::calib::repair_defects(&mut bayer, d, p.width, ex0, ey0, stride);
        }
        if self.hot_filter {
            dng::filter_hot_pixels_compact(&mut bayer, &p, ex0, ey0, stride, sx0, sy0, sx1, sy1);
        }
        if let Some(cfa) = &self.cfa {
            let mut plane = cfa.apply_region(&bayer, ex0, ey0, stride, &p)?;
            if !cfa.has_flat() {
                dng::apply_gain_maps_f32(&mut plane, &p, ex0, ey0, stride);
            }
            self.region_f32 = Some((plane, ex0, ey0, stride));
            self.region = None;
        } else {
            dng::apply_gain_maps(&mut bayer, &p, ex0, ey0, stride);
            self.region = Some((bayer, ex0, ey0, stride));
            self.region_f32 = None;
        }
        self.full_bayer = None;
        self.full_f32 = None;
        Ok(())
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        if self.cur < 0 || self.cur as usize >= self.probes.len() {
            return Err("DNG read_band 前未 begin_frame".into());
        }
        let p = self.probe().clone();
        checked_band_len(p.display_width, p.display_height, y0, y1, out_r, out_g, out_b, "DNG")?;
        if let Some(plane) = &self.full_f32 {
            dng::decode_band_to_planar_f32(plane, &p, y0, y1, out_r, out_g, out_b);
        } else if let Some((plane, ox, oy, stride)) = &self.region_f32 {
            dng::decode_band_to_planar_f32_region(plane, &p, *ox, *oy, *stride, y0, y1, out_r, out_g, out_b);
        } else if let Some(bayer) = &self.full_bayer {
            dng::decode_band_to_planar(bayer, &p, y0, y1, out_r, out_g, out_b);
        } else if let Some((bayer, ox, oy, stride)) = &self.region {
            dng::decode_band_to_planar_region(bayer, &p, *ox, *oy, *stride, y0, y1, out_r, out_g, out_b);
        } else {
            return Err("read_band 前未 begin".into());
        }
        Ok(())
    }
    fn end_frame(&mut self) {
        self.cur = -1;
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
        self.bytes.clear();
    }
    fn set_calib_detect(&mut self, detect: bool) {
        if let Some(cfa) = &self.cfa {
            cfa.set_detect_mode(detect);
        }
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        Some(Box::new(DngSource {
            paths: self.paths.clone(),
            probes: self.probes.clone(),
            hot_filter: self.hot_filter,
            varied_sizes: self.varied_sizes,
            defects: self.defects.clone(),
            cfa: self.cfa.clone(),
            cur: -1,
            bytes: Vec::new(),
            full_bayer: None,
            region: None,
            full_f32: None,
            region_f32: None,
            cache: self.cache.clone(),
        }))
    }
}

/// .f16 测试夹具帧源 (大端 fp16 交织 RGB, 显示方向, 值即线性 sRGB)。
pub struct F16Source {
    pub paths: Vec<PathBuf>,
    pub w: i32,
    pub h: i32,
    pub(super) cur: i32,
    pub(super) file: Option<std::fs::File>,
}

impl F16Source {
    pub fn new(paths: Vec<PathBuf>, w: i32, h: i32) -> F16Source {
        F16Source {
            paths,
            w,
            h,
            cur: -1,
            file: None,
        }
    }
}

impl LinearSource for F16Source {
    fn count(&self) -> i32 {
        self.paths.len() as i32
    }
    fn width(&self) -> i32 {
        self.w
    }
    fn height(&self) -> i32 {
        self.h
    }
    fn is_raw(&self, _index: i32) -> bool {
        false
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.cur = -1;
        self.file = None;
        let path = self.paths.get(index as usize).ok_or_else(|| {
            format!("F16 临时帧索引越界：{}（总帧数 {}）", index, self.paths.len())
        })?;
        validate_temp_frame_file(path, self.w, self.h, 6, "F16 临时帧", index)?;
        self.cur = index;
        self.file = Some(std::fs::File::open(path).map_err(|e| {
            format!("打开 F16 临时帧第 {} 帧失败（{}）：{}", index + 1, path.display(), e)
        })?);
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, _y0: i32, _y1: i32) -> LRes<()> {
        self.begin_frame(index)
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        use std::io::{Read, Seek, SeekFrom};
        checked_band_len(self.w, self.h, y0, y1, out_r, out_g, out_b, "F16")?;
        let path = self.paths.get(self.cur as usize).map(|p| p.display().to_string()).unwrap_or_else(|| "<unknown>".into());
        let f = self.file.as_mut().ok_or("未 begin")?;
        let rows = (y1 - y0) as usize;
        let n = rows * self.w as usize;
        let mut buf = vec![0u8; n * 6];
        f.seek(SeekFrom::Start((y0 as u64) * (self.w as u64) * 6))
            .map_err(|e| format!("定位 F16 临时帧失败（{}）：{}", path, e))?;
        f.read_exact(&mut buf).map_err(|e| format!("读取 F16 临时帧失败（{}）：{}", path, e))?;
        for j in 0..n {
            let o = j * 6;
            out_r[j] = crate::half::to_float(((buf[o] as u16) << 8) | buf[o + 1] as u16);
            out_g[j] = crate::half::to_float(((buf[o + 2] as u16) << 8) | buf[o + 3] as u16);
            out_b[j] = crate::half::to_float(((buf[o + 4] as u16) << 8) | buf[o + 5] as u16);
        }
        Ok(())
    }
    fn end_frame(&mut self) {
        self.cur = -1;
        self.file = None;
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        Some(Box::new(F16Source::new(self.paths.clone(), self.w, self.h)))
    }
}

/// 预览回退帧源: Java 壳写入的 packed ARGB (i32 LE) 临时文件, 读带时做 sRGB->线性。
pub struct ArgbLinSource {
    pub paths: Vec<PathBuf>,
    pub w: i32,
    pub h: i32,
    pub(super) cur: i32,
    pub(super) file: Option<std::fs::File>,
    pub(super) lut: [f32; 256],
}

pub fn srgb_to_linear_lut() -> [f32; 256] {
    let mut lut = [0f32; 256];
    for i in 0..256 {
        let v = i as f64 / 255.0;
        lut[i] = (if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }) as f32;
    }
    lut
}

impl ArgbLinSource {
    pub fn new(paths: Vec<PathBuf>, w: i32, h: i32) -> ArgbLinSource {
        ArgbLinSource {
            paths,
            w,
            h,
            cur: -1,
            file: None,
            lut: srgb_to_linear_lut(),
        }
    }
}

impl LinearSource for ArgbLinSource {
    fn count(&self) -> i32 {
        self.paths.len() as i32
    }
    fn width(&self) -> i32 {
        self.w
    }
    fn height(&self) -> i32 {
        self.h
    }
    fn is_raw(&self, _index: i32) -> bool {
        false
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.cur = -1;
        self.file = None;
        let path = self.paths.get(index as usize).ok_or_else(|| {
            format!("ARGB 预览帧索引越界：{}（总帧数 {}）", index, self.paths.len())
        })?;
        validate_temp_frame_file(path, self.w, self.h, 4, "ARGB 预览临时帧", index)?;
        self.cur = index;
        self.file = Some(std::fs::File::open(path).map_err(|e| {
            format!("打开 ARGB 预览临时帧第 {} 帧失败（{}）：{}", index + 1, path.display(), e)
        })?);
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, _y0: i32, _y1: i32) -> LRes<()> {
        self.begin_frame(index)
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        use std::io::{Read, Seek, SeekFrom};
        checked_band_len(self.w, self.h, y0, y1, out_r, out_g, out_b, "ARGB")?;
        let path = self.paths.get(self.cur as usize).map(|p| p.display().to_string()).unwrap_or_else(|| "<unknown>".into());
        let f = self.file.as_mut().ok_or("未 begin")?;
        let n = ((y1 - y0) * self.w) as usize;
        let mut buf = vec![0u8; n * 4];
        f.seek(SeekFrom::Start((y0 as u64) * (self.w as u64) * 4))
            .map_err(|e| format!("定位 ARGB 预览临时帧失败（{}）：{}", path, e))?;
        f.read_exact(&mut buf).map_err(|e| format!("读取 ARGB 预览临时帧失败（{}）：{}", path, e))?;
        for j in 0..n {
            let o = j * 4;
            let r = buf[o + 2] as usize;
            let g = buf[o + 1] as usize;
            let b = buf[o] as usize;
            out_r[j] = self.lut[r];
            out_g[j] = self.lut[g];
            out_b[j] = self.lut[b];
        }
        Ok(())
    }
    fn end_frame(&mut self) {
        self.cur = -1;
        self.file = None;
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        Some(Box::new(ArgbLinSource::new(self.paths.clone(), self.w, self.h)))
    }
}


/// Native FITS linear frame source. Each worker owns an independent seekable
/// stream; only the requested row band is decoded into memory.
pub struct FitsLinSource {
    pub paths: Vec<PathBuf>,
    pub w: i32,
    pub h: i32,
    current: i32,
    stream: Option<crate::fits::FitsStream>,
    /// 物理值 -> 引擎线性域 (白=1.0) 的整组统一系数, 由第一帧确定。
    scale: f32,
    /// 首帧格式描述 (diag/summary 明示输入格式/位深)。
    pub describe: String,
}

impl FitsLinSource {
    pub fn new(paths: Vec<PathBuf>) -> LRes<Self> {
        if paths.is_empty() { return Err("FITS 帧源为空".into()); }
        let mut probe = crate::fits::FitsStream::open(&paths[0])?;
        let describe = probe.describe();
        let scale = probe.engine_scale()?;
        let w = i32::try_from(probe.width).map_err(|_| "FITS 宽度超出引擎范围")?;
        let h = i32::try_from(probe.height).map_err(|_| "FITS 高度超出引擎范围")?;
        for path in paths.iter().skip(1) {
            let p = crate::fits::FitsStream::open(path)?;
            if p.width != w as usize || p.height != h as usize {
                return Err(format!("FITS 帧尺寸不一致：{}，预期 {}×{}，实际 {}×{}", path.display(), w, h, p.width, p.height));
            }
        }
        Ok(Self { paths, w, h, current: -1, stream: None, scale, describe })
    }
}

impl FitsLinSource {
    fn read_band_inner(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32], mask: &mut [u8]) -> LRes<()> {
        let n = (self.w as usize) * ((y1-y0) as usize);
        let stream = self.stream.as_mut().ok_or("FITS read_band 前未 begin_frame")?;
        if stream.bayer.is_none() {
            stream.read_band_planes(y0 as usize, y1 as usize, &mut r[..n], &mut g[..n], &mut b[..n], &mut mask[..n])?;
            self.apply_scale(&mut r[..n], &mut g[..n], &mut b[..n]);
            return Ok(());
        }
        // Bayer CFA: 读带上下各 1 行 halo 的单通道值, 双线性去马赛克
        // (与 dng::decode_band_to_planar_x 同插值式, 无色彩矩阵:
        // FITS 无相机矩阵信息, 通道即传感器 RGB)。无效像素 (BLANK/
        // 非有限) 的邻域插值会带 NaN, 整像素标无效, 不静默填补。
        let cfa = stream.bayer.unwrap();
        let bottom_up = stream.row_order == "BOTTOM-UP";
        let (w, h) = (self.w as usize, self.h as usize);
        let hy0 = (y0 as usize).saturating_sub(1);
        let hy1 = ((y1 as usize) + 1).min(h);
        let hn = w * (hy1 - hy0);
        let (mut hr, mut hg, mut hb, mut hm) =
            (vec![0f32; hn], vec![0f32; hn], vec![0f32; hn], vec![0u8; hn]);
        stream.read_band_planes(hy0, hy1, &mut hr, &mut hg, &mut hb, &mut hm)?;
        let tap = |x: i32, y: i32| -> f32 {
            let cx = x.clamp(0, w as i32 - 1) as usize;
            let cy = y.clamp(hy0 as i32, hy1 as i32 - 1) as usize;
            hr[(cy - hy0) * w + cx]
        };
        for dy in y0..y1 {
            // 存储行号: BOTTOM-UP 时显示行 dy 对应存储行 h-1-dy,
            // Bayer 相位按存储坐标取。
            let sy = if bottom_up { h as i32 - 1 - dy } else { dy };
            for dx in 0..self.w {
                let ch = cfa[(sy & 1) as usize][(dx & 1) as usize];
                let c = tap(dx, dy);
                let (up, dn, lf, rt) = (tap(dx, dy - 1), tap(dx, dy + 1), tap(dx - 1, dy), tap(dx + 1, dy));
                let (ul, ur, dl, dr) = (tap(dx - 1, dy - 1), tap(dx + 1, dy - 1), tap(dx - 1, dy + 1), tap(dx + 1, dy + 1));
                let (mut rr, mut gg, mut bb);
                if ch == 0 {
                    rr = c; gg = (up + dn + lf + rt) * 0.25; bb = (ul + ur + dl + dr) * 0.25;
                } else if ch == 2 {
                    bb = c; gg = (up + dn + lf + rt) * 0.25; rr = (ul + ur + dl + dr) * 0.25;
                } else {
                    gg = c;
                    let h_ch = cfa[(sy & 1) as usize][((dx & 1) ^ 1) as usize];
                    if h_ch == 0 { rr = (lf + rt) * 0.5; bb = (up + dn) * 0.5; }
                    else { bb = (lf + rt) * 0.5; rr = (up + dn) * 0.5; }
                }
                let idx = ((dy - y0) * self.w + dx) as usize;
                if rr.is_finite() && gg.is_finite() && bb.is_finite() {
                    mask[idx] = 1;
                    r[idx] = rr * self.scale; g[idx] = gg * self.scale; b[idx] = bb * self.scale;
                } else {
                    mask[idx] = 0;
                    r[idx] = f32::NAN; g[idx] = f32::NAN; b[idx] = f32::NAN;
                }
                let _ = (&mut rr, &mut gg, &mut bb);
            }
        }
        Ok(())
    }
    fn apply_scale(&self, r: &mut [f32], g: &mut [f32], b: &mut [f32]) {
        if self.scale == 1.0 { return; }
        for p in [r, g, b] { for v in p.iter_mut() { *v *= self.scale; } }
    }
}

impl LinearSource for FitsLinSource {
    fn count(&self) -> i32 { self.paths.len() as i32 }
    fn width(&self) -> i32 { self.w }
    fn height(&self) -> i32 { self.h }
    fn is_raw(&self, _index: i32) -> bool { false }
    fn is_linear_data(&self, _index: i32) -> bool { true }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        let path = self.paths.get(index as usize).ok_or_else(|| format!("FITS 帧索引越界：{}", index))?;
        self.stream = Some(crate::fits::FitsStream::open(path)?);
        self.current = index;
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        if self.w <= 0 || self.h <= 0 || y0 < 0 || y1 <= y0 || y1 > self.h {
            return Err("FITS 分带范围无效".into());
        }
        self.begin_frame(index)
    }
    fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
        checked_band_len(self.w, self.h, y0, y1, r, g, b, "FITS")?;
        let n = (self.w as usize) * ((y1-y0) as usize);
        let mut mask = vec![0u8; n];
        self.read_band_inner(y0, y1, r, g, b, &mut mask)
    }
    fn read_band_with_mask(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32], valid: &mut [u8]) -> LRes<()> {
        checked_band_len(self.w, self.h, y0, y1, r, g, b, "FITS")?;
        let n = (self.w as usize) * ((y1-y0) as usize);
        if valid.len() < n { return Err("FITS 有效性掩码缓冲区不足".into()); }
        // SAFETY of split: valid 与 r/g/b 为不同缓冲, 借用检查需先切分
        let valid = &mut valid[..n];
        self.read_band_inner(y0, y1, r, g, b, valid)
    }
    fn end_frame(&mut self) { self.current = -1; self.stream = None; }
    fn fork(&self) -> Option<Box<dyn LinearSource>> { FitsLinSource::new(self.paths.clone()).ok().map(|s| Box::new(s) as Box<dyn LinearSource>) }
}


/// TIFF 线性/已成像帧源: 整组使用 (与 FITS 同理, 位深/色域口径
/// 与 RAW/JPG 混组无物理意义)。口径自动判定/手动覆盖见 tiff.rs
/// (Siril 线性 TIFF16 挂 sRGB ICC, 靠 Software 标签区分); 线性
/// 走调性通路, 已成像 sRGB 在解码层 EOTF 线性化、按已成像帧
/// 输出 (is_linear_data=false), 保留 16 位精度。
pub struct TiffLinSource {
    pub paths: Vec<PathBuf>,
    pub w: i32,
    pub h: i32,
    current: i32,
    stream: Option<crate::tiff::TiffStream>,
    pub linear: bool,
    pub describe: String,
    /// 口径请求 (auto/linear/srgb), fork/begin_frame 沿用, 防覆盖丢失。
    pub domain: crate::tiff::TiffDomain,
}

impl TiffLinSource {
    pub fn new(paths: Vec<PathBuf>) -> LRes<Self> {
        Self::new_with_domain(paths, crate::tiff::TiffDomain::Auto)
    }

    pub fn new_with_domain(paths: Vec<PathBuf>, domain: crate::tiff::TiffDomain) -> LRes<Self> {
        if paths.is_empty() { return Err("TIFF 帧源为空".into()); }
        let probe = crate::tiff::TiffStream::open_with_domain(&paths[0], domain)?;
        let (w, h, linear, describe) = (
            i32::try_from(probe.width).map_err(|_| "TIFF 宽度超出引擎范围")?,
            i32::try_from(probe.height).map_err(|_| "TIFF 高度超出引擎范围")?,
            probe.linear,
            probe.describe(),
        );
        for path in paths.iter().skip(1) {
            let p = crate::tiff::TiffStream::open_with_domain(path, domain)?;
            if p.width != w as usize || p.height != h as usize {
                return Err(format!("TIFF 帧尺寸不一致：{}，预期 {}×{}，实际 {}×{}", path.display(), w, h, p.width, p.height));
            }
            if p.linear != linear {
                return Err(format!("TIFF 帧组线性/已成像口径不一致：{}（{}），请分组处理", path.display(), p.describe()));
            }
        }
        Ok(Self { paths, w, h, current: -1, stream: None, linear, describe, domain })
    }
}

impl LinearSource for TiffLinSource {
    fn count(&self) -> i32 { self.paths.len() as i32 }
    fn width(&self) -> i32 { self.w }
    fn height(&self) -> i32 { self.h }
    fn is_raw(&self, _index: i32) -> bool { false }
    fn is_linear_data(&self, _index: i32) -> bool { self.linear }
    fn source_label(&self, _index: i32) -> &'static str { "TIFF" }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        let path = self.paths.get(index as usize).ok_or_else(|| format!("TIFF 帧索引越界：{}", index))?;
        self.stream = Some(crate::tiff::TiffStream::open_with_domain(path, self.domain)?);
        self.current = index;
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        if self.w <= 0 || self.h <= 0 || y0 < 0 || y1 <= y0 || y1 > self.h {
            return Err("TIFF 分带范围无效".into());
        }
        self.begin_frame(index)
    }
    fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
        checked_band_len(self.w, self.h, y0, y1, r, g, b, "TIFF")?;
        let n = (self.w as usize) * ((y1-y0) as usize);
        let mut mask = vec![0u8; n];
        self.stream.as_mut().ok_or("TIFF read_band 前未 begin_frame")?
            .read_band_planes(y0 as usize, y1 as usize, &mut r[..n], &mut g[..n], &mut b[..n], &mut mask)
    }
    fn read_band_with_mask(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32], valid: &mut [u8]) -> LRes<()> {
        checked_band_len(self.w, self.h, y0, y1, r, g, b, "TIFF")?;
        let n = (self.w as usize) * ((y1-y0) as usize);
        if valid.len() < n { return Err("TIFF 有效性掩码缓冲区不足".into()); }
        self.stream.as_mut().ok_or("TIFF read_band 前未 begin_frame")?
            .read_band_planes(y0 as usize, y1 as usize, &mut r[..n], &mut g[..n], &mut b[..n], &mut valid[..n])
    }
    fn end_frame(&mut self) { self.current = -1; self.stream = None; }
    fn fork(&self) -> Option<Box<dyn LinearSource>> { TiffLinSource::new_with_domain(self.paths.clone(), self.domain).ok().map(|s| Box::new(s) as Box<dyn LinearSource>) }
}

/// 混合帧源 (第二梯队 6/7): 每帧独立选择 DNG / 相机 RAW / ARGB
/// (JPG/PNG 已成像帧经壳解码为 packed ARGB) 回退, 统一进同一线性
/// 管线。画布 = 任务 width/height (壳取组内最大 RAW 显示尺寸);
/// 与画布同尺寸且方向一致的帧直通 (逐字节同旧口径), 其余帧整帧
/// 解码后归一到画布: 按 EXIF 方向差顺时针旋转 90/180/270°
/// (横竖混组/倒置帧; 旋转后尺寸与画布全等时逐像素精确旋转,
/// 不经双线性), 尺寸仍不同时再在线性域双线性缩放。方向未知且
/// 宽高比互为转置时默认顺时针 90° 并在摘要标注假定, 转错的帧
/// 会被对齐/质量门控跳过, 不会静默叠错。镜像方向 (EXIF
/// 2/4/5/7) 与画布镜像性不一致时旋转无法对齐, 明确报错。
/// 画布缺省取组内多数帧的显示尺寸 (首帧横幅、其余竖幅时画布
/// 为竖幅, 只旋转少数帧), 画布方向取画布尺寸帧的多数 EXIF。
/// 质量门控: 宽高比与画布 (含转置) 相差 >2%、或缩放倍率超出
/// [1/4, 4] 的帧明确报错并指明帧序, 不静默非等比拉伸。
/// 色域口径: DNG/相机 RAW 为传感器线性经相机矩阵到线性 sRGB;
/// ARGB 帧是已成像 sRGB (白平衡/色调曲线/锐化已烘焙、色域已裁到
/// sRGB、8 位量化), 读带时做 sRGB EOTF 线性化, 无法恢复 RAW 的
/// 线性高光与广色域 —— 曝光/背景归一在 job 层对混合组默认开启。
pub struct MixedSource {
    pub frames: Vec<FrameKind>,
    pub w: i32,
    pub h: i32,
    pub(super) dng: Option<DngSource>,
    #[cfg(feature = "camraw")]
    pub(super) raw: Option<crate::camraw::CameraRawSource>,
    pub(super) argb: Option<ArgbLinSource>,
    pub(super) cur_kind: i32, // 0=dng 1=argb 2=raw
    pub(super) cur_local: i32,
    /// 需归一帧的整帧线性平面共享缓存 (原生显示尺寸, 跨 fork
    /// 共享): 累积分块/分带每块都遍历全部帧, 无缓存时旋转帧每块
    /// 整帧重解码+去马赛克 (30MP 帧数十次), 慢一个量级。总字节
    /// 上限见 scaled_cache_cap_bytes, 超限帧回退逐带解码不缓存。
    scaled_cache: std::sync::Arc<std::sync::Mutex<ScaledCache>>,
    cur_scaled: Option<std::sync::Arc<ScaledFrame>>,
    /// 画布参考 EXIF 方向 (首个已知方向帧), 转置旋转方向判定用。
    canvas_orientation: i32,
}

#[derive(Default)]
struct ScaledCache {
    slots: Vec<Option<std::sync::Arc<ScaledFrame>>>,
    bytes: usize,
}

fn scaled_cache_cap_bytes() -> usize {
    std::env::var("SF_ROTATE_CACHE_MB").ok()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|mb| mb.saturating_mul(1024 * 1024))
        .unwrap_or(768 * 1024 * 1024)
}

struct ScaledFrame {
    planes: [Vec<f32>; 3],
    w: i32,
    h: i32,
    /// 原生 -> 画布的顺时针旋转角: 0/90/180/270。
    rotate_deg: i32,
}

#[derive(Clone)]
pub enum FrameKind {
    Dng(PathBuf),
    #[cfg(feature = "camraw")]
    Raw(PathBuf),
    /// packed ARGB 临时文件 + 原生显示尺寸 (None=与画布同尺寸)
    /// + 原 EXIF Orientation (0=未知)。
    Argb(PathBuf, Option<(i32, i32)>, i32),
}

impl FrameKind {
    pub fn label(&self) -> &'static str {
        match self {
            FrameKind::Dng(_) => "DNG",
            #[cfg(feature = "camraw")]
            FrameKind::Raw(_) => "相机RAW",
            FrameKind::Argb(_, _, _) => "JPG/PNG",
        }
    }
    fn kind_id(&self) -> i32 {
        match self {
            FrameKind::Dng(_) => 0,
            FrameKind::Argb(_, _, _) => 1,
            #[cfg(feature = "camraw")]
            FrameKind::Raw(_) => 2,
        }
    }
}

/// EXIF Orientation 显示变换的旋转分量 (顺时针角度): 显示变换
/// 可写为 R_angle (非镜像 1/3/6/8) 或 R_angle∘FlipH (镜像
/// 2/4/5/7)。两帧镜像性相同时相对变换恰为顺时针旋转
/// (canvas_angle - frame_angle) mod 360; 镜像性不同时相对变换
/// 含反射, 任何旋转都对不齐。
pub fn orientation_angle_deg(ori: i32) -> Option<i32> {
    match ori {
        1 | 2 => Some(0),
        3 | 4 => Some(180),
        6 | 7 => Some(90),
        8 | 5 => Some(270),
        _ => None,
    }
}

pub fn orientation_mirrored(ori: i32) -> Option<bool> {
    match ori {
        1 | 3 | 6 | 8 => Some(false),
        2 | 4 | 5 | 7 => Some(true),
        _ => None,
    }
}

/// 帧归一到画布方向所需的顺时针旋转角; 任一方向未知返回 None
/// (调用方按尺寸推断), 镜像性不一致返回 Err 说明。
pub fn rotation_correction_deg(frame_ori: i32, canvas_ori: i32) -> Result<Option<i32>, String> {
    let (Some(fa), Some(ca)) = (orientation_angle_deg(frame_ori), orientation_angle_deg(canvas_ori))
    else {
        return Ok(None);
    };
    if orientation_mirrored(frame_ori) != orientation_mirrored(canvas_ori) {
        return Err(format!(
            "EXIF 方向 {} 与画布方向 {} 镜像性不一致 (一为镜像拍摄), 旋转无法对齐; 请将镜像帧分组处理或先翻正",
            frame_ori, canvas_ori
        ));
    }
    Ok(Some((ca - fa).rem_euclid(360)))
}

/// 组内多数显示尺寸 (画布选择): 张数最多者; 并列取像素数大者,
/// 再并列取最早出现者。首帧横幅、其余竖幅时选竖幅。
pub fn majority_dims(dims: &[(i32, i32)]) -> Option<(i32, i32)> {
    let mut best: Option<((i32, i32), usize, i64)> = None;
    for (i, &d) in dims.iter().enumerate() {
        if d.0 <= 0 || d.1 <= 0 {
            continue;
        }
        if dims[..i].contains(&d) {
            continue;
        }
        let count = dims.iter().filter(|&&x| x == d).count();
        let px = d.0 as i64 * d.1 as i64;
        let better = match best {
            None => true,
            Some((_, bc, bpx)) => count > bc || (count == bc && px > bpx),
        };
        if better {
            best = Some((d, count, px));
        }
    }
    best.map(|(d, _, _)| d)
}

/// 多数 EXIF 方向 (并列取最早出现); 全未知返回 0。
fn majority_orientation(oris: &[i32]) -> i32 {
    let mut best = (0i32, 0usize);
    for (i, &o) in oris.iter().enumerate() {
        if orientation_angle_deg(o).is_none() || oris[..i].contains(&o) {
            continue;
        }
        let count = oris.iter().filter(|&&x| x == o).count();
        if count > best.1 {
            best = (o, count);
        }
    }
    best.0
}

impl MixedSource {
    pub fn new(frames: Vec<FrameKind>, hot_filter: bool) -> LRes<MixedSource> {
        if frames.is_empty() {
            return Err("混合帧源为空：至少需要一张输入照片".into());
        }
        let dng_paths: Vec<PathBuf> = frames.iter().filter_map(|f| match f {
            FrameKind::Dng(p) => Some(p.clone()),
            _ => None,
        }).collect();
        #[cfg(feature = "camraw")]
        let raw_paths: Vec<PathBuf> = frames.iter().filter_map(|f| match f {
            FrameKind::Raw(p) => Some(p.clone()),
            _ => None,
        }).collect();
        let argb_paths: Vec<PathBuf> = frames.iter().filter_map(|f| match f {
            FrameKind::Argb(p, _, _) => Some(p.clone()),
            _ => None,
        }).collect();
        let dng = if dng_paths.is_empty() { None } else {
            Some(DngSource::new_varied(dng_paths, hot_filter)?)
        };
        #[cfg(feature = "camraw")]
        let raw = if raw_paths.is_empty() { None } else {
            Some(crate::camraw::CameraRawSource::new_varied(raw_paths, hot_filter)?)
        };
        let argb = if argb_paths.is_empty() { None } else {
            Some(ArgbLinSource::new(argb_paths, 0, 0))
        };
        let mut src = MixedSource {
            frames, w: 0, h: 0, dng,
            #[cfg(feature = "camraw")]
            raw,
            argb, cur_kind: -1, cur_local: -1,
            scaled_cache: std::sync::Arc::new(std::sync::Mutex::new(ScaledCache::default())),
            cur_scaled: None,
            canvas_orientation: 0,
        };
        // 不支持的 DNG 帧明确报错 (旧口径会拖到解码才失败且原因含糊)
        if let Some(d) = &src.dng {
            for (i, p) in d.probes.iter().enumerate() {
                if !p.supported {
                    return Err(format!(
                        "混合帧组中第 {} 张 DNG 不受支持 ({})；请先转 JPG/TIFF 或移出该帧",
                        i + 1, p.reason.clone().unwrap_or_default()
                    ));
                }
            }
        }
        // 画布缺省: 组内多数帧显示尺寸 (横竖混组只旋转少数帧,
        // 首帧横幅不再把整组旋成横幅); job 层可显式 set_canvas。
        let dims: Vec<(i32, i32)> = (0..src.frames.len() as i32)
            .filter_map(|i| src.native_dims(i))
            .collect();
        if let Some((w, h)) = majority_dims(&dims) {
            src.w = w;
            src.h = h;
        }
        src.canvas_orientation = src.pick_canvas_orientation();
        if src.w > 0 && src.h > 0 {
            src.validate_canvas()?;
        }
        Ok(src)
    }

    pub fn dng_mut(&mut self) -> Option<&mut DngSource> {
        self.dng.as_mut()
    }
    #[cfg(feature = "camraw")]
    pub fn raw_mut(&mut self) -> Option<&mut crate::camraw::CameraRawSource> {
        self.raw.as_mut()
    }
    /// 坏点表同时挂到 DNG 与相机 RAW 子源 (ARGB 已成像帧不修补)。
    pub fn set_defects(&mut self, defects: Option<std::sync::Arc<Vec<u32>>>) {
        if let Some(d) = &mut self.dng { d.defects = defects.clone(); }
        #[cfg(feature = "camraw")]
        if let Some(r) = &mut self.raw { r.defects = defects; }
    }

    /// CFA 校准挂到 DNG 与相机 RAW 子源 (ARGB 已成像帧无拜耳域,
    /// 不校准; job 层摘要明示跳过张数)。坏点表一并挂上。
    pub fn set_cfa(
        &mut self,
        cfa: Option<std::sync::Arc<crate::calib::CfaCalib>>,
        defects: Option<std::sync::Arc<Vec<u32>>>,
    ) {
        if let Some(d) = &mut self.dng {
            d.cfa = cfa.clone();
            d.defects = defects.clone();
        }
        #[cfg(feature = "camraw")]
        if let Some(r) = &mut self.raw {
            r.cfa = cfa;
            r.defects = defects;
        }
    }

    fn local_index(&self, index: i32) -> (i32, i32) {
        let want = self.frames[index as usize].kind_id();
        let mut c = 0i32;
        for (i, f) in self.frames.iter().enumerate() {
            if f.kind_id() == want {
                if i as i32 == index { return (want, c); }
                c += 1;
            }
        }
        (want, 0)
    }

    /// 第 index 帧原生显示尺寸; ARGB 未声明尺寸时返回画布尺寸。
    pub fn native_dims(&self, index: i32) -> Option<(i32, i32)> {
        let frame = self.frames.get(index as usize)?;
        let (_, local) = self.local_index(index);
        match frame {
            FrameKind::Dng(_) => self.dng.as_ref()
                .and_then(|d| d.probes.get(local as usize))
                .map(|p| (p.display_width, p.display_height)),
            #[cfg(feature = "camraw")]
            FrameKind::Raw(_) => self.raw.as_ref()
                .and_then(|r| r.probes.get(local as usize))
                .map(|p| (p.display_width, p.display_height)),
            FrameKind::Argb(_, dims, _) => match dims {
                Some(d) => Some(*d),
                None if self.w > 0 => Some((self.w, self.h)),
                None => None,
            },
        }
    }

    pub fn frame_orientation(&self, index: i32) -> i32 {
        let Some(frame) = self.frames.get(index as usize) else { return 0 };
        let (_, local) = self.local_index(index);
        match frame {
            FrameKind::Dng(_) => self.dng.as_ref()
                .and_then(|d| d.probes.get(local as usize))
                .map(|p| p.orientation).unwrap_or(0),
            #[cfg(feature = "camraw")]
            FrameKind::Raw(_) => self.raw.as_ref()
                .and_then(|r| r.probes.get(local as usize))
                .map(|p| p.orientation).unwrap_or(0),
            FrameKind::Argb(_, _, ori) => *ori,
        }
    }

    /// 画布方向: 画布尺寸帧的多数 EXIF; 无已知时退到全组多数。
    fn pick_canvas_orientation(&self) -> i32 {
        let on_canvas: Vec<i32> = (0..self.frames.len() as i32)
            .filter(|&i| self.native_dims(i) == Some((self.w, self.h)))
            .map(|i| self.frame_orientation(i))
            .collect();
        let picked = majority_orientation(&on_canvas);
        if picked != 0 {
            return picked;
        }
        // 无画布尺寸帧带已知方向 (如壳把画布设成转置): 按宽高比
        // 关系推画布方向。同宽高比帧的方向即画布方向; 只有转置
        // 帧时画布相当于把帧顺时针转 90° (方向角 +90, 与方向
        // 未知时假定顺时针 90° 同口径)。不能直接拿全组多数方向,
        // 那会让转置画布上的帧算出 0° 再因宽高比报错。
        let canvas_aspect = self.w as f64 / self.h as f64;
        let mut direct: Vec<i32> = Vec::new();
        let mut transposed: Vec<i32> = Vec::new();
        for i in 0..self.frames.len() as i32 {
            let Some((nw, nh)) = self.native_dims(i) else { continue };
            if nw <= 0 || nh <= 0 {
                continue;
            }
            let aspect = nw as f64 / nh as f64;
            if (aspect - canvas_aspect).abs() / canvas_aspect <= 0.02 {
                direct.push(self.frame_orientation(i));
            } else if (1.0 / aspect - canvas_aspect).abs() / canvas_aspect <= 0.02 {
                transposed.push(self.frame_orientation(i));
            }
        }
        let picked = majority_orientation(&direct);
        if picked != 0 {
            return picked;
        }
        let base = majority_orientation(&transposed);
        if base == 0 {
            return 0;
        }
        let angle = (orientation_angle_deg(base).unwrap() + 90) % 360;
        match (angle, orientation_mirrored(base).unwrap()) {
            (0, false) => 1,
            (90, false) => 6,
            (180, false) => 3,
            (270, false) => 8,
            (0, true) => 2,
            (90, true) => 7,
            (180, true) => 4,
            _ => 5,
        }
    }

    pub fn canvas_orientation(&self) -> i32 {
        self.canvas_orientation
    }

    /// 逐帧顺时针旋转角 (0/90/180/270), summary/diag 记录用。
    pub fn frame_rotations(&self) -> Vec<i32> {
        (0..self.frames.len() as i32)
            .map(|i| self.normalize_plan(i).map(|(deg, _, _)| deg).unwrap_or(0))
            .collect()
    }

    /// 该帧归一方式: (顺时针旋转角, 缩放倍率, 旋转角是否为
    /// 方向未知时的假定)。
    fn normalize_plan(&self, index: i32) -> LRes<(i32, f64, bool)> {
        let (nw, nh) = self.native_dims(index)
            .ok_or_else(|| format!("混合帧组第 {} 帧尺寸未知", index + 1))?;
        if nw <= 0 || nh <= 0 {
            return Err(format!("混合帧组第 {} 帧尺寸无效：{}×{}", index + 1, nw, nh));
        }
        let (cw, ch) = (self.w as f64, self.h as f64);
        let aspect = nw as f64 / nh as f64;
        let canvas_aspect = cw / ch;
        let label = self.frames[index as usize].label();
        let frame_ori = self.frame_orientation(index);
        // EXIF 方向差已知时旋转角由方向唯一确定 (含同尺寸 180°
        // 倒置与方形 90°); 旋转后宽高比仍与画布不符说明方向
        // 元数据与尺寸矛盾或裁切不同, 明确报错不静默拉伸。
        let corr = rotation_correction_deg(frame_ori, self.canvas_orientation)
            .map_err(|e| format!("混合帧组第 {} 帧 ({}): {}", index + 1, label, e))?;
        if let Some(deg) = corr {
            let rotated_aspect = if deg % 180 == 90 { 1.0 / aspect } else { aspect };
            let err = (rotated_aspect - canvas_aspect).abs() / canvas_aspect;
            if err > 0.02 {
                return Err(format!(
                    "混合帧组第 {} 帧 ({}) 尺寸 {}×{} (EXIF {}) 旋转 {}° 后宽高比与画布 {}×{} (EXIF {}) 仍相差 {:.1}%；请确认裁切与方向一致, 或分组处理",
                    index + 1, label, nw, nh, frame_ori, deg, self.w, self.h,
                    self.canvas_orientation, err * 100.0
                ));
            }
            let scale = if deg % 180 == 90 { cw / nh as f64 } else { cw / nw as f64 };
            if !(0.25..=4.0).contains(&scale) {
                return Err(format!(
                    "混合帧组第 {} 帧 ({}) 尺寸 {}×{} 与画布 {}×{} 相差过大 (缩放 {:.2}×, 允许 0.25–4×)；请分组处理",
                    index + 1, label, nw, nh, self.w, self.h, scale
                ));
            }
            return Ok((deg, scale, false));
        }
        // 方向未知: 按尺寸推断。直通同宽高比不旋转; 互为转置
        // 假定顺时针 90° (摘要标注假定, 转错由对齐门控跳过)。
        let direct_err = (aspect - canvas_aspect).abs() / canvas_aspect;
        let transposed_err = (1.0 / aspect - canvas_aspect).abs() / canvas_aspect;
        if direct_err <= 0.02 {
            let scale = cw / nw as f64;
            if !(0.25..=4.0).contains(&scale) {
                return Err(format!(
                    "混合帧组第 {} 帧 ({}) 尺寸 {}×{} 与画布 {}×{} 相差过大 (缩放 {:.2}×, 允许 0.25–4×)；请分组处理",
                    index + 1, label, nw, nh, self.w, self.h, scale
                ));
            }
            Ok((0, scale, false))
        } else if transposed_err <= 0.02 {
            let scale = cw / nh as f64;
            if !(0.25..=4.0).contains(&scale) {
                return Err(format!(
                    "混合帧组第 {} 帧 ({}) 尺寸 {}×{} 与画布 {}×{} 相差过大 (缩放 {:.2}×, 允许 0.25–4×)；请分组处理",
                    index + 1, label, nw, nh, self.w, self.h, scale
                ));
            }
            Ok((90, scale, true))
        } else {
            Err(format!(
                "混合帧组第 {} 帧 ({}) 宽高比 {}×{} 与画布 {}×{} 不一致 (含竖/横转置仍相差 {:.1}%)；请确认裁切与方向一致, 或分组处理",
                index + 1, label, nw, nh, self.w, self.h,
                direct_err.min(transposed_err) * 100.0
            ))
        }
    }

    fn validate_canvas(&self) -> LRes<()> {
        for i in 0..self.frames.len() as i32 {
            // 未声明尺寸的 argb 帧 (旧壳 plain 路径) 无法预检, 跳过
            // 预检、读时再报错; 其余帧在此明确校验方向/宽高比。
            if self.native_dims(i).is_none() {
                continue;
            }
            self.normalize_plan(i)?;
        }
        Ok(())
    }

    /// 需归一 (缩放/旋转) 的帧清单, 供摘要如实标注。
    pub fn normalized_frames(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..self.frames.len() as i32 {
            if let (Some((nw, nh)), Ok((deg, scale, assumed))) =
                (self.native_dims(i), self.normalize_plan(i))
            {
                if deg != 0 || (nw, nh) != (self.w, self.h) {
                    out.push(format!(
                        "第{}帧 {} {}×{}→{}×{} ({:.2}×{}{})",
                        i + 1, self.frames[i as usize].label(), nw, nh, self.w, self.h, scale,
                        if deg != 0 {
                            format!(", 顺时针旋转{}°{}", deg,
                                if deg == 270 { "（逆时针90°）" } else { "" })
                        } else { String::new() },
                        if assumed { ", 方向未知假定" } else { "" }
                    ));
                }
            }
        }
        out
    }

    pub fn set_canvas(&mut self, width: i32, height: i32) -> LRes<()> {
        if width <= 0 || height <= 0 {
            return Err(format!("混合帧源画布尺寸无效：{}×{}", width, height));
        }
        self.w = width;
        self.h = height;
        // 画布方向随画布尺寸重选 (壳给的画布可能与缺省多数不同),
        // 否则方向差会按旧画布算错 90°。
        self.canvas_orientation = self.pick_canvas_orientation();
        self.validate_canvas()
    }

    /// 指定画布尺寸与参考 EXIF 方向 (校准帧以首帧方向为参考,
    /// 主帧再整体变换到亮场方向, 不能用多数方向)。
    pub fn set_canvas_with_orientation(
        &mut self,
        width: i32,
        height: i32,
        orientation: i32,
    ) -> LRes<()> {
        if width <= 0 || height <= 0 {
            return Err(format!("混合帧源画布尺寸无效：{}×{}", width, height));
        }
        self.w = width;
        self.h = height;
        self.canvas_orientation = orientation;
        self.validate_canvas()
    }

    fn end_subs(&mut self) {
        if let Some(d) = &mut self.dng { d.end_frame(); }
        #[cfg(feature = "camraw")]
        if let Some(r) = &mut self.raw { r.end_frame(); }
        if let Some(a) = &mut self.argb { a.end_frame(); }
        // 共享平面缓存跨帧保留 (上限内), 不在此清。
    }

    fn begin_sub(&mut self, kind: i32, local: i32, index: i32, band: Option<(i32, i32)>) -> LRes<()> {
        match kind {
            0 => {
                let d = self.dng.as_mut().ok_or("混合帧源 DNG 解码器不可用")?;
                match band {
                    Some((y0, y1)) => d.begin_band_frame(local, y0, y1),
                    None => d.begin_frame(local),
                }
            }
            #[cfg(feature = "camraw")]
            2 => {
                let r = self.raw.as_mut().ok_or("混合帧源相机 RAW 解码器不可用")?;
                match band {
                    Some((y0, y1)) => r.begin_band_frame(local, y0, y1),
                    None => r.begin_frame(local),
                }
            }
            _ => {
                let (nw, nh) = self.native_dims(index).unwrap_or((self.w, self.h));
                let a = self.argb.as_mut().ok_or("混合帧源 ARGB 解码器不可用")?;
                a.w = nw;
                a.h = nh;
                a.begin_frame(local)
            }
        }
    }

    fn begin_inner(&mut self, index: i32, band: Option<(i32, i32)>) -> LRes<()> {
        self.cur_kind = -1;
        self.cur_local = -1;
        self.end_subs();
        if index < 0 || index as usize >= self.frames.len() {
            return Err(format!("混合帧索引越界：{}（总帧数 {}）", index, self.frames.len()));
        }
        if self.w <= 0 || self.h <= 0 {
            return Err("混合帧组画布尺寸未确定 (首帧为未声明尺寸的预览图且任务未提供 width/height)".into());
        }
        let (kind, local) = self.local_index(index);
        let (nw, nh) = self.native_dims(index).unwrap_or((self.w, self.h));
        let (deg, _, _) = self.normalize_plan(index)?;
        self.cur_kind = kind;
        self.cur_local = local;
        if deg == 0 && nw == self.w && nh == self.h {
            // 直通: 与旧 MixedSource 逐字节同口径
            self.cur_scaled = None;
            return self.begin_sub(kind, local, index, band);
        }
        {
            let cache = self.scaled_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(Some(sf)) = cache.slots.get(index as usize) {
                if sf.w == nw && sf.h == nh && sf.rotate_deg == deg {
                    self.cur_scaled = Some(sf.clone());
                    return Ok(());
                }
            }
        }
        // 归一: 整帧解码到线性平面, read_band 旋转/双线性采样。
        // 内存: 原生尺寸三平面 f32 (24MP 约 288MB/帧), 共享缓存
        // 总量封顶; 仅需归一的帧付出, 同尺寸同方向组零额外内存。
        self.cur_scaled = None;
        self.begin_sub(kind, local, index, None)?;
        let np = (nw as usize).checked_mul(nh as usize)
            .ok_or("混合帧归一像素数量溢出")?;
        let mut planes = [vec![0f32; np], vec![0f32; np], vec![0f32; np]];
        let band_rows = 256i32;
        let mut y = 0;
        let read_result = (|| -> LRes<()> {
            while y < nh {
                let y1 = (y + band_rows).min(nh);
                let cnt = ((y1 - y) * nw) as usize;
                let off = (y * nw) as usize;
                // 子源 read_band 按其原生显示尺寸校验; 借用拆分:
                let (r, rest) = planes.split_at_mut(1);
                let (g, b) = rest.split_at_mut(1);
                self.read_sub_band(kind, y, y1, &mut r[0][off..off + cnt],
                    &mut g[0][off..off + cnt], &mut b[0][off..off + cnt])?;
                y = y1;
            }
            Ok(())
        })();
        self.end_subs();
        read_result?;
        let sf = std::sync::Arc::new(ScaledFrame { planes, w: nw, h: nh, rotate_deg: deg });
        {
            let bytes = np.saturating_mul(3 * 4);
            let mut cache = self.scaled_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.slots.len() <= index as usize {
                cache.slots.resize_with(index as usize + 1, || None);
            }
            if cache.slots[index as usize].is_none()
                && cache.bytes.saturating_add(bytes) <= scaled_cache_cap_bytes()
            {
                cache.bytes += bytes;
                cache.slots[index as usize] = Some(sf.clone());
            }
        }
        self.cur_scaled = Some(sf);
        Ok(())
    }

    fn read_sub_band(&mut self, kind: i32, y0: i32, y1: i32,
                     r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
        match kind {
            0 => self.dng.as_mut().ok_or("混合帧源 DNG 解码器不可用")?.read_band(y0, y1, r, g, b),
            #[cfg(feature = "camraw")]
            2 => self.raw.as_mut().ok_or("混合帧源相机 RAW 解码器不可用")?.read_band(y0, y1, r, g, b),
            _ => self.argb.as_mut().ok_or("混合帧源 ARGB 解码器不可用")?.read_band(y0, y1, r, g, b),
        }
    }
}

impl LinearSource for MixedSource {
    fn count(&self) -> i32 { self.frames.len() as i32 }
    fn width(&self) -> i32 { self.w }
    fn height(&self) -> i32 { self.h }
    fn is_raw(&self, index: i32) -> bool {
        match self.frames.get(index as usize) {
            Some(FrameKind::Dng(_)) => {
                let (_, local) = self.local_index(index);
                self.dng.as_ref()
                    .and_then(|d| d.probes.get(local as usize))
                    .map(|p| p.supported).unwrap_or(false)
            }
            #[cfg(feature = "camraw")]
            Some(FrameKind::Raw(_)) => true,
            _ => false,
        }
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.begin_inner(index, None)
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        if y0 < 0 || y1 <= y0 || (self.h > 0 && y1 > self.h) {
            return Err(format!("混合帧分带范围无效：y={}..{}，画布高度 {}", y0, y1, self.h));
        }
        self.begin_inner(index, Some((y0, y1)))
    }
    fn read_band(&mut self, y0: i32, y1: i32,
                 out_r: &mut [f32], out_g: &mut [f32], out_b: &mut [f32]) -> LRes<()> {
        if self.cur_kind < 0 {
            return Err("混合帧源 read_band 前未 begin_frame".into());
        }
        checked_band_len(self.w, self.h, y0, y1, out_r, out_g, out_b, "混合帧")?;
        if let Some(sf) = &self.cur_scaled {
            // 旋转后尺寸与画布全等: 逐像素精确旋转, 不经双线性
            // (横竖混组同传感器时成片与未混组同档, 无插值模糊)。
            let (rw, rh) = if sf.rotate_deg % 180 == 90 { (sf.h, sf.w) } else { (sf.w, sf.h) };
            if rw == self.w && rh == self.h {
                for y in y0..y1 {
                    for x in 0..self.w {
                        let (sx, sy) = match sf.rotate_deg {
                            90 => (y, sf.h - 1 - x),
                            180 => (sf.w - 1 - x, sf.h - 1 - y),
                            270 => (sf.w - 1 - y, x),
                            _ => (x, y),
                        };
                        let src = (sy * sf.w + sx) as usize;
                        let q = ((y - y0) * self.w + x) as usize;
                        out_r[q] = sf.planes[0][src];
                        out_g[q] = sf.planes[1][src];
                        out_b[q] = sf.planes[2][src];
                    }
                }
                return Ok(());
            }
            let (cw, ch) = (self.w as f64, self.h as f64);
            let (nw, nh) = (sf.w as f64, sf.h as f64);
            for y in y0..y1 {
                let v = (y as f64 + 0.5) / ch;
                for x in 0..self.w {
                    let u = (x as f64 + 0.5) / cw;
                    let (nu, nv) = match sf.rotate_deg {
                        // 原生顺时针转到画布: 画布(u,v) <- 原生(v, 1-u)
                        90 => (v, 1.0 - u),
                        180 => (1.0 - u, 1.0 - v),
                        // 顺时针 270°: 画布(u,v) <- 原生(1-v, u)
                        270 => (1.0 - v, u),
                        _ => (u, v),
                    };
                    let sx = nu * nw - 0.5;
                    let sy = nv * nh - 0.5;
                    let x0 = sx.floor();
                    let y0f = sy.floor();
                    let fx = (sx - x0) as f32;
                    let fy = (sy - y0f) as f32;
                    let (xa, xb) = ((x0 as i32).clamp(0, sf.w - 1), (x0 as i32 + 1).clamp(0, sf.w - 1));
                    let (ya, yb) = ((y0f as i32).clamp(0, sf.h - 1), (y0f as i32 + 1).clamp(0, sf.h - 1));
                    let idx = |xx: i32, yy: i32| (yy * sf.w + xx) as usize;
                    let q = ((y - y0) * self.w + x) as usize;
                    for (c, out) in [&mut *out_r, &mut *out_g, &mut *out_b].into_iter().enumerate() {
                        let p = &sf.planes[c];
                        let top = p[idx(xa, ya)] * (1.0 - fx) + p[idx(xb, ya)] * fx;
                        let bot = p[idx(xa, yb)] * (1.0 - fx) + p[idx(xb, yb)] * fx;
                        out[q] = top * (1.0 - fy) + bot * fy;
                    }
                }
            }
            return Ok(());
        }
        let kind = self.cur_kind;
        self.read_sub_band(kind, y0, y1, out_r, out_g, out_b)
    }
    fn end_frame(&mut self) {
        self.cur_kind = -1;
        self.cur_local = -1;
        self.end_subs();
    }
    fn set_calib_detect(&mut self, detect: bool) {
        if let Some(d) = &mut self.dng {
            d.set_calib_detect(detect);
        }
        #[cfg(feature = "camraw")]
        if let Some(r) = &mut self.raw {
            r.set_calib_detect(detect);
        }
        // 归一帧缓存含校准后平面: 相位切换必须清, 否则检测相位
        // (不减 subtract) 的缓存帧被累积相位复用。
        let mut cache = self.scaled_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.slots.clear();
        cache.bytes = 0;
        self.cur_scaled = None;
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        let dng = self.dng.as_ref().map(|d| DngSource {
            paths: d.paths.clone(),
            probes: d.probes.clone(),
            hot_filter: d.hot_filter,
            varied_sizes: d.varied_sizes,
            defects: d.defects.clone(),
            cfa: d.cfa.clone(),
            cur: -1,
            bytes: Vec::new(),
            full_bayer: None,
            region: None,
            full_f32: None,
            region_f32: None,
            cache: d.cache.clone(),
        });
        #[cfg(feature = "camraw")]
        let raw = self.raw.as_ref().map(|r| r.forked());
        let argb = self.argb.as_ref()
            .map(|a| ArgbLinSource::new(a.paths.clone(), a.w, a.h));
        Some(Box::new(MixedSource {
            frames: self.frames.clone(),
            w: self.w,
            h: self.h,
            dng,
            #[cfg(feature = "camraw")]
            raw,
            argb,
            cur_kind: -1,
            cur_local: -1,
            scaled_cache: self.scaled_cache.clone(),
            cur_scaled: None,
            canvas_orientation: self.canvas_orientation,
        }))
    }
}
