//! 帧质量评估 / 逐帧背景归一化 / 自动剔帧 / 质量权重 (纯函数, 不碰 BandStore)。
//!
//! 数据来源: 检测相位里每帧的代理图 (`Proxy`)。检测相位本来就要读整帧并
//! 建代理, 这里只多做几项 O(代理像素) 的统计, 不增加解码次数。
//!
//! 度量:
//! - `stars`  : 检测到的星点数 (云遮/失焦时骤降)
//! - `fwhm`   : 亮星二阶矩宽度中位数 (代理分辨率 px; 抖动/失焦时变大)
//! - `noise`  : 检测器稳健 σ (代理灰度域, 仅供报告)
//! - `cells`  : QG_X×QG_Y 格、每格每通道的线性背景中位数 (抗星点), 供背景归一化
//!
//! 全部决策逻辑 (剔帧阈值、权重、偏移) 集中在 `plan`, 便于单测与调参。

use crate::detector::Star;

pub const QG_X: i32 = 16;
pub const QG_Y: i32 = 12;

#[derive(Clone, Debug, Default)]
pub struct FrameQuality {
    pub stars: i32,
    pub fwhm: f32,
    pub noise: f32,
    /// 未饱和亮星的孔径光度中位数 (原始线性代理域, 未做背景归一化/伽马), 用于混合曝光匹配。
    pub star_flux: f32,
    pub cells: Vec<[f32; 3]>,
}

fn median_f32(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    v[mid]
}

/// 单颗星的自适应高斯加权矩宽度 σ (代理分辨率 px); 无法估计时返回 None。
///
/// 为什么不用"减背景后截 0 的矩": 实机 66 帧读数恒为 8.5–9.4 px, 恰等于
/// 13×13 窗内纯噪声均匀分布的矩宽 (σ=√((13²-1)/12/1)=3.74 → FWHM 8.8):
/// 截 0 后的背景噪声被 r² 加权, 完全淹没星点信号, 对失焦没有分辨力。
/// 这里改为: 不截 0 (噪声零均值, 不产生偏置) + 高斯窗加权, 窗宽随估计收敛;
/// 对高斯星, 加权矩 σm² = σ²σw²/(σ²+σw²), 反解 σ² = 1/(1/σm² − 1/σw²)。
fn star_sigma(gray: &[f32], pw: i32, ix: i32, iy: i32, bg: f32) -> Option<f64> {
    const HALF: i32 = 6;
    let mut sw_win = 2.0f64; // 高斯窗 σ, 迭代收敛到星点 σ
    let (mut cx, mut cy) = (0f64, 0f64);
    let mut sigma = sw_win;
    for _ in 0..8 {
        let inv2 = 1.0 / (2.0 * sw_win * sw_win);
        let (mut sw, mut sx, mut sy) = (0f64, 0f64, 0f64);
        for dy in -HALF..=HALF {
            for dx in -HALF..=HALF {
                let rx = dx as f64 - cx;
                let ry = dy as f64 - cy;
                let wgt = (-(rx * rx + ry * ry) * inv2).exp();
                let v = (gray[((iy + dy) * pw + (ix + dx)) as usize] - bg) as f64 * wgt;
                sw += v;
                sx += v * (dx as f64);
                sy += v * (dy as f64);
            }
        }
        if sw <= 1e-6 {
            return None;
        }
        cx = (sx / sw).clamp(-2.0, 2.0);
        cy = (sy / sw).clamp(-2.0, 2.0);
        let (mut m2, mut w2) = (0f64, 0f64);
        for dy in -HALF..=HALF {
            for dx in -HALF..=HALF {
                let rx = dx as f64 - cx;
                let ry = dy as f64 - cy;
                let r2 = rx * rx + ry * ry;
                let wgt = (-r2 * inv2).exp();
                let v = (gray[((iy + dy) * pw + (ix + dx)) as usize] - bg) as f64 * wgt;
                m2 += v * r2;
                w2 += v;
            }
        }
        if w2 <= 1e-6 {
            return None;
        }
        let sm2 = m2 / w2 / 2.0; // 每轴方差 (已含窗口收缩)
        let sw2 = sw_win * sw_win;
        sigma = if sm2 > 1e-9 && sm2 < sw2 * 0.98 {
            (1.0 / (1.0 / sm2 - 1.0 / sw2)).sqrt()
        } else {
            sw_win * 1.5 // 比窗还宽: 放大窗再试
        };
        sigma = sigma.clamp(0.3, 4.0);
        let next = sigma.clamp(0.8, 3.5);
        if (next - sw_win).abs() < 0.02 {
            break;
        }
        sw_win = next;
    }
    // 像素积分带来的加性方差 1/12 (半尺寸代理上星点 σ≈0.65 px, 该项占 ~20%,
    // 不扣除会把相对宽度压缩, 1.6× 的失焦只读到 ~1.45×)。
    let sigma = (sigma * sigma - 1.0 / 12.0).max(0.09).sqrt();
    if sigma.is_finite() && sigma > 0.0 {
        Some(sigma)
    } else {
        None
    }
}

/// 亮星宽度中位数 (FWHM = 2.3548σ), 代理分辨率 px。
/// 有效样本 < 8 时返回 0 (表示无法估计)。
fn region_is_valid(mask: Option<&[u8]>, pw: i32, x: i32, y: i32, radius: i32) -> bool {
    let Some(mask) = mask else { return true; };
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let i = ((y + dy) * pw + x + dx) as usize;
            if mask.get(i).copied().unwrap_or(0) == 0 { return false; }
        }
    }
    true
}

pub fn measure_fwhm(gray: &[f32], pw: i32, ph: i32, stars: &[Star]) -> f32 {
    measure_fwhm_masked(gray, pw, ph, stars, None)
}

