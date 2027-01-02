//! 暗场 / 偏置 / 平场校正 (v36.41)。现行默认 CFA 拜耳域逐像素
//! (见文末 CfaCalib, 审计 Phase3-1); 本节 RGB 路径为旧路径,
//! SF_CALIB_CFA=0 回退。
//!
//! 做法: 以 `CalibSource` 包住任意 `LinearSource`, 在 `read_band` 输出的
//! 线性平面上做 out = max(0, light − dark) / flat。解码器对每个拜耳点
//! 已先扣黑电平并钳到 0, 暗场主帧用同一解码路径得到, 两边偏置一致。
//!
//! - 暗场主帧: 同曝光暗场帧(或偏置帧)逐像素均值, 全分辨率 f16 存放。
//! - 平场主帧: 平场帧均值, 可再扣偏置主帧; 降到 16×16 粗网格并按通道
//!   均值归一, 双线性取样, 增益夹在 [0.2, 5]。
//! 未启用校正时本模块不参与任何计算, 既有数值完全不变。

use crate::half::{to_float, to_half};
use crate::linear::{LRes, LinearSource};
use std::sync::Arc;

const FLAT_CELL: i32 = 16;
const BAND: i32 = 128;

/// 坏点表: 由暗场 (或偏置) 帧在原始拜耳数据上找出的固定热像素, 传感器坐标,
/// 行优先序号升序。星空帧解码后、去马赛克前用同色邻点中位数修补。
///
/// 旧做法是在去马赛克 + 颜色矩阵之后做减法: 绿通道大量像素被钳到 0, 噪声尺度
/// 估得过小, 上百万像素被当成热点, 整个暗场随即被判无效 (手机 10 位 RAW 实测)。
pub struct Defects {
    pub list: Vec<u32>,
    /// 超阈值像素超过 1%: 说明是噪声/图样而非离散坏点, 不修补。
    pub rejected: bool,
}

pub fn find_defects(paths: &[std::path::PathBuf], w: i32, h: i32) -> LRes<Defects> {
    find_defects_with(paths.len(), w, h, |i| {
        let path = &paths[i];
        let data = std::fs::read(path).map_err(|e| format!("读取第 {} 张失败: {}", i + 1, e))?;
        let p = crate::dng::probe(&data);
        if !p.supported {
            return Err(format!("第 {} 张不是受支持的 RAW DNG", i + 1));
        }
        let bayer = crate::dng::decode_bayer(&data, &p).map_err(|e| e.0)?;
        Ok((p, bayer))
    })
}

/// 坏点检测核心: loader 逐帧给出 (Probe, Bayer 平面), DNG 与相机 RAW
/// 共用同一统计口径 (v67.4.25 校准帧走 camraw 帧源)。
pub fn find_defects_with<F>(count: usize, w: i32, h: i32, mut loader: F) -> LRes<Defects>
where
    F: FnMut(usize) -> LRes<(crate::dng::Probe, Vec<u16>)>,
{
    if count == 0 {
        return Err("校正帧为空".into());
    }
    let (mut sum, mut max, mut min) = (Vec::<u32>::new(), Vec::<u16>::new(), Vec::<u16>::new());
    let mut first: Option<crate::dng::Probe> = None;
    crate::progress::begin(count);
    for i in 0..count {
        crate::progress::tick();
        let (p, bayer) = loader(i)?;
        // 坏点表是传感器坐标索引 (y*sensor_w+x), 与 EXIF 方向无关:
        // 暗/偏置帧拍摄方向与亮场不同 (如 M42 暗场竖拍 flip=5、亮场横拍)
        // 时 display 尺寸互换, 但传感器尺寸与 Bayer 索引空间相同, 应放行。
        // 只接受传感器尺寸与亮场显示尺寸同集 {w,h} 的情形; 真正不同
        // 传感器 (尺寸集合不同) 仍拒绝。
        let sensor_matches = (p.width == w && p.height == h) || (p.width == h && p.height == w);
        if !sensor_matches || bayer.len() != (w as usize) * (h as usize) {
            return Err(format!(
                "校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致",
                p.display_width, p.display_height, w, h
            ));
        }
        if i == 0 {
            sum = vec![0; bayer.len()];
            max = vec![0; bayer.len()];
            min = vec![u16::MAX; bayer.len()];
            first = Some(p);
        }
        if bayer.len() != sum.len() {
            return Err("校正帧之间尺寸不一致".into());
        }
        for (j, &v) in bayer.iter().enumerate() {
            sum[j] += v as u32;
            max[j] = max[j].max(v);
            min[j] = min[j].min(v);
        }
        crate::progress::check();
    }
    let p = first.unwrap();
    let n = count as u32;
    // n=3/4 对称截尾 (去最大最小; n=3 即中位数): 旧口径只去最大,
    // 主帧中位系统性偏低 (M31 dark n4 -10.5DN, calib 排查 P3)。
    // n>=5 保持旧口径 (去最大平均), legacy 坏点锚不变。
    let mean: Vec<f32> = sum
        .iter()
        .zip(&max)
        .zip(&min)
        .map(|((&s, &mx), &mn)| match n {
            3 | 4 => (s - mx as u32 - mn as u32) as f32 / (n - 2) as f32,
            _ if n >= 5 => (s - mx as u32) as f32 / (n - 1) as f32,
            _ => s as f32 / n as f32,
        })
        .collect();
    let (rw, rh) = (p.width as usize, p.height as usize);
    let mut thr = [[0f32; 2]; 2];
    for py in 0..2 {
        for px in 0..2 {
            let mut v: Vec<f32> = (py..rh)
                .step_by(2 * 3)
                .flat_map(|y| (px..rw).step_by(2 * 3).map(move |x| (x, y)))
                .map(|(x, y)| mean[y * rw + x])
                .collect();
            let mid = v.len() / 2;
            let base = *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            let mut dev: Vec<f32> = v.iter().map(|x| (x - base).abs()).collect();
            let mad = *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            let floor = 0.008 * (p.white_level - p.black[py][px]) as f32;
            // 阈值含主帧高频图样 sigma 项 (calib 排查 P2): 张数越少
            // 主帧 sigma 越大, 旧阈值不含 sigma 致坏点随张数爆炸
            // (dark1 热/冷数万), 海量误判修补反掩盖 subtract 掉帧。
            let sigma = phase_hf_sigma(&mean, p.width as usize, p.height as usize, py, px);
            thr[py][px] = (6.0 * 1.4826 * mad).max(floor).max(8.0 * sigma);
        }
    }
    let mut list = Vec::new();
    let mut near = Vec::with_capacity(8);
    for y in 0..rh {
        for x in 0..rw {
            // 与同色邻点比较: 大面积辉光 (放大器光) 不算坏点
            near.clear();
            for dy in [-2i64, 0, 2] {
                for dx in [-2i64, 0, 2] {
                    let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                    if (dx, dy) != (0, 0) && xx >= 0 && yy >= 0 && xx < rw as i64 && yy < rh as i64 {
                        near.push(mean[yy as usize * rw + xx as usize]);
                    }
                }
            }
            let v = mean[y * rw + x];
            let t = thr[y & 1][x & 1];
            if near.iter().filter(|&&q| v - q > t).count() * 2 <= near.len() {
                continue;
            }
            list.push((y * rw + x) as u32);
        }
    }
    let rejected = list.len() * 100 > rw * rh;
    Ok(Defects { list, rejected })
}

/// 就地修补一块拜耳数据 (左上角为传感器坐标 (ox, oy), 行宽 stride)。
pub fn repair_defects(bayer: &mut [u16], list: &[u32], sensor_w: i32, ox: i32, oy: i32, stride: i32) {
    let rows = (bayer.len() / stride as usize) as i32;
    let sw = sensor_w as u32;
    let start = list.partition_point(|&i| i < oy as u32 * sw);
    let end = list.partition_point(|&i| i < (oy + rows) as u32 * sw);
    let mut near = Vec::with_capacity(8);
    for &i in &list[start..end] {
        let (x, y) = ((i % sw) as i32 - ox, (i / sw) as i32 - oy);
        if x < 0 || x >= stride {
            continue;
        }
        near.clear();
        for dy in [-2, 0, 2] {
            for dx in [-2, 0, 2] {
                let (xx, yy) = (x + dx, y + dy);
                if (dx, dy) == (0, 0) || xx < 0 || yy < 0 || xx >= stride || yy >= rows {
                    continue;
                }
                let j = (yy + oy) as u32 * sw + (xx + ox) as u32;
                if list[..].binary_search(&j).is_err() {
                    near.push(bayer[(yy * stride + xx) as usize]);
                }
            }
        }
        if !near.is_empty() {
            near.sort_unstable();
            let n = near.len();
            let v = ((near[(n - 1) / 2] as u32 + near[n / 2] as u32 + 1) / 2) as u16;
            bayer[(y * stride + x) as usize] = v;
        }
    }
}

pub struct Calib {
    pub w: i32,
    pub h: i32,
    dark: Option<[Vec<u16>; 3]>,
    flat: Option<FlatGrid>,
    /// 检测/对齐相位不减 subtract (calib 排查 P1): 主帧图样噪声
    /// 注入检测星表使临界尾帧命中率跌破门; 累积相位全校准。
    /// fork 共享 Arc, 原子开关跨 worker 一致。
    detect_no_dark: std::sync::atomic::AtomicBool,
}

/// legacy 平场构建统计 (diag/守卫用)。
#[derive(Clone, Debug, Default)]
pub struct LegacyFlatStats {
    /// 有效格占比 (三通道平均); 全无效 = 平场全黑/错选。
    pub valid_frac: f64,
    /// 粗网格角/中心比 (G 通道); 无有效格时 None。
    pub corner_center: Option<f64>,
}

struct FlatGrid {
    gw: i32,
    gh: i32,
    g: [Vec<f32>; 3],
}

/// 逐像素均值主帧 (三平面 f32)。尺寸与 (w, h) 不符时报错。
pub fn master_mean(src: &mut dyn LinearSource, w: i32, h: i32) -> LRes<[Vec<f32>; 3]> {
    let n = src.count();
    if n <= 0 {
        return Err("校正帧为空".into());
    }
    if src.width() != w || src.height() != h {
        return Err(format!(
            "校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致",
            src.width(),
            src.height(),
            w,
            h
        ));
    }
    let np = (w as usize) * (h as usize);
    let mut sum = [vec![0f32; np], vec![0f32; np], vec![0f32; np]];
    let mut br = vec![0f32; (BAND * w) as usize];
    let mut bg = vec![0f32; (BAND * w) as usize];
    let mut bb = vec![0f32; (BAND * w) as usize];
    crate::progress::begin(n as usize);
    for i in 0..n {
        crate::progress::tick();
        src.begin_frame(i)?;
        let mut y0 = 0;
        while y0 < h {
            let y1 = (y0 + BAND).min(h);
            let cnt = ((y1 - y0) * w) as usize;
            src.read_band(y0, y1, &mut br[..cnt], &mut bg[..cnt], &mut bb[..cnt])?;
            let off = (y0 as usize) * (w as usize);
            for j in 0..cnt {
                sum[0][off + j] += br[j];
                sum[1][off + j] += bg[j];
                sum[2][off + j] += bb[j];
            }
            y0 = y1;
        }
        src.end_frame();
    }
    let inv = 1.0 / n as f32;
    for c in 0..3 {
        for v in sum[c].iter_mut() {
            *v *= inv;
        }
    }
    Ok(sum)
}


/// 鲁棒校正主帧：按小条带读取所有校正帧，对每个像素做 MAD sigma-clipping 后求均值。
///
/// 用于暗场/偏置/平场，抑制偶发宇宙线、热噪声尖峰和瞬时读出异常；持续存在的
/// 固定热像素不会被误删。少于 3 帧时回退到传统均值，避免样本不足导致阈值失真。
/// 按约 32 MiB 目标动态调整条带高度，控制高分辨率 RAW 的峰值内存。
pub fn master_robust_mean(
    src: &mut dyn LinearSource,
    w: i32,
    h: i32,
) -> LRes<[Vec<f32>; 3]> {
    let n = src.count();
    if n < 3 {
        return master_mean(src, w, h);
    }
    if w <= 0 || h <= 0 || src.width() != w || src.height() != h {
        return Err(format!("校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致", src.width(), src.height(), w, h));
    }
    let np = (w as usize).checked_mul(h as usize)
        .ok_or_else(|| "校正帧像素数量溢出".to_string())?;
    let mut out = [vec![0.0f32; np], vec![0.0f32; np], vec![0.0f32; np]];
    // 目标条带缓存约 32 MiB；超大帧数时自动缩窄到单行，避免校正任务挤爆内存。
    let bytes_per_row = (n as usize).checked_mul(w as usize)
        .and_then(|v| v.checked_mul(3))
        .and_then(|v| v.checked_mul(std::mem::size_of::<f32>()))
        .ok_or_else(|| "校正帧条带内存尺寸溢出".to_string())?;
    if bytes_per_row > 64 * 1024 * 1024 {
        return Err("校正帧数量过多，单行鲁棒缓存超过 64 MiB；请分批生成校正主帧".into());
    }
    let rows = ((32 * 1024 * 1024) / bytes_per_row.max(1)).clamp(1, 128) as i32;
    crate::progress::begin(((h + rows - 1) / rows) as usize);
    for y0 in (0..h).step_by(rows as usize) {
        crate::progress::tick();
        let y1 = (y0 + rows).min(h);
        let pixels = ((y1 - y0) as usize) * (w as usize);
        let sample_len = (n as usize).checked_mul(pixels)
            .ok_or_else(|| "校正帧条带缓存尺寸溢出".to_string())?;
        let mut samples = [vec![0.0f32; sample_len], vec![0.0f32; sample_len], vec![0.0f32; sample_len]];
        let mut r = vec![0.0f32; pixels];
        let mut g = vec![0.0f32; pixels];
        let mut b = vec![0.0f32; pixels];
        for frame in 0..n {
            src.begin_band_frame(frame, y0, y1)?;
            let read = src.read_band(y0, y1, &mut r, &mut g, &mut b);
            src.end_frame();
            read?;
            let base = frame as usize * pixels;
            for i in 0..pixels {
                samples[0][base + i] = r[i];
                samples[1][base + i] = g[i];
                samples[2][base + i] = b[i];
            }
        }
        let dst = (y0 as usize) * (w as usize);
        let mut values = Vec::with_capacity(n as usize);
        let mut deviations = Vec::with_capacity(n as usize);
        for c in 0..3 {
            for px in 0..pixels {
                values.clear();
                for frame in 0..n as usize {
                    let v = samples[c][frame * pixels + px];
                    if v.is_finite() { values.push(v); }
                }
                if values.is_empty() {
                    out[c][dst + px] = 0.0;
                    continue;
                }
                let mid = values.len() / 2;
                values.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                let median = values[mid];
                deviations.clear();
                deviations.extend(values.iter().map(|v| (v - median).abs()));
                let dm = deviations.len() / 2;
                deviations.select_nth_unstable_by(dm, |a, b| a.total_cmp(b));
                let sigma = 1.4826 * deviations[dm];
                let limit = (3.5 * sigma).max(median.abs() * 1.0e-6).max(1.0e-7);
                let mut sum = 0.0f64;
                let mut kept = 0usize;
                for frame in 0..n as usize {
                    let v = samples[c][frame * pixels + px];
                    if v.is_finite() && (v - median).abs() <= limit {
                        sum += v as f64;
                        kept += 1;
                    }
                }
                out[c][dst + px] = if kept >= 1 { (sum / kept as f64) as f32 } else { median };
            }
        }
    }
    Ok(out)
}