fn measure_fwhm_masked(gray: &[f32], pw: i32, ph: i32, stars: &[Star], valid: Option<&[u8]>) -> f32 {
    const RING: i32 = 8; // 背景环 (切比雪夫距离)
    if pw < 20 || ph < 20 {
        return 0.0;
    }
    let Some(expected) = (pw as usize).checked_mul(ph as usize) else {
        return 0.0;
    };
    if gray.len() < expected {
        return 0.0;
    }
    let mut order: Vec<usize> = (0..stars.len()).collect();
    order.sort_by(|&a, &b| stars[b].value.total_cmp(&stars[a].value));
    let mut widths: Vec<f32> = Vec::new();
    for &si in order.iter() {
        if widths.len() >= 80 {
            break;
        }
        let s = &stars[si];
        if !s.x.is_finite() || !s.y.is_finite() || !s.value.is_finite() || !s.peak.is_finite() {
            continue;
        }
        let ix = s.x.round() as i32;
        let iy = s.y.round() as i32;
        if ix < RING || iy < RING || ix >= pw - RING - 1 || iy >= ph - RING - 1 {
            continue;
        }
        if s.peak >= 250.0 {
            continue; // 饱和 (代理灰度钳在 255)
        }
        // FWHM 使用中心与背景环; 任一采样区缺失时整颗星不参与估计。
        if !region_is_valid(valid, pw, ix, iy, RING) { continue; }
        let mut ring: Vec<f32> = Vec::with_capacity(64);
        for dy in -RING..=RING {
            for dx in -RING..=RING {
                if dx.abs().max(dy.abs()) == RING {
                    ring.push(gray[((iy + dy) * pw + (ix + dx)) as usize]);
                }
            }
        }
        let bg = median_f32(&mut ring);
        if !bg.is_finite() { continue; }
        if let Some(sg) = star_sigma(gray, pw, ix, iy, bg) {
            let fwhm = (2.3548 * sg) as f32;
            if fwhm.is_finite() && fwhm > 0.0 {
                widths.push(fwhm);
            }
        }
    }
    if widths.len() < 8 {
        return 0.0;
    }
    median_f32(&mut widths)
}

/// 对单颗星做局部背景扣除的线性孔径光度。
///
/// 使用未做背景曝光归一化和伽马的线性代理，固定 3.5px 孔径、5–7.5px
/// 背景环。接近 RAW/JPEG 剪切的星点不参与曝光估计。代理尺寸固定上限 2048px，
/// 因而该孔径在不同分辨率输入间保持一致，避免全分辨率像素数改变光度标尺。
fn aperture_flux(
    linear: &[f32],
    saturated_mask: &[u8],
    pw: i32,
    ph: i32,
    star: &Star,
    valid: Option<&[u8]>,
) -> Option<f32> {
    const AP_R2: f32 = 3.5 * 3.5;
    const BG_IN_R2: f32 = 5.0 * 5.0;
    const BG_OUT_R2: f32 = 7.5 * 7.5;
    if pw < 20 || ph < 20 || !star.x.is_finite() || !star.y.is_finite() {
        return None;
    }
    let expected = (pw as usize).checked_mul(ph as usize)?;
    if linear.len() < expected || saturated_mask.len() < expected {
        return None;
    }
    let cx = star.x.round() as i32;
    let cy = star.y.round() as i32;
    if cx < 8 || cy < 8 || cx >= pw - 8 || cy >= ph - 8 {
        return None;
    }
    if !region_is_valid(valid, pw, cx, cy, 8) { return None; }
    let mut bg_samples = Vec::with_capacity(96);
    let mut flux = 0.0f64;
    let mut is_saturated = false;
    for dy in -8..=8 {
        for dx in -8..=8 {
            let r2 = (dx * dx + dy * dy) as f32;
            let j = ((cy + dy) * pw + cx + dx) as usize;
            let v = linear[j];
            if !v.is_finite() || v < 0.0 { return None; }
            if r2 <= AP_R2 {
                if saturated_mask[j] != 0 { is_saturated = true; }
            } else if r2 >= BG_IN_R2 && r2 <= BG_OUT_R2 {
                bg_samples.push(v);
            }
        }
    }
    if is_saturated || bg_samples.len() < 24 {
        return None;
    }
    let bg = median_f32(&mut bg_samples) as f64;
    if !bg.is_finite() { return None; }
    for dy in -3..=3 {
        for dx in -3..=3 {
            if (dx * dx + dy * dy) as f32 <= AP_R2 {
                let j = ((cy + dy) * pw + cx + dx) as usize;
                flux += (linear[j] as f64 - bg).max(0.0);
            }
        }
    }
    if flux.is_finite() && flux > 1e-10 { Some(flux as f32) } else { None }
}

/// 由显示代理、原始线性代理/星表/格背景组装一帧的质量度量。
pub fn measure(
    gray: &[f32],
    linear_gray: Option<&[f32]>,
    linear_saturated: Option<&[u8]>,
    pw: i32,
    ph: i32,
    cells: Vec<[f32; 3]>,
    stars: &[Star],
    sigma: f32,
) -> FrameQuality {
    measure_masked(gray, linear_gray, linear_saturated, pw, ph, cells, stars, sigma, None)
}

pub fn measure_masked(
    gray: &[f32],
    linear_gray: Option<&[f32]>,
    linear_saturated: Option<&[u8]>,
    pw: i32,
    ph: i32,
    cells: Vec<[f32; 3]>,
    stars: &[Star],
    sigma: f32,
    valid: Option<&[u8]>,
) -> FrameQuality {
    let mut ordered: Vec<&Star> = stars.iter()
        .filter(|s| s.value.is_finite() && s.value > 0.0)
        .collect();
    ordered.sort_by(|a, b| b.value.total_cmp(&a.value));
    let mut fluxes: Vec<f32> = match (linear_gray, linear_saturated) {
        (Some(linear), Some(saturated)) => ordered.into_iter()
            // 先过滤饱和/无效星，再取最多 200 颗；不能先截断候选，否则亮星大量饱和时
            // 会把后续仍可用的未饱和星全部排除。
            .filter_map(|s| aperture_flux(linear, saturated, pw, ph, s, valid))
            .take(200)
            .collect(),
        _ => Vec::new(),
    };
    // 饱和占比门: 亮星中心大面积削顶时未饱和子集系统性偏暗,
    // 星流量比被压缩向 1 (半合成 EV+2 帧: EXIF 增益 0.25, 星流量
    // 估 ~0.96, 差 >1EV 误触发回退)。此时判星流量不可测 (0),
    // HDR 走 EXIF 真值, 非 HDR 曝光匹配跳过该帧增益。
    let sat_frac = match linear_saturated {
        Some(saturated) if pw > 0 && ph > 0 => {
            let cand: Vec<&Star> = stars.iter()
                .filter(|s| s.value.is_finite() && s.value > 0.0)
                .collect();
            let mut cand = cand;
            cand.sort_by(|a, b| b.value.total_cmp(&a.value));
            let (mut n, mut sat) = (0usize, 0usize);
            for s in cand.iter().take(200) {
                let ix = s.x.round() as i32;
                let iy = s.y.round() as i32;
                if ix >= 0 && iy >= 0 && ix < pw && iy < ph {
                    n += 1;
                    if saturated.get((iy * pw + ix) as usize).copied().unwrap_or(0) != 0 {
                        sat += 1;
                    }
                }
            }
            if n >= 8 { sat as f32 / n as f32 } else { 0.0 }
        }
        _ => 0.0,
    };
    if sat_frac > 0.1 && std::env::var_os("SF_DEBUG").is_some() {
        eprintln!("[quality] star_flux sat_frac={:.2} fluxes={}", sat_frac, fluxes.len());
    }
    let star_flux = if fluxes.len() >= 8 && sat_frac <= 0.3 {
        median_f32(&mut fluxes)
    } else { 0.0 };
    FrameQuality {
        stars: stars.len() as i32,
        fwhm: measure_fwhm_masked(gray, pw, ph, stars, valid),
        noise: sigma,
        star_flux,
        cells,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct QOptions<'a> {
    pub reject: bool,
    pub weight: bool,
    pub normalize: bool,
    pub exposure_match: bool,
    /// HDR 包围: 增益钳制放宽到 ±4EV (默认曝光匹配 ±2EV)。
    pub hdr: bool,
    /// 逐帧 EXIF 有效曝光 EV (log2 秒×ISO/100/光圈²), None=无 EXIF。
    /// 仅 HDR 时用作增益真值 (星流量中位比有选星子集偏差: 长曝帧
    /// 未饱和星偏暗、短曝偏亮, 合成实测长曝增益 0.36 vs 真值 0.25);
    /// 与星流量差 >1EV 且 EXIF 本身是包围帧 (|log2 增益|>0.5EV) 时
    /// 疑云层/补光改变实际辐亮度, 回退星流量; EXIF 同曝光组
    /// (|log2 增益|<=0.5EV) 信 EXIF 不回退 — 星流量中位比有选星
    /// 子集偏差, FarmDrill 同曝光天光帧曾被误增益 2.32。
    pub frame_ev: &'a [Option<f64>],
}

#[derive(Clone, Debug, Default)]
pub struct QPlan {
    /// 被剔除的帧 (索引, 原因)
    pub rejected: Vec<(i32, String)>,
    /// 逐帧权重 (默认 1.0)
    pub qw: Vec<f32>,
    /// 逐帧逐通道加性偏移 (线性域, 默认 0)
    pub off: Vec<[f32; 3]>,
    /// 逐帧乘性曝光匹配系数, 参考帧恒为 1。
    pub gain: Vec<f32>,
    pub note: String,
    /// 增益统计 (diag/summary 明示用): 已匹配帧数 / 其中 EXIF 真值 /
    /// 星流量估计 / 钳制命中 / EXIF 与星流量差 >1EV 回退帧数。
    pub gain_used: usize,
    pub gain_exif: usize,
    pub gain_flux: usize,
    pub gain_clamped: usize,
    pub gain_discrepant: usize,
    /// EXIF/星流量差 >1EV 但 EXIF 同曝光组信 EXIF 未回退帧数。
    pub gain_discrepant_kept: usize,
    /// 逐帧增益来源: 0=参考/未匹配, 1=EXIF, 2=星流量。
    /// 对齐后按 valid 帧重算 HDR 统计用 (跳过帧不计入)。
    pub gain_source: Vec<u8>,
    /// HDR 增益说明 (对齐前初步口径); HDR 时不进 note, 由调用方
    /// 对齐后按 valid 帧重写, 免跳过帧污染摘要。非 HDR 为空。
    pub gain_note: String,
}

/// HDR 统计 (valid 口径): 只算成功对齐帧的增益/曝光组/effective。
/// 跳过帧 (对齐失败/画质剔除) 的曝光组不得触发 effective —
/// FarmDrill 前景补光帧被跳过却曾报 EV-7.0 组 + effective=1。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HdrValidStats {
    pub effective: bool,
    pub groups: String,
    pub gain_min: f32,
    pub gain_max: f32,
    pub gain_exif: usize,
    pub gain_flux: usize,
    pub gain_used: usize,
}

pub fn hdr_valid_stats(
    gain: &[f32],
    gain_source: &[u8],
    frame_ev: &[Option<f64>],
    valid: &[usize],
) -> HdrValidStats {
    let mut st = HdrValidStats { gain_min: 1.0, gain_max: 1.0, ..Default::default() };
    let ref_ev = frame_ev.first().copied().flatten();
    let mut bins: Vec<(i32, usize)> = Vec::new();
    for &i in valid {
        let g = gain.get(i).copied().unwrap_or(1.0);
        if g.is_finite() && g > 0.0 {
            st.gain_min = st.gain_min.min(g);
            st.gain_max = st.gain_max.max(g);
        }
        match gain_source.get(i).copied().unwrap_or(0) {
            1 => { st.gain_exif += 1; st.gain_used += 1; }
            2 => { st.gain_flux += 1; st.gain_used += 1; }
            _ => {}
        }
        let dev = match (ref_ev, frame_ev.get(i).copied().flatten()) {
            (Some(r0), Some(e)) => e - r0,
            _ => if g > 0.0 { -(g as f64).log2() } else { 0.0 },
        };
        let bin = (dev * 2.0).round() as i32;
        match bins.iter_mut().find(|(b, _)| *b == bin) {
            Some((_, c)) => *c += 1,
            None => bins.push((bin, 1)),
        }
    }
    bins.sort_by_key(|(b, _)| *b);
    st.groups = bins.iter()
        .map(|(b, c)| format!("EV{:+.1}×{}", *b as f64 / 2.0, c))
        .collect::<Vec<_>>().join(" ");
    // 生效判据: valid 帧中至少一帧增益偏离 1 超过 0.25EV
    // (同曝光组增益噪声约 ±0.15EV, 真机佳能 40 张 0.97–1.12 不误报)。
    st.effective = st.gain_used > 0 && (st.gain_max > 1.189 || st.gain_min < 0.841);
    st
}