impl Calib {
    pub fn empty(w: i32, h: i32) -> Calib {
        Calib {
            w,
            h,
            dark: None,
            flat: None,
            detect_no_dark: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn set_detect_mode(&self, detect: bool) {
        self.detect_no_dark
            .store(detect, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn has_dark(&self) -> bool {
        self.dark.is_some()
    }
    pub fn has_flat(&self) -> bool {
        self.flat.is_some()
    }

    /// 暗场主帧 → 有效暗场 (只扣显著热点)。
    /// 1) 每通道先减去主帧中位数 (基底; 解码器钳 0 带来的钳位偏置不属于暗电流);
    /// 2) 再估主帧的噪声尺度 s = 1.4826·MAD, 只保留高出 4·s 的像素 (热点/强辉光),
    ///    其余置 0。手机 RAW 在相机内已做过热点/固定噪点处理, 暗场主帧里剩下的基本
    ///    是随机噪声, 整块扣除只会把噪声贴回每一帧 (v36.45 实测白颗粒 +26~35%、星点
    ///    少 1/4); 阈值化后没有显著热点时等同不校正。
    /// 返回 (每通道基底, 每通道阈值 4·s, 每通道被保留的像素数); 被保留像素占比 > 0.2% 时整体判无效 (has_dark() = false)。
    pub fn set_dark(&mut self, m: &[Vec<f32>; 3]) -> ([f32; 3], [f32; 3], [usize; 3]) {
        let mut base = [0f32; 3];
        let mut thr = [0f32; 3];
        let mut kept = [0usize; 3];
        let mut out: Vec<Vec<u16>> = Vec::with_capacity(3);
        for c in 0..3 {
            let mut samp: Vec<f32> = m[c].iter().step_by(7).copied().collect();
            let mid = samp.len() / 2;
            samp.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
            base[c] = samp[mid];
            let mut dev: Vec<f32> = samp.iter().map(|&x| (x - base[c]).abs()).collect();
            let dm = dev.len() / 2;
            dev.select_nth_unstable_by(dm, |a, b| a.total_cmp(b));
            let s = 1.4826 * dev[dm];
            thr[c] = 4.0 * s;
            let t = thr[c];
            let mut cnt = 0usize;
            let v: Vec<u16> = m[c]
                .iter()
                .map(|&x| {
                    let e = x - base[c];
                    if e > t && e > 0.0 {
                        cnt += 1;
                        to_half(e)
                    } else {
                        0u16
                    }
                })
                .collect();
            kept[c] = cnt;
            out.push(v);
        }
        let c2 = out.pop().unwrap();
        let c1 = out.pop().unwrap();
        let c0 = out.pop().unwrap();
        // 没有任何显著热点: 等同不校正 (不占内存, 星空帧也继续做热点滤除)
        // 被扣像素占比 > 0.2% 说明主帧里是噪声/图样而非离散热点 (真热点通常 < 0.1%):
        // 整块扣只会把噪声贴回每一帧 (v36.46 实测 5.5% 被扣、星点少 16%), 判为无效, 不扣。
        let total = m[0].len().max(1) as f64;
        let dense = kept.iter().any(|&k| (k as f64) > 0.002 * total);
        self.dark = if kept.iter().sum::<usize>() == 0 || dense { None } else { Some([c0, c1, c2]) };
        (base, thr, kept)
    }

    /// 深空主暗场全量相减 (opt-in, spec dark_subtract=1 / SF_DARK_SUBTRACT=1):
    /// 整幅主帧 (含基底/放大器辉光/暗电流图样) 按 scale 存 f16, apply_band
    /// 逐像素 max(0, light - scale*master) 后再除平场。与 set_dark 的
    /// "只扣显著热点、稠密判无效"语义互斥: 地景/手机 RAW 默认仍走旧语义
    /// (v36.45/46 实测整块扣贴噪声), 深空长曝光暗场图样是真信号才全扣。
    /// 返回每通道主帧中位数 (基底, 供摘要报告)。
    pub fn set_dark_full(&mut self, m: &[Vec<f32>; 3], scale: f32) -> [f32; 3] {
        let mut base = [0f32; 3];
        let mut out: Vec<Vec<u16>> = Vec::with_capacity(3);
        for c in 0..3 {
            let mut samp: Vec<f32> = m[c].iter().step_by(7).copied().filter(|v| v.is_finite()).collect();
            if !samp.is_empty() {
                let mid = samp.len() / 2;
                samp.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                base[c] = samp[mid];
            }
            out.push(m[c].iter().map(|&x| {
                let v = if x.is_finite() { (x * scale).max(0.0) } else { 0.0 };
                to_half(v)
            }).collect());
        }
        let c2 = out.pop().unwrap();
        let c1 = out.pop().unwrap();
        let c0 = out.pop().unwrap();
        self.dark = Some([c0, c1, c2]);
        base
    }

    /// 平场主帧 (可选再扣偏置/暗场主帧) → 归一化粗网格增益。
    pub fn set_flat(&mut self, flat: &[Vec<f32>; 3], bias: Option<&[Vec<f32>; 3]>) -> LegacyFlatStats {
        let (w, h) = (self.w, self.h);
        if w <= 0 || h <= 0 { self.flat = None; return LegacyFlatStats::default(); }
        let np = match (w as usize).checked_mul(h as usize) { Some(v) => v, None => { self.flat = None; return LegacyFlatStats::default(); } };
        if (0..3).any(|c| flat[c].len() != np || bias.map_or(false, |b| b[c].len() != np)) {
            self.flat = None;
            return LegacyFlatStats::default();
        }
        let gw = (w + FLAT_CELL - 1) / FLAT_CELL;
        let gh = (h + FLAT_CELL - 1) / FLAT_CELL;
        let mut g = [
            vec![0f32; (gw * gh) as usize],
            vec![0f32; (gw * gh) as usize],
            vec![0f32; (gw * gh) as usize],
        ];
        let mut valid_cells = 0usize;
        for c in 0..3 {
            for gy in 0..gh {
                for gx in 0..gw {
                    let (x0, x1) = (gx * FLAT_CELL, ((gx + 1) * FLAT_CELL).min(w));
                    let (y0, y1) = (gy * FLAT_CELL, ((gy + 1) * FLAT_CELL).min(h));
                    let mut s = 0f64;
                    let mut cnt = 0f64;
                    for y in y0..y1 {
                        let row = (y as usize) * (w as usize);
                        for x in x0..x1 {
                            let i = row + x as usize;
                            let mut v = flat[c][i];
                            if let Some(b) = bias { v -= b[c][i]; }
                            if v.is_finite() && v > 0.0 {
                                s += v as f64;
                                cnt += 1.0;
                            }
                        }
                    }
                    if cnt > 0.0 {
                        valid_cells += 1;
                    }
                    g[c][(gy * gw + gx) as usize] = if cnt > 0.0 { (s / cnt) as f32 } else { 1.0 };
                }
            }
            // 按通道均值归一 (取格均值, 对暗角中心偏亮的平场同样成立)
            let valid: Vec<f64> = g[c].iter().filter(|v| v.is_finite() && **v > 0.0).map(|&v| v as f64).collect();
            let mean = if valid.is_empty() { 1.0 } else { valid.iter().sum::<f64>() / valid.len() as f64 };
            let inv = if mean.is_finite() && mean > 1e-9 { 1.0 / mean } else { 1.0 };
            for v in g[c].iter_mut() {
                *v = if v.is_finite() && *v > 0.0 { ((*v as f64) * inv).clamp(0.2, 5.0) as f32 } else { 1.0 };
            }
        }
        // 全格无效 (平场全黑/选成偏置帧): 不静默中性化报已启用
        // (calib 排查 P5), flat=None 由调用方明确报错。
        let total_cells = (gw * gh) as usize * 3;
        let valid_frac = if total_cells > 0 {
            valid_cells as f64 / total_cells as f64
        } else {
            0.0
        };
        if valid_cells == 0 {
            self.flat = None;
            return LegacyFlatStats { valid_frac, corner_center: None };
        }
        // G 通道粗网格角/中心 (5% 边长块均值, 与 CFA 口径近似)
        let bw = ((gw / 20).max(1)) as usize;
        let bh = ((gh / 20).max(1)) as usize;
        let (gwu, ghu) = (gw as usize, gh as usize);
        let block = |x0: usize, y0: usize| -> f64 {
            let mut s = 0f64;
            let mut c = 0f64;
            for y in y0..(y0 + bh).min(ghu) {
                for x in x0..(x0 + bw).min(gwu) {
                    s += g[1][y * gwu + x] as f64;
                    c += 1.0;
                }
            }
            if c > 0.0 { s / c } else { 0.0 }
        };
        let corners = (block(0, 0)
            + block(gwu - bw, 0)
            + block(0, ghu - bh)
            + block(gwu - bw, ghu - bh))
            / 4.0;
        let center = block((gwu - bw) / 2, (ghu - bh) / 2);
        let corner_center = if center > 0.0 { Some(corners / center) } else { None };
        self.flat = Some(FlatGrid { gw, gh, g });
        LegacyFlatStats { valid_frac, corner_center }
    }

    fn flat_gain(&self, c: usize, x: i32, y: i32) -> f32 {
        let f = self.flat.as_ref().unwrap();
        // 格中心对齐的双线性
        let fx = (x as f32 + 0.5) / FLAT_CELL as f32 - 0.5;
        let fy = (y as f32 + 0.5) / FLAT_CELL as f32 - 0.5;
        let x0 = (fx.floor() as i32).clamp(0, f.gw - 1);
        let y0 = (fy.floor() as i32).clamp(0, f.gh - 1);
        let x1 = (x0 + 1).min(f.gw - 1);
        let y1 = (y0 + 1).min(f.gh - 1);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let at = |gx: i32, gy: i32| f.g[c][(gy * f.gw + gx) as usize];
        let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
        let bot = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
        top * (1.0 - ty) + bot * ty
    }

    /// 原地校正一条带 (行 y0..y1, 每平面 (y1-y0)*w)。
    pub fn apply_band(&self, y0: i32, y1: i32, out: [&mut [f32]; 3]) {
        let w = self.w;
        for (c, plane) in out.into_iter().enumerate() {
            for y in y0..y1 {
                let ro = ((y - y0) * w) as usize;
                let rd = (y as usize) * (w as usize);
                for x in 0..w {
                    let mut v = plane[ro + x as usize];
                    if let Some(d) = &self.dark {
                        if self.detect_no_dark.load(std::sync::atomic::Ordering::Relaxed) {
                            // 检测相位: 只除平场不减 subtract (P1)
                            if self.flat.is_some() {
                                v /= self.flat_gain(c, x, y);
                            }
                            plane[ro + x as usize] = v;
                            continue;
                        }
                        v = (v - to_float(d[c][rd + x as usize])).max(0.0);
                    }
                    if self.flat.is_some() {
                        v /= self.flat_gain(c, x, y);
                    }
                    plane[ro + x as usize] = v;
                }
            }
        }
    }
}

/// 校正帧源: 包住任意线性帧源, 输出校正后的平面。
pub struct CalibSource {
    inner: Box<dyn LinearSource>,
    calib: Arc<Calib>,
}

impl CalibSource {
    pub fn new(inner: Box<dyn LinearSource>, calib: Arc<Calib>) -> CalibSource {
        CalibSource { inner, calib }
    }
}

impl LinearSource for CalibSource {
    fn count(&self) -> i32 {
        self.inner.count()
    }
    fn width(&self) -> i32 {
        self.inner.width()
    }
    fn height(&self) -> i32 {
        self.inner.height()
    }
    fn is_raw(&self, index: i32) -> bool {
        self.inner.is_raw(index)
    }
    fn is_linear_data(&self, index: i32) -> bool {
        self.inner.is_linear_data(index)
    }
    fn source_label(&self, index: i32) -> &'static str {
        self.inner.source_label(index)
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.inner.begin_frame(index)
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        self.inner.begin_band_frame(index, y0, y1)
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        self.inner.read_band(y0, y1, out_r, out_g, out_b)?;
        let cnt = ((y1 - y0) * self.calib.w) as usize;
        self.calib
            .apply_band(y0, y1, [&mut out_r[..cnt], &mut out_g[..cnt], &mut out_b[..cnt]]);
        Ok(())
    }
    fn end_frame(&mut self) {
        self.inner.end_frame()
    }
    fn set_calib_detect(&mut self, detect: bool) {
        self.calib.set_detect_mode(detect);
        self.inner.set_calib_detect(detect);
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        let inner = self.inner.fork()?;
        Some(Box::new(CalibSource { inner, calib: self.calib.clone() }))
    }
}

/// 把显示方向的主帧三平面旋回传感器方向 (apply_orientation 的逆)。
/// dw/dh 为主帧当前 (display) 尺寸, orientation 为校准帧 EXIF 方向。
pub fn unorient_master(master: [Vec<f32>; 3], dw: i32, dh: i32, orientation: i32) -> [Vec<f32>; 3] {
    if orientation == 1 {
        return master;
    }
    let swap = orientation >= 5;
    let (w, h) = if swap { (dh, dw) } else { (dw, dh) };
    let mut out = [vec![0f32; master[0].len()], vec![0f32; master[1].len()], vec![0f32; master[2].len()]];
    for sy in 0..h {
        for sx in 0..w {
            let (x, y) = match orientation {
                2 => (w - 1 - sx, sy),
                3 => (w - 1 - sx, h - 1 - sy),
                4 => (sx, h - 1 - sy),
                5 => (sy, sx),
                6 => (h - 1 - sy, sx),
                7 => (h - 1 - sy, w - 1 - sx),
                8 => (sy, w - 1 - sx),
                _ => (sx, sy),
            };
            let s = (y * dw + x) as usize;
            let q = (sy * w + sx) as usize;
            for c in 0..3 {
                out[c][q] = master[c][s];
            }
        }
    }
    out
}

/// 把传感器方向的主帧三平面转到指定 EXIF 显示方向 (平面版
/// apply_orientation)。w/h 为传感器尺寸。
pub fn orient_master(master: [Vec<f32>; 3], w: i32, h: i32, orientation: i32) -> [Vec<f32>; 3] {
    if orientation == 1 {
        return master;
    }
    let swap = orientation >= 5;
    let (w2, h2) = if swap { (h, w) } else { (w, h) };
    let mut out = [vec![0f32; master[0].len()], vec![0f32; master[1].len()], vec![0f32; master[2].len()]];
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
            let s = (sy * w + sx) as usize;
            let q = (y * w2 + x) as usize;
            for c in 0..3 {
                out[c][q] = master[c][s];
            }
        }
    }
    out
}

/// 校准主帧从校准帧显示方向变换到亮场显示方向: 先旋回传感器
/// 方向, 再按亮场方向转出。双向覆盖 (亮场竖拍+校准横拍、
/// 同尺寸的 180 度/镜像差异都处理), 两方向相同则原样返回。
/// dw/dh 为主帧当前 (校准帧 display) 尺寸。
pub fn reorient_master(
    master: [Vec<f32>; 3],
    dw: i32,
    dh: i32,
    from_orientation: i32,
    to_orientation: i32,
) -> [Vec<f32>; 3] {
    if from_orientation == to_orientation {
        return master;
    }
    let (sw, sh) = if from_orientation >= 5 { (dh, dw) } else { (dw, dh) };
    let sensor = unorient_master(master, dw, dh, from_orientation);
    orient_master(sensor, sw, sh, to_orientation)
}


// ================= CFA 拜耳域逐像素校准 (审计 Phase3-1) =================
//
// 数据通路核查结论: DNG (dng::decode_bayer) 与相机 RAW
// (camraw::decode, LibRaw unpack) 输出的都是传感器坐标 u16 Bayer
// 平面 (含黑电平), 去马赛克在 dng::decode_band_to_planar 内完成
// (tap: (DN-black)/(white-black) 后钳零)。因此 CFA 校准不需要改
// 解码层: 主帧直接在 Bayer 平面上建, 亮场在去马赛克前逐像素
//   signal = (DN - subtract) / flat_norm
//   stored = black_phase + signal   (f32, 允许低于黑电平)
// 去马赛克 tap 对 f32 平面不钳零, 暗/偏相减后的负噪声残差保留,
// 避免旧 RGB 路径"去马赛克钳零后再减"的正偏。subtract 平面为
// 主暗场 (dark_subtract opt-in 时) 或主偏置 (恒减); flat_norm 为
// (平场-偏置)/同相位均值, 全分辨率 f32, 替代 16px 粗网格。
// 校准帧 EXIF 方向与亮场不同不影响传感器坐标对齐 (存储即传感器
// 读出序), 不再需要 RGB 主帧的 reorient; 传感器尺寸/CFA 相位
// 不一致时明确报错, 不静默错位 (可 SF_CALIB_CFA=0 回旧路径)。

#[derive(Clone, Debug, Default)]
pub struct CfaStats {
    pub dark_frames: usize,
    pub bias_frames: usize,
    pub flat_frames: usize,
    pub dark_subtracted: bool,
    pub bias_subtracted: bool,
    pub dark_scale: f32,
    pub hot_defects: usize,
    pub cold_defects: usize,
    pub flat_defects: usize,
    pub defects_rejected: bool,
    pub flat_clamped: usize,
    pub flat_corner_center: f64,
    pub flat_norm_p01: f32,
    pub flat_norm_p99: f32,
    pub flat_phase_mean_signal: [f32; 4],
    pub subtract_phase_median: [f32; 4],
    /// subtract 主帧高频图样 sigma (DN, 相位最大); flat_norm 同口径 (无量纲)。
    pub subtract_sigma: f32,
    pub flat_norm_sigma: f32,
    pub flat_smoothed: bool,
    pub has_flat: bool,
    /// 守卫警告 (错选/张数/坏点爆炸/clamp/深角), 摘要+diag 明示。
    pub warnings: Vec<String>,
}

pub struct CfaCalib {
    pub sensor_w: i32,
    pub sensor_h: i32,
    pub cfa_ch: [[i32; 2]; 2],
    pub black: [[f64; 2]; 2],
    subtract: Option<Vec<f32>>,
    flat_norm: Option<Vec<f32>>,
    pub stats: CfaStats,
    /// 检测/对齐相位不减 subtract (P1, 同 Calib::detect_no_dark)。
    detect_no_subtract: std::sync::atomic::AtomicBool,
}

impl CfaCalib {
    pub fn has_flat(&self) -> bool {
        self.flat_norm.is_some()
    }
    pub fn has_subtract(&self) -> bool {
        self.subtract.is_some()
    }
    pub fn set_detect_mode(&self, detect: bool) {
        self.detect_no_subtract
            .store(detect, std::sync::atomic::Ordering::Relaxed);
    }
    /// 校验亮场探针与主帧传感器几何一致; 不一致明确报错。
    pub fn validate_probe(&self, p: &crate::dng::Probe) -> LRes<()> {
        if p.width != self.sensor_w || p.height != self.sensor_h {
            return Err(format!(
                "CFA 校准传感器尺寸不一致: 主帧 {}×{}, 亮场 {}×{}; 请确认校准帧与亮场同机同裁切, 或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                self.sensor_w, self.sensor_h, p.width, p.height
            ));
        }
        if p.cfa_ch != self.cfa_ch {
            return Err(format!(
                "CFA 校准拜耳相位不一致: 主帧 {:?}, 亮场 {:?}; 请确认校准帧与亮场同机同裁切偏移, 或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                self.cfa_ch, p.cfa_ch
            ));
        }
        Ok(())
    }
    /// 对一块 u16 Bayer (左上角传感器坐标 (ox,oy), 行宽 stride)
    /// 做逐像素校准, 输出同布局 f32 DN 等效平面 (黑电平+信号)。
    pub fn apply_region(
        &self,
        bayer: &[u16],
        ox: i32,
        oy: i32,
        stride: i32,
        p: &crate::dng::Probe,
    ) -> LRes<Vec<f32>> {
        self.validate_probe(p)?;
        if stride <= 0 || ox < 0 || oy < 0 || ox + stride > self.sensor_w {
            return Err(format!(
                "CFA 校准区域非法: ox={} oy={} stride={} 传感器 {}×{}",
                ox, oy, stride, self.sensor_w, self.sensor_h
            ));
        }
        let rows = (bayer.len() / stride as usize) as i32;
        if oy + rows > self.sensor_h || bayer.len() != (rows * stride) as usize {
            return Err("CFA 校准区域行数非法".into());
        }
        let sw = self.sensor_w as usize;
        let mut out = vec![0f32; bayer.len()];
        for r in 0..rows {
            let y = oy + r;
            let src_row = (y as usize) * sw + ox as usize;
            let dst_row = (r * stride) as usize;
            for cx in 0..stride {
                let x = ox + cx;
                let j = src_row + cx as usize;
                // 存储偏移必须与去马赛克探针黑电平一致: 相机 RAW
                // 构建期探针黑电平常为 0 (LibRaw identify 不报告,
                // Canon 实测解码后 2048), 若按构建期 0 存储而
                // 去马赛克按 2048 扣, tap 整体负偏、R/B 塌零。
                // 施加时 p 为解码探针, 以其为准; p 未报告时回
                // 构建期校准帧黑电平。
                let p_black = p.black[(y & 1) as usize][(x & 1) as usize] as f32;
                let black = if p_black > 0.0 {
                    p_black
                } else {
                    self.black[(y & 1) as usize][(x & 1) as usize] as f32
                };
                let dn = bayer[dst_row + cx as usize] as f32;
                let detect = self
                    .detect_no_subtract
                    .load(std::sync::atomic::Ordering::Relaxed);
                let mut signal = match &self.subtract {
                    Some(s) if !detect => dn - s[j],
                    _ => dn - black,
                };
                if let Some(f) = &self.flat_norm {
                    signal /= f[j];
                }
                out[dst_row + cx as usize] = black + signal;
            }
        }
        Ok(out)
    }
}

/// CFA 主帧: 逐像素截尾均值 (n>=3 去最大最小对称截尾, n=3 即
/// 中位数; 旧口径 n=3/4 只去最大致中位偏低 -10.5DN, P3)。loader 逐帧给出
/// (Probe, Bayer 平面); 传感器尺寸/CFA 相位须与期望一致。
pub fn master_cfa_with<F>(
    count: usize,
    expect_w: i32,
    expect_h: i32,
    expect_cfa: [[i32; 2]; 2],
    what: &str,
    mut loader: F,
) -> LRes<(Vec<f32>, crate::dng::Probe)>
where
    F: FnMut(usize) -> LRes<(crate::dng::Probe, Vec<u16>)>,
{
    if count == 0 {
        return Err(format!("{}校准帧为空", what));
    }
    if count > 60_000 {
        return Err(format!("{}校准帧过多 ({} 张)", what, count));
    }
    let np = (expect_w as usize)
        .checked_mul(expect_h as usize)
        .ok_or_else(|| "CFA 主帧像素数量溢出".to_string())?;
    let mut sum = vec![0u32; np];
    let mut mx = vec![0u16; np];
    let mut mn = vec![u16::MAX; np];
    let mut first: Option<crate::dng::Probe> = None;
    crate::progress::begin(count);
    for i in 0..count {
        crate::progress::tick();
        let (p, bayer) = loader(i).map_err(|e| format!("{}第 {} 张: {}", what, i + 1, e))?;
        if p.width != expect_w || p.height != expect_h {
            return Err(format!(
                "{}第 {} 张传感器尺寸 {}×{} 与亮场 {}×{} 不一致; CFA 校准要求同机同裁切, 或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                what, i + 1, p.width, p.height, expect_w, expect_h
            ));
        }
        if p.cfa_ch != expect_cfa {
            return Err(format!(
                "{}第 {} 张拜耳相位 {:?} 与亮场 {:?} 不一致; CFA 校准要求同机同裁切偏移, 或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                what, i + 1, p.cfa_ch, expect_cfa
            ));
        }
        if bayer.len() != np {
            return Err(format!("{}第 {} 张 Bayer 平面长度异常", what, i + 1));
        }
        if first.is_none() {
            first = Some(p);
        }
        for j in 0..np {
            let v = bayer[j];
            sum[j] += v as u32;
            if v > mx[j] {
                mx[j] = v;
            }
            if v < mn[j] {
                mn[j] = v;
            }
        }
        crate::progress::check();
    }
    let n = count as u32;
    let out: Vec<f32> = (0..np)
        .map(|j| {
            if n >= 3 {
                (sum[j] - mx[j] as u32 - mn[j] as u32) as f32 / (n - 2) as f32
            } else {
                sum[j] as f32 / n as f32
            }
        })
        .collect();
    Ok((out, first.unwrap()))
}

fn phase_median_mad(plane: &[f32], w: usize, h: usize, py: usize, px: usize) -> (f32, f32) {
    let mut v: Vec<f32> = (py..h)
        .step_by(2 * 3)
        .flat_map(|y| (px..w).step_by(2 * 3).map(move |x| (x, y)))
        .map(|(x, y)| plane[y * w + x])
        .filter(|v| v.is_finite())
        .collect();
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mid = v.len() / 2;
    let base = *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
    let mut dev: Vec<f32> = v.iter().map(|x| (x - base).abs()).collect();
    let mad = *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
    (base, mad)
}

/// 相位高频图样 sigma 估计: 同色邻点 (x+2) 差的 MAD 口径,
/// sigma = 1.4826*MAD(diff)/sqrt(2)。抽样步长 6 同 phase_median_mad。
pub fn phase_hf_sigma(plane: &[f32], w: usize, h: usize, py: usize, px: usize) -> f32 {
    let mut d: Vec<f32> = Vec::new();
    let mut y = py;
    while y < h {
        let mut x = px;
        while x + 2 < w {
            let a = plane[y * w + x];
            let b = plane[y * w + x + 2];
            if a.is_finite() && b.is_finite() {
                d.push((a - b).abs());
            }
            x += 6;
        }
        y += 6;
    }
    if d.is_empty() {
        return 0.0;
    }
    let mid = d.len() / 2;
    let mad = *d.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
    1.4826 * mad / std::f32::consts::SQRT_2
}

/// 同色邻点 (半径 2) 中位数; exclude 为坏点标记 (可空)。
fn same_color_neighbor_median(
    plane: &[f32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    exclude: Option<&[bool]>,
) -> Option<f32> {
    let mut near = [0f32; 8];
    let mut cnt = 0usize;
    for dy in [-2i64, 0, 2] {
        for dx in [-2i64, 0, 2] {
            if dx == 0 && dy == 0 {
                continue;
            }
            let (xx, yy) = (x as i64 + dx, y as i64 + dy);
            if xx < 0 || yy < 0 || xx >= w as i64 || yy >= h as i64 {
                continue;
            }
            let j = yy as usize * w + xx as usize;
            if exclude.map_or(false, |e| e[j]) || !plane[j].is_finite() {
                continue;
            }
            near[cnt] = plane[j];
            cnt += 1;
        }
    }
    if cnt == 0 {
        return None;
    }
    near[..cnt].sort_by(|a, b| a.total_cmp(b));
    Some((near[(cnt - 1) / 2] + near[cnt / 2]) * 0.5)
}

/// 由三类主帧组装 CFA 校准: 坏点检测 (暗/偏热+冷, 平场冷/热) ->
/// subtract 平面 -> flat_norm 平面, 坏点处主帧消毒 (邻点中位替代,
/// 避免修补后的亮场像素再被坏主帧值污染)。dark/bias/flat 为
/// master_cfa_with 的输出 (传感器坐标 DN); light 为亮场首帧探针。
/// dark_subtract=false 时暗场只做坏点检测 (保留既有 opt-in 语义);
/// 偏置默认恒减, bias_subtract=false 时只扣平场/坏点不减亮场
/// (P1: bias 恒减使 ds0 也掉帧, 检测相位分离之外再给开关);
/// dark_subtract=true 且有暗场时全量减暗 (含偏置, 不再单独减
/// 偏置), scale 按 (dark-bias) 或 (dark-black) 缩放。
#[allow(clippy::too_many_arguments)]
pub fn build_cfa(
    dark: Option<Vec<f32>>,
    bias: Option<Vec<f32>>,
    flat: Option<Vec<f32>>,
    counts: (usize, usize, usize),
    light: &crate::dng::Probe,
    dark_subtract: bool,
    bias_subtract: bool,
    dark_scale: f32,
) -> LRes<(CfaCalib, Option<std::sync::Arc<Vec<u32>>>)> {
    let (w, h) = (light.width, light.height);
    if w <= 0 || h <= 0 {
        return Err("CFA 校准亮场尺寸非法".into());
    }
    let (wu, hu) = (w as usize, h as usize);
    let np = wu * hu;
    for (name, m) in [("暗场", &dark), ("偏置", &bias), ("平场", &flat)] {
        if let Some(m) = m {
            if m.len() != np {
                return Err(format!("CFA {}主帧长度异常", name));
            }
        }
    }
    if dark.is_none() && bias.is_none() && flat.is_none() {
        return Err("CFA 校准无任何校准主帧".into());
    }
    let mut stats = CfaStats {
        dark_frames: counts.0,
        bias_frames: counts.1,
        flat_frames: counts.2,
        dark_scale,
        ..Default::default()
    };
    // ---- 坏点检测 ----
    let mut hot: Vec<u32> = Vec::new();
    let mut cold: Vec<u32> = Vec::new();
    let mut flat_bad: Vec<u32> = Vec::new();
    if let Some(src) = dark.as_ref().or(bias.as_ref()) {
        let mut thr = [[0f32; 2]; 2];
        let mut med = [[0f32; 2]; 2];
        for py in 0..2 {
            for px in 0..2 {
                let (base, mad) = phase_median_mad(src, wu, hu, py, px);
                med[py][px] = base;
                let floor = 0.008 * (light.white_level - light.black[py][px]) as f32;
                // 阈值含主帧 sigma 项 (P2): 张数少 sigma 大, 旧阈值
                // 致坏点爆炸 (dark1 热/冷 28696/20580) 且海量修补
                // 掩盖 P1 掉帧; 8*sigma 随张数自适应收紧。
                let sigma = phase_hf_sigma(src, wu, hu, py, px);
                stats.subtract_sigma = stats.subtract_sigma.max(sigma);
                thr[py][px] = (6.0 * 1.4826 * mad).max(floor).max(8.0 * sigma);
            }
        }
        let mut near = Vec::with_capacity(8);
        for y in 0..hu {
            for x in 0..wu {
                near.clear();
                for dy in [-2i64, 0, 2] {
                    for dx in [-2i64, 0, 2] {
                        let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                        if (dx, dy) != (0, 0) && xx >= 0 && yy >= 0 && xx < wu as i64 && yy < hu as i64 {
                            near.push(src[yy as usize * wu + xx as usize]);
                        }
                    }
                }
                if near.is_empty() {
                    continue;
                }
                let v = src[y * wu + x];
                let t = thr[y & 1][x & 1];
                if near.iter().filter(|&&q| v - q > t).count() * 2 > near.len() {
                    hot.push((y * wu + x) as u32);
                } else if v < med[y & 1][x & 1] - t
                    && near.iter().filter(|&&q| q - v > t).count() * 2 > near.len()
                {
                    cold.push((y * wu + x) as u32);
                }
            }
        }
    }
    // 平场信号 (扣偏置或黑电平) 供坏点检测与归一共用
    let mut flat_signal: Option<Vec<f32>> = None;
    if let Some(f) = &flat {
        let mut sig = vec![0f32; np];
        for y in 0..hu {
            for x in 0..wu {
                let j = y * wu + x;
                let corr = match &bias {
                    Some(b) => b[j],
                    None => light.black[y & 1][x & 1] as f32,
                };
                sig[j] = f[j] - corr;
            }
        }
        let mut phase_med = [0f32; 4];
        let mut flat_sigma = 0f32;
        for py in 0..2 {
            for px in 0..2 {
                phase_med[py * 2 + px] = phase_median_mad(&sig, wu, hu, py, px).0;
                flat_sigma = flat_sigma.max(phase_hf_sigma(&sig, wu, hu, py, px));
            }
        }
        for y in 0..hu {
            for x in 0..wu {
                let j = y * wu + x;
                let pm = phase_med[(y & 1) * 2 + (x & 1)];
                if pm <= 0.0 {
                    continue;
                }
                let Some(nm) = same_color_neighbor_median(&sig, wu, hu, x, y, None) else {
                    continue;
                };
                // 相对判据外加 sigma 项 (P2): flat1 sigma 119DN 时
                // 0.5*nm 判据把噪声尾判成 67700 个平场坏点;
                // 偏差须同时超过 6*sigma 才算真坏点。
                if nm > 0.2 * pm && sig[j] < 0.5 * nm && nm - sig[j] > 6.0 * flat_sigma {
                    flat_bad.push(j as u32);
                } else if sig[j] > 2.0 * nm && sig[j] - nm > 0.5 * pm && sig[j] - nm > 6.0 * flat_sigma {
                    flat_bad.push(j as u32);
                }
            }
        }
        flat_signal = Some(sig);
    }
    stats.hot_defects = hot.len();
    stats.cold_defects = cold.len();
    stats.flat_defects = flat_bad.len();
    let mut defects: Vec<u32> = hot.into_iter().chain(cold).chain(flat_bad).collect();
    defects.sort_unstable();
    defects.dedup();
    // 超 1%: 像是图样/噪声而非离散坏点, 不修补但摘要明示 (同旧口径)
    stats.defects_rejected = defects.len() * 100 > np;
    let defect_mark: Option<Vec<bool>> = if !stats.defects_rejected && !defects.is_empty() {
        let mut m = vec![false; np];
        for &j in &defects {
            m[j as usize] = true;
        }
        Some(m)
    } else {
        None
    };
    // ---- subtract 平面 ----
    let mut subtract: Option<Vec<f32>> = None;
    if dark_subtract {
        if let Some(d) = dark {
            let mut plane = d;
            if (dark_scale - 1.0).abs() > f32::EPSILON {
                for y in 0..hu {
                    for x in 0..wu {
                        let j = y * wu + x;
                        let base = match &bias {
                            Some(b) => b[j],
                            None => light.black[y & 1][x & 1] as f32,
                        };
                        plane[j] = base + (plane[j] - base) * dark_scale;
                    }
                }
            }
            subtract = Some(plane);
            stats.dark_subtracted = true;
        }
    }
    if subtract.is_none() && bias_subtract {
        if let Some(b) = bias {
            subtract = Some(b);
            stats.bias_subtracted = true;
        }
    }
    if let Some(s) = &subtract {
        for py in 0..2 {
            for px in 0..2 {
                stats.subtract_phase_median[py * 2 + px] = phase_median_mad(s, wu, hu, py, px).0;
            }
        }
    }
    // ---- flat_norm 平面 (原地把 flat_signal 归一) ----
    let mut flat_norm: Option<Vec<f32>> = None;
    if let Some(mut sig) = flat_signal {
        let mut phase_mean = [0f64; 4];
        let mut phase_cnt = [0f64; 4];
        for y in 0..hu {
            for x in 0..wu {
                let j = y * wu + x;
                if defect_mark.as_ref().map_or(false, |m| m[j]) || !sig[j].is_finite() {
                    continue;
                }
                let ph = (y & 1) * 2 + (x & 1);
                phase_mean[ph] += sig[j] as f64;
                phase_cnt[ph] += 1.0;
            }
        }
        for ph in 0..4 {
            if phase_cnt[ph] == 0.0 || phase_mean[ph] / phase_cnt[ph] <= 0.0 {
                return Err(format!(
                    "CFA 平场相位 {} 信号均值非正 ({} DN); 请检查平场曝光是否足够、偏置帧是否匹配, 或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                    ph,
                    if phase_cnt[ph] > 0.0 { phase_mean[ph] / phase_cnt[ph] } else { 0.0 }
                ));
            }
            phase_mean[ph] /= phase_cnt[ph];
            stats.flat_phase_mean_signal[ph] = phase_mean[ph] as f32;
        }
        let mut clamped = 0usize;
        for y in 0..hu {
            for x in 0..wu {
                let j = y * wu + x;
                let ph = (y & 1) * 2 + (x & 1);
                let v = sig[j] as f64 / phase_mean[ph];
                if !v.is_finite() || v < 0.05 || v > 20.0 {
                    clamped += 1;
                }
                sig[j] = if v.is_finite() { v.clamp(0.05, 20.0) as f32 } else { 1.0 };
            }
        }
        stats.flat_clamped = clamped;
        // 角/中心比 (各 5% 边长块均值) 与分位 (抽样)
        let bw = (wu / 20).max(1);
        let bh = (hu / 20).max(1);
        let block_mean = |x0: usize, y0: usize| -> f64 {
            let mut s = 0f64;
            let mut c = 0f64;
            for y in y0..(y0 + bh).min(hu) {
                for x in x0..(x0 + bw).min(wu) {
                    s += sig[y * wu + x] as f64;
                    c += 1.0;
                }
            }
            if c > 0.0 { s / c } else { 0.0 }
        };
        let corners = (block_mean(0, 0)
            + block_mean(wu - bw, 0)
            + block_mean(0, hu - bh)
            + block_mean(wu - bw, hu - bh))
            / 4.0;
        let center = block_mean((wu - bw) / 2, (hu - bh) / 2);
        stats.flat_corner_center = if center > 0.0 { corners / center } else { 0.0 };
        let mut samp: Vec<f32> = sig.iter().step_by(7).copied().collect();
        samp.sort_by(|a, b| a.total_cmp(b));
        if !samp.is_empty() {
            stats.flat_norm_p01 = samp[samp.len() / 100];
            stats.flat_norm_p99 = samp[samp.len() * 99 / 100];
        }
        // flat_norm 图样 sigma 自适应同相位平滑 (P1 叠加项):
        // M31 flat_norm sigma 5.2% 逐像素除法把图样贴回每帧;
        // sigma>1% 时同色 3x3 均值 (步长 2) 压图样, 低频暗角/
        // 尘影大结构保留 (尘影边缘抹宽为代价, 摘要明示)。
        // subtract 平面不平滑 (离线证残差 sigma 变差, DSNU 真校正)。
        let mut fn_sigma = 0f32;
        for py in 0..2 {
            for px in 0..2 {
                fn_sigma = fn_sigma.max(phase_hf_sigma(&sig, wu, hu, py, px));
            }
        }
        stats.flat_norm_sigma = fn_sigma;
        if fn_sigma > 0.01 {
            let src = sig.clone();
            for y in 0..hu {
                for x in 0..wu {
                    // 坏点像素不参与平滑也不被平滑 (其后消毒替代),
                    // 否则冷点把邻域拉低、消毒值偏低。
                    if defect_mark.as_ref().map_or(false, |m| m[y * wu + x]) {
                        continue;
                    }
                    let mut acc = 0f32;
                    let mut cnt = 0f32;
                    for dy in [-2i64, 0, 2] {
                        for dx in [-2i64, 0, 2] {
                            let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                            if xx >= 0 && yy >= 0 && xx < wu as i64 && yy < hu as i64
                                && !defect_mark
                                    .as_ref()
                                    .map_or(false, |m| m[yy as usize * wu + xx as usize])
                            {
                                acc += src[yy as usize * wu + xx as usize];
                                cnt += 1.0;
                            }
                        }
                    }
                    if cnt > 0.0 {
                        sig[y * wu + x] = acc / cnt;
                    }
                }
            }
            stats.flat_smoothed = true;
        }
        stats.has_flat = true;
        flat_norm = Some(sig);
    }
    // ---- 坏点处主帧消毒 ----
    if let Some(mark) = &defect_mark {
        for plane in [&mut subtract, &mut flat_norm] {
            if let Some(s) = plane {
                let repl: Vec<(usize, f32)> = defects
                    .iter()
                    .filter_map(|&j| {
                        let (x, y) = ((j as usize) % wu, (j as usize) / wu);
                        same_color_neighbor_median(s, wu, hu, x, y, Some(mark))
                            .map(|m| (j as usize, m))
                    })
                    .collect();
                for (j, m) in repl {
                    s[j] = m;
                }
            }
        }
    }
    // ---- 守卫警告 (P2/P4): 错选/张数/坏点爆炸/clamp/深角不静默 ----
    {
        let range = (light.white_level - light.black[0][0]) as f32;
        if stats.dark_subtracted || stats.bias_subtracted {
            let worst = (0..4)
                .map(|ph| {
                    stats.subtract_phase_median[ph]
                        - light.black[ph / 2][ph % 2] as f32
                })
                .fold(f32::MIN, f32::max);
            if range > 0.0 && worst > 0.02 * range {
                stats.warnings.push(format!(
                    "校准警告: subtract 基底中位高出黑电平 {:.0} DN (>{:.0} DN), 暗场/偏置帧可能选错 (如选成平场/亮场或已饱和), 请检查校准帧",
                    worst,
                    0.02 * range
                ));
            }
        }
        if stats.has_flat && stats.flat_corner_center < 0.80 {
            stats.warnings.push(format!(
                "平场警告: 平场角/中心={:.3} (<0.80), 角衰减过深, 可能与亮场暗角不一致致角部过校正, 请确认平场光源/几何与拍摄一致",
                stats.flat_corner_center
            ));
        }
        for (what, n) in [
            ("暗场", stats.dark_frames),
            ("偏置", stats.bias_frames),
            ("平场", stats.flat_frames),
        ] {
            if n == 1 || n == 2 {
                stats.warnings.push(format!(
                    "校准警告: {}只有 {} 张, 主帧图样噪声大, 建议至少 8 张同条件校准帧",
                    what, n
                ));
            }
        }
        let total_def = stats.hot_defects + stats.cold_defects + stats.flat_defects;
        if total_def > 20_000 {
            stats.warnings.push(format!(
                "校准警告: 坏点总数 {} 个异常多, 可能是校准帧张数不足/噪声过大而非真坏点, 请增加校准帧或检查帧组",
                total_def
            ));
        }
        if stats.flat_clamped > 1_000 {
            stats.warnings.push(format!(
                "校准警告: 平场归一钳制 {} 个像素异常多, 平场可能选错或曝光异常, 请检查平场帧",
                stats.flat_clamped
            ));
        }
    }
    let cal = CfaCalib {
        sensor_w: w,
        sensor_h: h,
        cfa_ch: light.cfa_ch,
        black: light.black,
        subtract,
        flat_norm,
        stats,
        detect_no_subtract: std::sync::atomic::AtomicBool::new(false),
    };
    let defects_out = if cal.stats.defects_rejected || defects.is_empty() {
        None
    } else {
        Some(std::sync::Arc::new(defects))
    };
    Ok((cal, defects_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常数平面 + 逐像素偏移的假帧源。
    struct Fake {
        w: i32,
        h: i32,
        n: i32,
        base: f32,
        hot: Option<(i32, i32, f32)>,
        vig: bool,
    }
    impl LinearSource for Fake {
        fn count(&self) -> i32 { self.n }
        fn width(&self) -> i32 { self.w }
        fn height(&self) -> i32 { self.h }
        fn is_raw(&self, _: i32) -> bool { true }
        fn begin_frame(&mut self, _: i32) -> LRes<()> { Ok(()) }
        fn begin_band_frame(&mut self, _: i32, _: i32, _: i32) -> LRes<()> { Ok(()) }
        fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
            for y in y0..y1 {
                for x in 0..self.w {
                    let i = ((y - y0) * self.w + x) as usize;
                    let mut v = self.base;
                    if self.vig {
                        // 中心 1.0, 边缘 0.6 的暗角
                        let dx = (x as f32 - self.w as f32 / 2.0) / (self.w as f32 / 2.0);
                        let dy = (y as f32 - self.h as f32 / 2.0) / (self.h as f32 / 2.0);
                        v *= 1.0 - 0.4 * (dx * dx + dy * dy) / 2.0;
                    }
                    if let Some((hx, hy, hv)) = self.hot {
                        if hx == x && hy == y {
                            v += hv;
                        }
                    }
                    r[i] = v;
                    g[i] = v;
                    b[i] = v;
                }
            }
            Ok(())
        }
        fn end_frame(&mut self) {}
    }

    #[test]
    fn repair_uses_same_color_neighbours_and_region_matches_full() {
        let (w, h) = (16u32, 12u32);
        let full: Vec<u16> = (0..h)
            .flat_map(|y| (0..w).map(move |x| if (x + y) % 2 == 0 { 100 } else { 300 }))
            .collect();
        let list = vec![5 * w + 6, 5 * w + 8];
        let mut a = full.clone();
        for &i in &list {
            a[i as usize] = 1023;
        }
        let mut region: Vec<u16> = (2..10).flat_map(|y| a[(y * w + 3) as usize..(y * w + 13) as usize].to_vec()).collect();
        repair_defects(&mut a, &list, w as i32, 0, 0, w as i32);
        assert_eq!(a, full);
        repair_defects(&mut region, &list, w as i32, 3, 2, 10);
        let want: Vec<u16> = (2..10).flat_map(|y| full[(y * w + 3) as usize..(y * w + 13) as usize].to_vec()).collect();
        assert_eq!(region, want);
    }

    #[test]
    fn defects_accept_orientation_swapped_dark() {
        // M42 实测: 暗场竖拍 (display 互换) 亮场横拍, 传感器同尺寸应放行
        let (w, h) = (64i32, 48i32);
        let mk = |dw: i32, dh: i32| crate::dng::Probe {
            supported: true, reason: None, width: w, height: h, orientation: 8,
            display_width: dw, display_height: dh, compression: 0, bits_per_sample: 14,
            cfa_ch: [[0, 1], [1, 2]], black: [[2048.0; 2]; 2], white_level: 15360.0,
            neutral: [1.0; 3], color_matrix1: [[0.0; 3]; 3], chunks: Vec::new(),
            ljpeg_nf: 0, ljpeg_prec: 0, little_endian: true, lens_note: String::new(),
            gain_maps: Default::default(),
        };
        let frame = |hot: bool| {
            let mut b = vec![2048u16; (w * h) as usize];
            if hot { b[(20 * w + 10) as usize] = 12000; }
            b
        };
        let d = find_defects_with(4, w, h, |_| Ok((mk(h, w), frame(true)))).unwrap();
        assert!(d.list.contains(&((20 * w + 10) as u32)), "{:?}", d.list);
        // 真正不同传感器尺寸仍拒绝
        let bad = find_defects_with(1, w, h, |_| {
            let mut p = mk(32, 24); p.width = 32; p.height = 24;
            Ok((p, vec![2048u16; 32 * 24]))
        });
        assert!(bad.is_err());
    }

    #[test]
    fn reorient_master_matches_apply_orientation_both_ways() {
        // 传感器 4x3; 任意校准方向 -> 任意亮场方向, 与先旋回传感器
        // 再 apply_orientation 的参考结果逐像素等值 (含同尺寸 3->1)。
        let (w, h) = (4i32, 3i32);
        let sensor: Vec<f32> = (0..(w * h)).map(|i| i as f32).collect();
        let planes_of = |rgb: &[f32]| [
            (0..(w * h) as usize).map(|i| rgb[i * 3]).collect::<Vec<_>>(),
            (0..(w * h) as usize).map(|i| rgb[i * 3 + 1]).collect::<Vec<_>>(),
            (0..(w * h) as usize).map(|i| rgb[i * 3 + 2]).collect::<Vec<_>>(),
        ];
        let mut rgb = vec![0f32; (w * h * 3) as usize];
        for i in 0..(w * h) as usize {
            rgb[i * 3] = sensor[i];
            rgb[i * 3 + 1] = sensor[i] + 100.0;
            rgb[i * 3 + 2] = sensor[i] + 200.0;
        }
        for from in 1..=8 {
            let disp = crate::dng::apply_orientation(&rgb, w, h, from);
            let (dw, dh) = if from >= 5 { (h, w) } else { (w, h) };
            for to in 1..=8 {
                let want = planes_of(&crate::dng::apply_orientation(&rgb, w, h, to));
                let got = reorient_master(planes_of(&disp), dw, dh, from, to);
                assert_eq!(got[0], want[0], "from {from} to {to}");
                assert_eq!(got[1], want[1], "from {from} to {to}");
                assert_eq!(got[2], want[2], "from {from} to {to}");
            }
        }
    }

    #[test]
    fn dark_removes_hot_pixel_and_keeps_signal() {
        let (w, h) = (64, 48);
        let mut dark = Fake { w, h, n: 4, base: 0.01, hot: Some((10, 20, 0.5)), vig: false };
        let m = master_mean(&mut dark, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        cal.set_dark(&m);
        let light = Fake { w, h, n: 1, base: 0.05, hot: Some((10, 20, 0.5)), vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let (mut r, mut g, mut b) = (vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        // 热点被扣掉; 普通像素保持 0.05 (基底 0.01 不扣, 避免过度压低背景)
        assert!((r[(20 * w + 10) as usize] - 0.05).abs() < 2e-3, "{}", r[(20 * w + 10) as usize]);
        assert!((r[0] - 0.05).abs() < 2e-3, "{}", r[0]);
    }

    #[test]
    fn noisy_dark_is_not_subtracted_but_hot_pixel_is() {
        struct Noisy {
            w: i32,
            h: i32,
            n: i32,
            k: u64,
        }
        impl LinearSource for Noisy {
            fn count(&self) -> i32 { self.n }
            fn width(&self) -> i32 { self.w }
            fn height(&self) -> i32 { self.h }
            fn is_raw(&self, _: i32) -> bool { true }
            fn begin_frame(&mut self, i: i32) -> LRes<()> { self.k = i as u64 * 7919 + 13; Ok(()) }
            fn begin_band_frame(&mut self, _: i32, _: i32, _: i32) -> LRes<()> { Ok(()) }
            fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
                for y in y0..y1 {
                    for x in 0..self.w {
                        let i = ((y - y0) * self.w + x) as usize;
                        // 均值 0.01, σ≈0.01 的近似噪声 (12 个均匀数之和)
                        let mut acc = 0f32;
                        for t in 0..12u64 {
                            let mut z = self.k ^ ((y as u64) << 20) ^ ((x as u64) << 3) ^ t.wrapping_mul(0x9E3779B97F4A7C15);
                            z = z.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                            z ^= z >> 29;
                            z = z.wrapping_mul(0xBF58476D1CE4E5B9);
                            acc += ((z >> 40) as f32) / (1u64 << 24) as f32;
                        }
                        let mut v = 0.01 + (acc - 6.0) * 0.01;
                        if x == 20 && y == 20 {
                            v += 0.5;
                        }
                        let v = v.max(0.0);
                        r[i] = v;
                        g[i] = v;
                        b[i] = v;
                    }
                }
                Ok(())
            }
            fn end_frame(&mut self) {}
        }
        let (w, h) = (96, 80);
        let mut d = Noisy { w, h, n: 10, k: 0 };
        let m = master_mean(&mut d, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        let (_base, _thr, kept) = cal.set_dark(&m);
        // 噪声主帧: 保留像素应极少 (≪ 1%); 热点必在其中
        let total = (w * h) as usize;
        assert!(kept[0] >= 1, "热点未保留");
        assert!(kept[0] * 100 < total, "保留像素过多: {} / {}", kept[0], total);
    }

    #[test]
    fn dark_full_subtracts_base_and_glow_pattern() {
        // 稠密辉光图样: set_dark 判无效, set_dark_full 整幅扣除
        let (w, h) = (100, 100);
        let n = (w * h) as usize;
        let mut m = [vec![0.01f32; n], vec![0.01f32; n], vec![0.01f32; n]];
        for c in 0..3 { for i in 0..n { if i % 20 == 0 { m[c][i] = 0.2; } } }
        let mut cal = Calib::empty(w, h);
        let base = cal.set_dark_full(&m, 1.0);
        assert!(cal.has_dark());
        assert!((base[0] - 0.01).abs() < 1e-6);
        let light = Fake { w, h, n: 1, base: 0.05, hot: Some((0, 0, 0.19)), vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        // 普通像素 0.05-0.01=0.04; 辉光像素 (0.05+0.19)-0.20=0.04
        assert!((r[1] - 0.04).abs() < 2e-3, "{}", r[1]);
        assert!((r[0] - 0.04).abs() < 2e-3, "{}", r[0]);
        // scale=0.5 只扣一半
        let mut cal2 = Calib::empty(w, h);
        cal2.set_dark_full(&m, 0.5);
        let light2 = Fake { w, h, n: 1, base: 0.05, hot: None, vig: false };
        let mut cs2 = CalibSource::new(Box::new(light2), Arc::new(cal2));
        cs2.begin_frame(0).unwrap();
        cs2.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        assert!((r[1] - 0.045).abs() < 2e-3, "{}", r[1]);
    }

    #[test]
    fn dense_excess_dark_is_rejected() {
        let (w, h) = (100, 100);
        let n = (w * h) as usize;
        // 5% 的像素高出基底很多 (非离散热点): 应判无效
        let mut m = [vec![0.01f32; n], vec![0.01f32; n], vec![0.01f32; n]];
        for c in 0..3 {
            for i in 0..n {
                if i % 20 == 0 {
                    m[c][i] = 0.2;
                }
            }
        }
        let mut cal = Calib::empty(w, h);
        let (_b, _t, kept) = cal.set_dark(&m);
        assert!(kept[0] > 0);
        assert!(!cal.has_dark(), "占比过高应判无效");
    }

    #[test]
    fn flat_divides_out_vignette() {
        let (w, h) = (768, 576);
        let mut flat = Fake { w, h, n: 3, base: 1.0, hot: None, vig: true };
        let fm = master_mean(&mut flat, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        cal.set_flat(&fm, None);
        let light = Fake { w, h, n: 1, base: 0.2, hot: None, vig: true };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let n = (w * h) as usize;
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        let center = r[((h / 2) * w + w / 2) as usize];
        let corner = r[0];
        let before = 0.6f32; // 角/中心 暗角比 (约)
        assert!((corner / center - 1.0).abs() < 0.04, "校正后角/心={}", corner / center);
        assert!(before < 0.7);
    }

    #[test]
    fn robust_master_rejects_transient_calibration_spike() {
        struct Burst { frame: i32 }
        impl LinearSource for Burst {
            fn count(&self) -> i32 { 5 }
            fn width(&self) -> i32 { 8 }
            fn height(&self) -> i32 { 4 }
            fn is_raw(&self, _: i32) -> bool { true }
            fn begin_frame(&mut self, i: i32) -> LRes<()> { self.frame = i; Ok(()) }
            fn begin_band_frame(&mut self, i: i32, _: i32, _: i32) -> LRes<()> { self.frame = i; Ok(()) }
            fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
                for y in y0..y1 { for x in 0..8 {
                    let i = ((y-y0)*8+x) as usize;
                    let mut v = 0.02 + self.frame as f32 * 0.0001;
                    if self.frame == 4 && x == 3 && y == 2 { v += 0.8; }
                    r[i]=v; g[i]=v; b[i]=v;
                }}
                Ok(())
            }
            fn end_frame(&mut self) {}
        }
        let mut src = Burst { frame: 0 };
        let m = master_robust_mean(&mut src, 8, 4).unwrap();
        let normal = m[0][0];
        let spike = m[0][2*8+3];
        assert!((normal - 0.0202).abs() < 0.0002, "normal={normal}");
        assert!((spike - normal).abs() < 0.0002, "transient spike leaked: {spike} vs {normal}");
    }

    #[test]
    fn robust_master_falls_back_for_two_frames() {
        let (w, h) = (8, 4);
        let mut src = Fake { w, h, n: 2, base: 0.1, hot: None, vig: false };
        let m = master_robust_mean(&mut src, w, h).unwrap();
        assert!((m[0][0] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn invalid_flat_samples_fall_back_to_neutral_gain() {
        let (w, h) = (32, 24);
        let n = (w * h) as usize;
        let flat = [vec![f32::NAN; n], vec![f32::INFINITY; n], vec![-1.0; n]];
        let mut cal = Calib::empty(w, h);
        cal.set_flat(&flat, None);
        let light = Fake { w, h, n: 1, base: 0.25, hot: None, vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let mut r = vec![0.0; n]; let mut g = vec![0.0; n]; let mut b = vec![0.0; n];
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        assert!(r.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        assert!(g.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        assert!(b.iter().all(|v| (*v - 0.25).abs() < 1e-6));
    }

    #[test]
    fn size_mismatch_is_rejected() {
        let mut d = Fake { w: 10, h: 10, n: 1, base: 0.0, hot: None, vig: false };
        assert!(master_mean(&mut d, 20, 10).is_err());
    }
    fn cfa_probe(w: i32, h: i32) -> crate::dng::Probe {
        crate::dng::Probe {
            supported: true, reason: None, width: w, height: h, orientation: 1,
            display_width: w, display_height: h, compression: 0, bits_per_sample: 14,
            cfa_ch: [[0, 1], [1, 2]], black: [[100.0; 2]; 2], white_level: 16100.0,
            neutral: [1.0; 3], color_matrix1: [[0.0; 3]; 3], chunks: Vec::new(),
            ljpeg_nf: 0, ljpeg_prec: 0, little_endian: true, lens_note: String::new(),
            gain_maps: Default::default(),
        }
    }

    #[test]
    fn cfa_dark_bias_flat_exact_and_defects() {
        let (w, h) = (64i32, 48i32);
        let (wu, hu) = (w as usize, h as usize);
        let np = wu * hu;
        let probe = cfa_probe(w, h);
        let bias = vec![120f32; np];
        let mut dark = vec![170f32; np];
        let hot = 20 * wu + 10;
        dark[hot] = 5000.0;
        // 平场增益径向暗角 (中心 1.0, 角约 0.5), 一颗冷点
        let gain = |x: usize, y: usize| {
            let dx = (x as f32 - wu as f32 / 2.0) / (wu as f32 / 2.0);
            let dy = (y as f32 - hu as f32 / 2.0) / (hu as f32 / 2.0);
            1.0 - 0.25 * (dx * dx + dy * dy)
        };
        let mut flat: Vec<f32> = (0..np)
            .map(|j| 120.0 + 4000.0 * gain(j % wu, j / wu))
            .collect();
        let cold = 30 * wu + 40;
        flat[cold] = 130.0;
        let (cal, defects) = build_cfa(
            Some(dark), Some(bias), Some(flat), (8, 8, 8), &probe, true, true, 1.0,
        ).unwrap();
        assert!(cal.stats.dark_subtracted && !cal.stats.bias_subtracted);
        assert!(cal.stats.hot_defects >= 1, "hot={}", cal.stats.hot_defects);
        assert!(cal.stats.flat_defects >= 1, "flat={}", cal.stats.flat_defects);
        let defects = defects.expect("defects");
        assert!(defects.contains(&(hot as u32)));
        assert!(defects.contains(&(cold as u32)));
        assert!(cal.stats.flat_corner_center < 0.85, "corner/center={}", cal.stats.flat_corner_center);
        // 亮场: DN = dark + 2000*gain (热点处另加尖峰, 先修补)
        let mut light: Vec<u16> = (0..np)
            .map(|j| (170.0 + 2000.0 * gain(j % wu, j / wu)).round() as u16)
            .collect();
        light[hot] = 12000;
        repair_defects(&mut light, &defects, w, 0, 0, w);
        let out = cal.apply_region(&light, 0, 0, w, &probe).unwrap();
        // 校准后信号 = 2000*gain / (gain/phase_mean) = 2000*phase_mean
        let phase_mean_gain = (0..np)
            .filter(|j| (j / wu) % 2 == 0 && (j % wu) % 2 == 0)
            .map(|j| gain(j % wu, j / wu) as f64)
            .sum::<f64>()
            / ((wu / 2) * (hu / 2)) as f64;
        let expect = 100.0 + 2000.0 * phase_mean_gain;
        for &(x, y) in &[(2usize, 2usize), (32, 24), (60, 44), (10, 20), (40, 30)] {
            let v = out[y * wu + x] as f64;
            assert!((v - expect).abs() < 40.0, "({x},{y}) stored={v} expect={expect}");
        }
        // 区域应用与整帧裁切逐值一致
        let region: Vec<u16> = (10..30)
            .flat_map(|y| light[y * wu + 8..y * wu + 40].to_vec())
            .collect();
        let rout = cal.apply_region(&region, 8, 10, 32, &probe).unwrap();
        for r in 0..20usize {
            for c in 0..32usize {
                assert_eq!(rout[r * 32 + c], out[(10 + r) * wu + 8 + c]);
            }
        }
    }

    #[test]
    fn cfa_dark_not_subtracted_without_opt_in_bias_is() {
        let (w, h) = (32i32, 24i32);
        let np = (w * h) as usize;
        let probe = cfa_probe(w, h);
        let (cal, _) = build_cfa(
            Some(vec![500f32; np]), Some(vec![120f32; np]), None,
            (4, 4, 0), &probe, false, true, 1.0,
        ).unwrap();
        assert!(!cal.stats.dark_subtracted && cal.stats.bias_subtracted);
        let light = vec![1120u16; np];
        let out = cal.apply_region(&light, 0, 0, w, &probe).unwrap();
        // (1120-120)=1000 信号, stored=black+1000; 负残差保留
        assert!((out[0] - 1100.0).abs() < 1e-3);
        let dark_light = vec![20u16; np];
        let out = cal.apply_region(&dark_light, 0, 0, w, &probe).unwrap();
        assert!(out[0] < 100.0, "负残差应保留低于黑电平: {}", out[0]);
    }

    #[test]
    fn cfa_apply_uses_decoded_probe_black() {
        // 相机 RAW 构建期探针黑电平为 0、解码探针为真值时,
        // 存储偏移须按解码探针, 否则去马赛克扣黑后 tap 负偏
        // (M42 Canon 子集 R/B 塌零实测)。
        let (w, h) = (32i32, 24i32);
        let np = (w * h) as usize;
        let mut build_probe = cfa_probe(w, h);
        build_probe.black = [[0.0; 2]; 2];
        let (cal, _) = build_cfa(
            None, Some(vec![120f32; np]), None, (0, 4, 0), &build_probe, false, true, 1.0,
        ).unwrap();
        let decoded = cfa_probe(w, h); // black=100
        let out = cal.apply_region(&vec![1120u16; np], 0, 0, w, &decoded).unwrap();
        assert!((out[0] - 1100.0).abs() < 1e-3, "stored={}", out[0]);
    }

    #[test]
    fn cfa_flat_nonpositive_signal_errors() {
        let (w, h) = (32i32, 24i32);
        let np = (w * h) as usize;
        let probe = cfa_probe(w, h);
        let r = build_cfa(
            None, Some(vec![120f32; np]), Some(vec![120f32; np]),
            (0, 4, 4), &probe, false, true, 1.0,
        );
        assert!(r.is_err());
    }

    #[test]
    fn cfa_master_trimmed_and_geometry_checked() {
        let (w, h) = (16i32, 12i32);
        let np = (w * h) as usize;
        // 6 帧: 基值 1000, 一帧宇宙线 15000, 一帧低异常 0
        let (m, _) = master_cfa_with(6, w, h, [[0, 1], [1, 2]], "暗场", |i| {
            let mut b = vec![1000u16; np];
            if i == 0 { b[5] = 15000; }
            if i == 1 { b[5] = 0; }
            Ok((cfa_probe(w, h), b))
        }).unwrap();
        assert!((m[5] - 1000.0).abs() < 1e-3, "trimmed={}", m[5]);
        // 尺寸不一致明确报错
        let bad = master_cfa_with(1, w, h, [[0, 1], [1, 2]], "暗场", |_| {
            Ok((cfa_probe(8, 12), vec![0u16; 96]))
        });
        assert!(bad.is_err());
        // 相位不一致明确报错
        let bad2 = master_cfa_with(1, w, h, [[0, 1], [1, 2]], "暗场", |_| {
            let mut p = cfa_probe(w, h);
            p.cfa_ch = [[1, 0], [2, 1]];
            Ok((p, vec![0u16; np]))
        });
        assert!(bad2.is_err());
    }

    #[test]
    fn master_cfa_n34_symmetric_unbiased() {
        // P3: n=3 中位数、n=4 对称截尾, 不再只去最大偏低
        let (w, h) = (8i32, 6i32);
        let np = (w * h) as usize;
        let vals3 = [100u16, 102, 104];
        let (m, _) = master_cfa_with(3, w, h, [[0, 1], [1, 2]], "暗场", |i| {
            Ok((cfa_probe(w, h), vec![vals3[i]; np]))
        }).unwrap();
        assert!((m[0] - 102.0).abs() < 1e-3, "n3={}", m[0]);
        let vals4 = [100u16, 102, 104, 106];
        let (m, _) = master_cfa_with(4, w, h, [[0, 1], [1, 2]], "暗场", |i| {
            Ok((cfa_probe(w, h), vec![vals4[i]; np]))
        }).unwrap();
        assert!((m[0] - 103.0).abs() < 1e-3, "n4={}", m[0]);
    }

    #[test]
    fn defect_threshold_adapts_to_master_sigma() {
        // P2: 高 sigma 主帧 (单帧口径) 坏点不爆炸
        let (w, h) = (256i32, 192i32);
        let (wu, hu) = (w as usize, h as usize);
        let np = wu * hu;
        let probe = cfa_probe(w, h);
        // 确定性伪噪声 sigma 约 30 DN (均匀分布 +-52)
        let mut seed = 0x12345678u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 9) % 105) as f32 - 52.0
        };
        let dark: Vec<f32> = (0..np).map(|_| 200.0 + rnd()).collect();
        let (cal, _) = build_cfa(
            Some(dark), None, None, (1, 0, 0), &probe, true, true, 1.0,
        ).unwrap();
        let total = cal.stats.hot_defects + cal.stats.cold_defects;
        assert!(total < np / 1000, "defects={total} np={np} sigma={}", cal.stats.subtract_sigma);
        // 张数警告触发 (dark 1 张)
        assert!(cal.stats.warnings.iter().any(|w| w.contains("只有 1 张")), "{:?}", cal.stats.warnings);
    }

    #[test]
    fn guards_flat_deep_corner_and_subtract_misselect_warn() {
        // P4: 深角平场 cc<0.80 警告; subtract 基底异常高警告
        let (w, h) = (64i32, 48i32);
        let (wu, hu) = (w as usize, h as usize);
        let np = wu * hu;
        let probe = cfa_probe(w, h); // black=100 white=16100 range=16000
        let bias = vec![120f32; np];
        // 平场角/中心 0.5: 中心信号 4000, 角 2000
        let flat: Vec<f32> = (0..np).map(|j| {
            let (x, y) = (j % wu, j / wu);
            let dx = (x as f32 - wu as f32 / 2.0) / (wu as f32 / 2.0);
            let dy = (y as f32 - hu as f32 / 2.0) / (hu as f32 / 2.0);
            120.0 + 4000.0 * (1.0 - 0.25 * (dx * dx + dy * dy))
        }).collect();
        let (cal, _) = build_cfa(
            None, Some(bias.clone()), Some(flat), (0, 8, 8), &probe, false, true, 1.0,
        ).unwrap();
        assert!(cal.stats.warnings.iter().any(|w| w.contains("角/中心")), "{:?}", cal.stats.warnings);
        // dark 选成平场量级: 基底中位 3000, 高出黑电平 2900 > 0.02*16000=320
        let (cal, _) = build_cfa(
            Some(vec![3000f32; np]), Some(bias), None, (8, 8, 0), &probe, true, true, 1.0,
        ).unwrap();
        assert!(cal.stats.warnings.iter().any(|w| w.contains("subtract 基底")), "{:?}", cal.stats.warnings);
    }

    #[test]
    fn detect_mode_skips_subtract_keeps_flat() {
        // P1: 检测相位不减 subtract 只除平场; 累积相位全校准
        let (w, h) = (32i32, 24i32);
        let np = (w * h) as usize;
        let probe = cfa_probe(w, h);
        let (cal, _) = build_cfa(
            Some(vec![500f32; np]), Some(vec![120f32; np]),
            Some(vec![4120f32; np]), (8, 8, 8), &probe, true, true, 1.0,
        ).unwrap();
        let light = vec![1500u16; np];
        let full = cal.apply_region(&light, 0, 0, w, &probe).unwrap();
        // 全校准: (1500-500)/1.0=1000, stored=1100
        assert!((full[0] - 1100.0).abs() < 1e-3, "full={}", full[0]);
        cal.set_detect_mode(true);
        let det = cal.apply_region(&light, 0, 0, w, &probe).unwrap();
        // 检测: (1500-100)/1.0=1400, stored=1500
        assert!((det[0] - 1500.0).abs() < 1e-3, "det={}", det[0]);
        cal.set_detect_mode(false);
        let again = cal.apply_region(&light, 0, 0, w, &probe).unwrap();
        assert_eq!(again, full);
    }

    #[test]
    fn bias_subtract_can_be_disabled() {
        let (w, h) = (32i32, 24i32);
        let np = (w * h) as usize;
        let probe = cfa_probe(w, h);
        let (cal, _) = build_cfa(
            None, Some(vec![120f32; np]), Some(vec![4120f32; np]),
            (0, 8, 8), &probe, false, false, 1.0,
        ).unwrap();
        assert!(!cal.stats.bias_subtracted);
        let out = cal.apply_region(&vec![1500u16; np], 0, 0, w, &probe).unwrap();
        assert!((out[0] - 1500.0).abs() < 1e-3, "stored={}", out[0]);
    }

    #[test]
    fn legacy_flat_all_invalid_stats() {
        // P5: 全黑平场 valid_frac=0, flat 不启用
        let (w, h) = (32i32, 24i32);
        let n = (w * h) as usize;
        let mut cal = Calib::empty(w, h);
        let st = cal.set_flat(&[vec![0f32; n], vec![0f32; n], vec![0f32; n]], None);
        assert_eq!(st.valid_frac, 0.0);
        assert!(st.corner_center.is_none());
        assert!(!cal.has_flat());
    }
}