const REJECT_STAR_RATIO: f32 = 0.35;
// 估计器对宽度比仍有轻微压缩 (约 6%), 1.6 对应真实宽度约 1.7 倍; 经验值, 需实测校准。
const REJECT_FWHM_RATIO: f32 = 1.6;
const REJECT_MAX_FRAC: f32 = 0.25;
const MIN_KEPT: usize = 3;
const MIN_SKY_CELLS: usize = 8;
const MAX_OFF_FRAC: f32 = 0.5;

/// 制定质量方案。`fwhm_scale` 把代理 px 换算为全分辨率 px (仅用于报告);
/// `sky_cells` 长度 QG_X*QG_Y, true = 该格属天空 (背景统计只用天空格)。
pub fn plan(
    q: &[FrameQuality],
    sky_cells: &[bool],
    o: &QOptions,
    fwhm_scale: f32,
    name: &dyn Fn(i32) -> String,
) -> QPlan {
    let n = q.len();
    // Quality metrics originate in image statistics. Reject non-finite/negative values
    // here so malformed proxy pixels cannot poison frame ranking or weights.
    let clean: Vec<FrameQuality> = q.iter().map(|x| FrameQuality {
        stars: x.stars.max(0),
        fwhm: if x.fwhm.is_finite() && x.fwhm > 0.0 { x.fwhm } else { 0.0 },
        noise: if x.noise.is_finite() && x.noise >= 0.0 { x.noise } else { 0.0 },
        star_flux: if x.star_flux.is_finite() && x.star_flux > 0.0 { x.star_flux } else { 0.0 },
        cells: x.cells.iter().map(|c| [
            if c[0].is_finite() { c[0] } else { 0.0 },
            if c[1].is_finite() { c[1] } else { 0.0 },
            if c[2].is_finite() { c[2] } else { 0.0 },
        ]).collect(),
    }).collect();
    let q = clean.as_slice();
    let mut p = QPlan {
        rejected: Vec::new(),
        qw: vec![1.0; n],
        off: vec![[0.0; 3]; n],
        gain: vec![1.0; n],
        note: String::new(),
        gain_used: 0,
        gain_exif: 0,
        gain_flux: 0,
        gain_clamped: 0,
        gain_discrepant: 0,
        gain_discrepant_kept: 0,
        gain_source: vec![0; n],
        gain_note: String::new(),
    };
    if n == 0 {
        return p;
    }
    let mut st: Vec<f32> = q.iter().map(|x| x.stars as f32).collect();
    let med_stars = median_f32(&mut st).max(1.0);
    let mut fw: Vec<f32> = q.iter().filter(|x| x.fwhm > 0.0).map(|x| x.fwhm).collect();
    let med_fwhm = if fw.len() >= 3 { median_f32(&mut fw) } else { 0.0 };
    let (smin, smax) = q.iter().fold((i32::MAX, 0), |a, x| (a.0.min(x.stars), a.1.max(x.stars)));
    let (mut fmin, mut fmax) = (f32::MAX, 0f32);
    for x in q.iter().filter(|x| x.fwhm > 0.0) {
        fmin = fmin.min(x.fwhm);
        fmax = fmax.max(x.fwhm);
    }
    p.note.push_str(&format!("帧质量: 星点数中位 {:.0} (范围 {}–{})", med_stars, smin, smax));
    if med_fwhm > 0.0 {
        p.note.push_str(&format!(
            ", 星点宽度中位 {:.1}px (范围 {:.1}–{:.1})",
            med_fwhm * fwhm_scale,
            fmin * fwhm_scale,
            fmax * fwhm_scale
        ));
    }
    p.note.push('\n');

    // 严重度与原因 (帧 0 为参考帧, 不参与剔除)
    let mut sev: Vec<(f32, usize, String)> = Vec::new();
    for i in 1..n {
        let sr = q[i].stars as f32 / med_stars;
        let fr = if med_fwhm > 0.0 && q[i].fwhm > 0.0 { q[i].fwhm / med_fwhm } else { 1.0 };
        let mut why = String::new();
        if sr < REJECT_STAR_RATIO {
            why.push_str(&format!("星点数仅为中位数的 {:.0}% (疑似云遮/失焦)", sr * 100.0));
        }
        if fr > REJECT_FWHM_RATIO {
            if !why.is_empty() {
                why.push_str("; ");
            }
            why.push_str(&format!("星点宽度为中位数的 {:.1} 倍 (疑似抖动/失焦)", fr));
        }
        if !why.is_empty() {
            let s = (1.0 / sr.max(0.01)).max(fr);
            sev.push((s, i, why));
        }
    }
    sev.sort_by(|a, b| b.0.total_cmp(&a.0));
    if o.reject && n >= 4 {
        let cap = ((n as f32) * REJECT_MAX_FRAC).floor() as usize;
        let mut kept = n;
        for (_, i, why) in sev.iter() {
            if p.rejected.len() >= cap || kept <= MIN_KEPT {
                break;
            }
            p.rejected.push((*i as i32, why.clone()));
            kept -= 1;
        }
        p.rejected.sort_by_key(|(i, _)| *i);
        if p.rejected.is_empty() {
            p.note.push_str("自动剔帧: 已开启, 未发现劣质帧\n");
        } else {
            p.note.push_str(&format!("自动剔帧: 剔除 {} 张\n", p.rejected.len()));
            for (i, why) in p.rejected.iter() {
                p.note.push_str(&format!("  · {}: {}\n", name(*i), why));
            }
            if sev.len() > p.rejected.len() {
                p.note.push_str(&format!(
                    "  (另有 {} 张偏差较大但受 25% 上限保护未剔除)\n",
                    sev.len() - p.rejected.len()
                ));
            }
        }
    } else if !sev.is_empty() {
        p.note.push_str(&format!("疑似劣质帧 {} 张 (未开启自动剔帧): ", sev.len()));
        for (k, (_, i, _)) in sev.iter().take(5).enumerate() {
            if k > 0 {
                p.note.push('、');
            }
            p.note.push_str(&name(*i as i32));
        }
        p.note.push('\n');
    }

    // 质量权重: 锐度 × 星点覆盖; 夹在 [0.4, 1.25]
    if o.weight {
        let (mut wmin, mut wmax) = (f32::MAX, 0f32);
        for i in 0..n {
            let sharp = if med_fwhm > 0.0 && q[i].fwhm > 0.0 {
                (med_fwhm / q[i].fwhm).clamp(0.5, 1.5)
            } else {
                1.0
            };
            let sf = (q[i].stars as f32 / med_stars).clamp(0.0, 1.0).sqrt().max(0.5);
            let w = (sharp * sf).clamp(0.4, 1.25);
            p.qw[i] = w;
            wmin = wmin.min(w);
            wmax = wmax.max(w);
        }
        p.note.push_str(&format!("质量加权: 已开启 (权重范围 {:.2}–{:.2})\n", wmin, wmax));
    }

    // 混合曝光匹配: 以未饱和亮星积分亮度中位数估计相对曝光比例。
    // 只在至少 8 颗有效星且参考帧/目标帧都有可靠测量时启用；增益限制
    // 在 [0.25, 4]，避免误检或极端场景造成灾难性放大。该步骤只做乘性
    // 匹配，不把背景亮度差误当成曝光差。
    if o.exposure_match {
        let ref_flux = q[0].star_flux;
        let ref_ev = o.frame_ev.first().copied().flatten();
        let (glo, ghi) = if o.hdr { (1.0 / 16.0, 16.0) } else { (0.25, 4.0) };
        let mut used = 0usize;
        let mut gmin = f32::MAX;
        let mut gmax = 0.0f32;
        for i in 1..n {
            let f = q[i].star_flux;
            let flux_gain = if ref_flux > 0.0 && ref_flux.is_finite() && f > 0.0 && f.is_finite() {
                Some(ref_flux / f)
            } else { None };
            let exif_gain = if o.hdr {
                match (ref_ev, o.frame_ev.get(i).copied().flatten()) {
                    (Some(r), Some(e)) if r.is_finite() && e.is_finite() => {
                        Some(2f64.powf(r - e) as f32)
                    }
                    _ => None,
                }
            } else { None };
            let (raw_g, from_exif) = match (exif_gain, flux_gain) {
                (Some(eg), Some(fg)) => {
                    if eg > 0.0 && fg > 0.0 && (eg / fg).log2().abs() > 1.0 {
                        if eg.log2().abs() > 0.5 {
                            // 包围帧: 实际辐亮度被云/补光改变, 回退星流量。
                            p.gain_discrepant += 1;
                            (fg, false)
                        } else {
                            // 同曝光组: 星流量偏差是选星子集偏差
                            // (FarmDrill 天光帧误增益 2.32), 信 EXIF。
                            p.gain_discrepant_kept += 1;
                            (eg, true)
                        }
                    } else { (eg, true) }
                }
                (Some(eg), None) => (eg, true),
                (None, Some(fg)) => (fg, false),
                (None, None) => continue,
            };
            if !(raw_g > 0.0 && raw_g.is_finite()) { continue; }
            let g = raw_g.clamp(glo, ghi);
            if g != raw_g { p.gain_clamped += 1; }
            if from_exif { p.gain_exif += 1; } else { p.gain_flux += 1; }
            p.gain_source[i] = if from_exif { 1 } else { 2 };
            p.gain[i] = g;
            gmin = gmin.min(g);
            gmax = gmax.max(g);
            used += 1;
        }
        p.gain_used = used;
        // HDR 时增益说明延迟到对齐后按 valid 帧重写 (gain_note 存
        // 对齐前初步口径供诊断); 非 HDR 曝光匹配照旧进 note。
        let mut gn = String::new();
        if used > 0 {
            gn.push_str(&format!("{}: 已匹配 {}/{} 帧, 增益范围 {:.2}–{:.2}", if o.hdr { "HDR 包围增益" } else { "混合曝光匹配" }, used, n.saturating_sub(1), gmin, gmax));
            if o.hdr {
                gn.push_str(&format!(" (EXIF 真值 {} 帧 / 星流量估计 {} 帧", p.gain_exif, p.gain_flux));
                if p.gain_discrepant > 0 {
                    gn.push_str(&format!(" / EXIF 与星流量差 >1EV 回退星流量 {} 帧", p.gain_discrepant));
                }
                if p.gain_discrepant_kept > 0 {
                    gn.push_str(&format!(" / 同曝光组差 >1EV 信 EXIF 未回退 {} 帧", p.gain_discrepant_kept));
                }
                if p.gain_clamped > 0 {
                    gn.push_str(&format!(" / 增益钳制 ±4EV 命中 {} 帧", p.gain_clamped));
                }
                gn.push(')');
            }
            gn.push('\n');
            if used < n.saturating_sub(1) {
                gn.push_str(&format!("曝光增益: {} 帧无 EXIF 且星流量不可测, 增益按 1 处理 (高光权重仍按饱和斜坡)\n", n - 1 - used));
            }
        } else if o.hdr {
            gn.push_str("HDR 包围增益: 无 EXIF 且缺少可靠星点亮度数据, 增益未匹配 (仅饱和权重生效)\n");
        } else {
            gn.push_str("混合曝光匹配: 缺少可靠星点亮度数据, 已跳过\n");
        }
        if o.hdr { p.gain_note = gn; } else { p.note.push_str(&gn); }
    }

    // 逐帧背景归一化: 天空格、逐通道中位, 相对帧 0 的加性偏移
    if o.normalize {
        let sky: Vec<usize> = (0..sky_cells.len()).filter(|&k| sky_cells[k]).collect();
        let ok = sky.len() >= MIN_SKY_CELLS && q.iter().all(|x| x.cells.len() == sky_cells.len());
        if !ok {
            p.note.push_str("背景归一化: 已开启但天空区域过小/数据缺失, 已跳过\n");
        } else {
            let bg_of = |i: usize| -> [f32; 3] {
                let mut out = [0f32; 3];
                for c in 0..3 {
                    let mut v: Vec<f32> = sky.iter().map(|&k| q[i].cells[k][c]).collect();
                    out[c] = median_f32(&mut v);
                }
                out
            };
            let bg0 = bg_of(0);
            let mut max_frac = 0f32;
            for i in 1..n {
                let mut b = bg_of(i);
                for c in 0..3 { b[c] *= p.gain[i]; }
                let mut off = [0f32; 3];
                for c in 0..3 {
                    let lim = MAX_OFF_FRAC * bg0[c].abs().max(1e-6);
                    off[c] = (bg0[c] - b[c]).clamp(-lim, lim);
                    max_frac = max_frac.max(off[c].abs() / bg0[c].abs().max(1e-6));
                }
                p.off[i] = off;
            }
            p.note.push_str(&format!(
                "背景归一化: 已开启 (相对参考帧的最大背景偏移 {:.1}%)\n",
                max_frac * 100.0
            ));
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fq(stars: i32, fwhm: f32, bg: f32) -> FrameQuality {
        FrameQuality { stars, fwhm, noise: 1.0, star_flux: 0.0, cells: vec![[bg, bg, bg]; (QG_X * QG_Y) as usize] }
    }

    #[test]
    fn rejects_cloudy_and_blurry_but_never_reference() {
        let mut q: Vec<FrameQuality> = (0..10).map(|_| fq(100, 3.0, 0.02)).collect();
        q[0] = fq(10, 9.0, 0.02); // 参考帧很差也不剔
        q[4] = fq(20, 3.0, 0.02); // 云
        q[7] = fq(100, 7.0, 0.02); // 糊
        let o = QOptions { reject: true, weight: false, normalize: false, exposure_match: false, hdr: false, frame_ev: &[] };
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(&q, &sky, &o, 1.0, &|i| format!("#{}", i));
        let ids: Vec<i32> = p.rejected.iter().map(|x| x.0).collect();
        assert_eq!(ids, vec![4, 7]);
    }

    #[test]
    fn reject_is_capped_and_keeps_minimum() {
        let mut q: Vec<FrameQuality> = (0..4).map(|_| fq(100, 3.0, 0.02)).collect();
        for i in 1..4 {
            q[i] = fq(5, 3.0, 0.02);
        }
        let o = QOptions { reject: true, weight: false, normalize: false, exposure_match: false, hdr: false, frame_ev: &[] };
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(&q, &sky, &o, 1.0, &|i| format!("#{}", i));
        assert!(p.rejected.len() <= 1); // 4 帧 * 25% = 1
    }

    #[test]
    fn weights_are_one_when_off_and_bounded_when_on() {
        let q: Vec<FrameQuality> = vec![fq(100, 3.0, 0.02), fq(100, 4.5, 0.02), fq(30, 3.0, 0.02), fq(100, 3.0, 0.02)];
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let off = plan(&q, &sky, &QOptions::default(), 1.0, &|i| format!("#{}", i));
        assert!(off.qw.iter().all(|&w| w == 1.0));
        let on = plan(&q, &sky, &QOptions { reject: false, weight: true, normalize: false, exposure_match: false, hdr: false, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert!(on.qw.iter().all(|&w| (0.4..=1.25).contains(&w)));
        assert!(on.qw[1] < on.qw[0]); // 糊的帧权重更低
    }

    #[test]
    fn normalize_offsets_match_background_difference() {
        let q = vec![fq(100, 3.0, 0.020), fq(100, 3.0, 0.026), fq(100, 3.0, 0.018)];
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let o = QOptions { reject: false, weight: false, normalize: true, exposure_match: false, hdr: false, frame_ev: &[] };
        let p = plan(&q, &sky, &o, 1.0, &|i| format!("#{}", i));
        assert_eq!(p.off[0], [0.0; 3]);
        assert!((p.off[1][0] + 0.006).abs() < 1e-6);
        assert!((p.off[2][1] - 0.002).abs() < 1e-6);
        // 天空格不足时跳过
        let few = vec![false; (QG_X * QG_Y) as usize];
        let p2 = plan(&q, &few, &o, 1.0, &|i| format!("#{}", i));
        assert!(p2.off.iter().all(|v| *v == [0.0; 3]));
    }

    #[test]
    fn measure_uses_linear_aperture_flux_not_gamma_proxy_values() {
        let (w, h) = (128i32, 128i32);
        let centers: Vec<(i32, i32)> = (0..9).map(|i| (16 + (i % 3) * 40, 16 + (i / 3) * 40)).collect();
        let mut linear = vec![0.02f32; (w * h) as usize];
        let mut saturated = vec![0u8; (w * h) as usize];
        let mut stars = Vec::new();
        for (k, (cx, cy)) in centers.iter().copied().enumerate() {
            let amp = 0.15 + k as f32 * 0.01;
            for dy in -8..=8 { for dx in -8..=8 {
                let j = ((cy + dy) * w + cx + dx) as usize;
                let r2 = (dx * dx + dy * dy) as f32;
                let v = 0.02 + amp * (-r2 / 3.0).exp();
                linear[j] = v;
                saturated[j] = if v >= 0.995 { 1 } else { 0 };
            }}
            stars.push(Star { x: cx as f32, y: cy as f32, value: 100.0 + k as f32, peak: 200.0, area: 10 });
        }
        // 10th saturated star must not enter the robust median.
        let (cx, cy) = (108, 108);
        for dy in -8..=8 { for dx in -8..=8 {
            let j = ((cy + dy) * w + cx + dx) as usize;
            let r2 = (dx * dx + dy * dy) as f32;
            let v = 0.02 + 1.0 * (-r2 / 3.0).exp();
            linear[j] = v;
            saturated[j] = if v >= 0.995 { 1 } else { 0 };
        }}
        stars.push(Star { x: cx as f32, y: cy as f32, value: 1000.0, peak: 255.0, area: 10 });
        let gamma_gray = vec![220.0f32; (w * h) as usize];
        let q = measure(&gamma_gray, Some(&linear), Some(&saturated), w, h, Vec::new(), &stars, 1.0);
        assert!(q.star_flux > 0.0);
        assert!(q.star_flux < 10.0);
        let mut scaled = linear.clone();
        for v in &mut scaled { *v *= 2.0; }
        let scaled_saturated = vec![0u8; (w * h) as usize];
        // The second exposure is deliberately not saturated for these stars.
        let q2 = measure(&gamma_gray, Some(&scaled), Some(&scaled_saturated), w, h, Vec::new(), &stars[..9], 1.0);
        assert!((q2.star_flux / q.star_flux - 2.0).abs() < 0.08);
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(
            &[q.clone(), q2.clone()],
            &sky,
            &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: false, frame_ev: &[] },
            1.0,
            &|i| format!("#{}", i),
        );
        assert!((p.gain[1] - 0.5).abs() < 0.04);
    }

    #[test]
    fn star_flux_unmeasurable_when_bright_stars_saturated() {
        // EV+2 长曝帧: 亮星中心大面积削顶, 星流量子集偏差把增益
        // 压缩向 1, 须判不可测让 HDR 走 EXIF, 不得误触发回退。
        let (w, h) = (128i32, 128i32);
        let mut linear = vec![0.02f32; (w * h) as usize];
        let mut saturated = vec![0u8; (w * h) as usize];
        let mut stars = Vec::new();
        for k in 0..20 {
            let (cx, cy) = (16 + (k % 5) * 24, 16 + (k / 5) * 24);
            for dy in -8..=8 { for dx in -8..=8 {
                let j = ((cy + dy) * w + cx + dx) as usize;
                let r2 = (dx * dx + dy * dy) as f32;
                linear[j] = 0.02 + 0.3 * (-r2 / 3.0).exp();
            }}
            if k < 12 { saturated[(cy * w + cx) as usize] = 1; }
            stars.push(Star { x: cx as f32, y: cy as f32, value: 200.0 - k as f32, peak: 200.0, area: 10 });
        }
        let gray = vec![100.0f32; (w * h) as usize];
        let q = measure(&gray, Some(&linear), Some(&saturated), w, h, Vec::new(), &stars, 1.0);
        assert_eq!(q.star_flux, 0.0, "饱和占比 60% 应判不可测");
        let q2 = measure(&gray, Some(&linear), Some(&vec![0u8; (w * h) as usize]), w, h, Vec::new(), &stars, 1.0);
        assert!(q2.star_flux > 0.0, "无饱和时正常测量");
    }

    #[test]
    fn exposure_match_uses_star_flux_and_is_bounded() {
        let mut q = vec![fq(100, 3.0, 0.02), fq(100, 3.0, 0.02), fq(100, 3.0, 0.02)];
        q[0].star_flux = 100.0;
        q[1].star_flux = 50.0;
        q[2].star_flux = 1.0;
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: false, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert_eq!(p.gain[0], 1.0);
        assert_eq!(p.gain[1], 2.0);
        assert_eq!(p.gain[2], 4.0);
    }

    #[test]
    fn hdr_gain_clamp_wider_than_exposure_match() {
        // 帧流量比 8 倍: 普通曝光匹配钳到 4, HDR 放宽到 8 (±4EV 内)。
        let mut q: Vec<FrameQuality> = (0..2).map(|_| fq(100, 3.0, 0.02)).collect();
        q[0].star_flux = 800.0;
        q[1].star_flux = 100.0;
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let plain = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: false, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert_eq!(plain.gain[1], 4.0);
        let hdr = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: true, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert_eq!(hdr.gain[1], 8.0);
    }

    #[test]
    fn hdr_gain_prefers_exif_and_falls_back_on_discrepancy() {
        // 星流量有选星偏差 (长曝帧估 0.36 vs 真值 0.25): HDR 时
        // EXIF EV 差为真值; 差 >1EV (云/补光) 回退星流量; 无 EXIF
        // 帧走星流量。非 HDR 曝光匹配不读 EXIF (锚不变)。
        let mut q: Vec<FrameQuality> = (0..4).map(|_| fq(100, 3.0, 0.02)).collect();
        q[0].star_flux = 100.0;
        q[1].star_flux = 100.0 / 0.36; // 长曝 +2EV, 星流量估增益 0.36
        q[2].star_flux = 25.0; // 短曝 -2EV, 星流量估增益 4
        q[3].star_flux = 50.0; // EXIF 说同曝光, 星流量差 1EV 边界内? 增益 2 = 1EV 不回退
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let ev = [Some(5.0), Some(7.0), None, Some(5.0)];
        let p = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: true, frame_ev: &ev }, 1.0, &|i| format!("#{}", i));
        assert!((p.gain[1] - 0.25).abs() < 1e-6, "EXIF 真值应覆盖星流量偏差: {}", p.gain[1]);
        assert!((p.gain[2] - 4.0).abs() < 1e-6);
        assert!((p.gain[3] - 1.0).abs() < 1e-6);
        assert_eq!((p.gain_exif, p.gain_flux, p.gain_discrepant), (2, 1, 0));
        // 云层: EXIF +2EV 但星流量只差 0.2EV -> 回退星流量
        q[1].star_flux = 115.0;
        let p2 = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: true, frame_ev: &ev }, 1.0, &|i| format!("#{}", i));
        assert!((p2.gain[1] - 100.0 / 115.0).abs() < 1e-5);
        assert_eq!(p2.gain_discrepant, 1);
        // 非 HDR: EXIF 不参与
        let p3 = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: false, frame_ev: &ev }, 1.0, &|i| format!("#{}", i));
        assert!((p3.gain[1] - 100.0 / 115.0).abs() < 1e-5);
        assert_eq!(p3.gain_exif, 0);
    }

    #[test]
    fn hdr_same_exposure_discrepancy_trusts_exif_not_flux() {
        // FarmDrill 回归: 同曝光天光帧 EXIF 增益 1, 星流量估 2.32
        // (差 >1EV) 不得误增益; 包围帧同差仍回退 (云/补光)。
        let mut q: Vec<FrameQuality> = (0..3).map(|_| fq(100, 3.0, 0.02)).collect();
        q[0].star_flux = 232.0;
        q[1].star_flux = 100.0; // 同曝光, 星流量增益 2.32
        q[2].star_flux = 200.0; // EXIF -2EV (增益 4), 星流量增益 1.16, 差 >1EV
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let ev = [Some(7.6), Some(7.6), Some(5.6)];
        let p = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: true, frame_ev: &ev }, 1.0, &|i| format!("#{}", i));
        assert_eq!(p.gain[1], 1.0, "同曝光帧不得被星流量误增益");
        assert!((p.gain[2] - 1.16).abs() < 1e-5, "包围帧差 >1EV 仍回退星流量: {}", p.gain[2]);
        assert_eq!((p.gain_discrepant, p.gain_discrepant_kept), (1, 1));
        assert_eq!(p.gain_source, vec![0, 1, 2]);
        assert!(!p.note.contains("HDR 包围增益"), "HDR 增益说明须延迟到对齐后 valid 口径");
        assert!(p.gain_note.contains("信 EXIF 未回退 1 帧"));
    }

    #[test]
    fn hdr_valid_stats_ignores_skipped_frames() {
        // FarmDrill 回归: 跳过的前景帧 EV-7 不得计入曝光组/effective。
        let gain = vec![1.0, 1.0, 1.0, 16.0];
        let source = vec![0u8, 1, 1, 2];
        let ev = [Some(7.6), Some(7.6), Some(7.6), Some(0.6)];
        let st = hdr_valid_stats(&gain, &source, &ev, &[0, 1, 2]);
        assert!(!st.effective);
        assert_eq!(st.groups, "EV+0.0×3");
        assert_eq!((st.gain_min, st.gain_max), (1.0, 1.0));
        assert_eq!((st.gain_exif, st.gain_flux, st.gain_used), (2, 0, 2));
        // 同组帧全部 valid 时包围差正常生效。
        let st2 = hdr_valid_stats(&gain, &source, &ev, &[0, 1, 2, 3]);
        assert!(st2.effective);
        assert_eq!(st2.groups, "EV-7.0×1 EV+0.0×3");
    }

    #[test]
    fn exposure_match_skips_missing_star_flux() {
        let mut q = vec![fq(100, 3.0, 0.02), fq(100, 3.0, 0.02)];
        q[0].star_flux = 100.0;
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(&q, &sky, &QOptions { reject: false, weight: false, normalize: false, exposure_match: true, hdr: false, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert_eq!(p.gain, vec![1.0, 1.0]);
    }

    #[test]
    fn fwhm_tracks_star_width() {
        let (pw, ph) = (64, 64);
        let mk = |sigma: f64| -> Vec<f32> {
            let mut g = vec![10f32; (pw * ph) as usize];
            for (cx, cy) in [(16, 16), (40, 16), (16, 40), (40, 40), (28, 28), (50, 50), (10, 50), (50, 10), (30, 50), (50, 30)] {
                for y in 0..ph {
                    for x in 0..pw {
                        let r2 = ((x - cx) * (x - cx) + (y - cy) * (y - cy)) as f64;
                        g[(y * pw + x) as usize] += (120.0 * (-r2 / (2.0 * sigma * sigma)).exp()) as f32;
                    }
                }
            }
            g
        };
        let stars: Vec<Star> = [(16, 16), (40, 16), (16, 40), (40, 40), (28, 28), (50, 50), (10, 50), (50, 10), (30, 50), (50, 30)]
            .iter()
            .map(|&(x, y)| Star { x: x as f32, y: y as f32, value: 100.0, peak: 130.0, area: 10 })
            .collect();
        let a = measure_fwhm(&mk(1.2), pw, ph, &stars);
        let b = measure_fwhm(&mk(2.0), pw, ph, &stars);
        assert!(a > 0.0 && b > a, "a={} b={}", a, b);
    }

    #[test]
    fn masked_quality_excludes_stars_touching_invalid_proxy_regions() {
        let (w, h) = (128i32, 128i32);
        let centers: Vec<(i32, i32)> = (0..9).map(|i| (16 + (i % 3) * 40, 16 + (i / 3) * 40)).collect();
        let mut linear = vec![0.02f32; (w * h) as usize];
        let saturated = vec![0u8; (w * h) as usize];
        let mut valid = vec![1u8; (w * h) as usize];
        let mut stars = Vec::new();
        for (cx, cy) in centers.iter().copied() {
            for dy in -8..=8 { for dx in -8..=8 {
                let j = ((cy + dy) * w + cx + dx) as usize;
                let r2 = (dx * dx + dy * dy) as f32;
                linear[j] = 0.02 + 0.2 * (-r2 / 3.0).exp();
            }}
            stars.push(Star { x: cx as f32, y: cy as f32, value: 100.0, peak: 200.0, area: 10 });
        }
        // Two complete 17×17 star measurement regions contain missing pixels.
        for (cx, cy) in centers.iter().take(2).copied() {
            for dy in -8..=8 { for dx in -8..=8 {
                valid[((cy + dy) * w + cx + dx) as usize] = 0;
            }}
        }
        let gray = vec![20.0f32; (w * h) as usize];
        let q = measure_masked(&gray, Some(&linear), Some(&saturated), w, h, Vec::new(), &stars, 1.0, Some(&valid));
        assert_eq!(q.fwhm, 0.0); // 7 valid stars is below the 8-star minimum.
        assert_eq!(q.star_flux, 0.0);
    }

    #[test]
    fn fwhm_rejects_non_finite_star_records_and_bad_dimensions() {
        let mut stars = vec![Star { x: f32::NAN, y: 20.0, value: 10.0, peak: 20.0, area: 5 }; 10];
        let gray = vec![10.0f32; 64 * 64];
        assert_eq!(measure_fwhm(&gray, 64, 64, &stars), 0.0);
        assert_eq!(measure_fwhm(&gray, i32::MAX, i32::MAX, &stars), 0.0);
        stars[0].x = 20.0;
    }

    #[test]
    fn quality_plan_sanitizes_non_finite_metrics() {
        let mut q = vec![fq(100, 3.0, 0.02), fq(90, 3.2, 0.02), fq(80, 3.1, 0.02)];
        q[1].fwhm = f32::NAN;
        q[1].noise = f32::INFINITY;
        q[1].cells[0][0] = f32::NAN;
        let sky = vec![true; (QG_X * QG_Y) as usize];
        let p = plan(&q, &sky, &QOptions { reject: true, weight: true, normalize: true, exposure_match: false, hdr: false, frame_ev: &[] }, 1.0, &|i| format!("#{}", i));
        assert!(p.qw.iter().all(|x| x.is_finite()));
        assert!(p.off.iter().flatten().all(|x| x.is_finite()));
    }

}
