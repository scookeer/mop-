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
    /// 筛片: 背景中位数 (格亮度中位, 线性域) / 背景空间展宽
    /// (格亮度 p90-p10)/中位 (梯度/云遮) / 星点拉长比中位
    /// (二阶矩长短轴比, 拖线) / 饱和像素占比。0 = 不可测。
    pub bg_median: f32,
    pub bg_spread: f32,
    pub elong: f32,
    pub sat_frac: f32,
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

/// 亮星二阶矩拉长比中位数 (长轴/短轴, 圆星≈1, 拖线>1.5)。
/// 13×13 窗、环背景扣除后正部加权; 有效样本 <8 返回 0。
fn measure_elong(gray: &[f32], pw: i32, ph: i32, stars: &[Star]) -> f32 {
    const HALF: i32 = 6;
    if pw < 20 || ph < 20 { return 0.0; }
    let mut order: Vec<usize> = (0..stars.len()).collect();
    order.sort_by(|&a, &b| stars[b].value.total_cmp(&stars[a].value));
    let mut ratios: Vec<f32> = Vec::new();
    for &si in order.iter() {
        if ratios.len() >= 80 { break; }
        let st = &stars[si];
        if !st.x.is_finite() || !st.y.is_finite() || st.peak >= 250.0 { continue; }
        let (ix, iy) = (st.x.round() as i32, st.y.round() as i32);
        if ix < HALF + 2 || iy < HALF + 2 || ix >= pw - HALF - 2 || iy >= ph - HALF - 2 { continue; }
        let mut ring: Vec<f32> = Vec::with_capacity(64);
        for dy in -8i32..=8 { for dx in -8i32..=8 {
            if dx.abs().max(dy.abs()) == 8 { ring.push(gray[((iy + dy) * pw + ix + dx) as usize]); }
        }}
        let bg = median_f32(&mut ring);
        let (mut sw, mut sx, mut sy) = (0f64, 0f64, 0f64);
        for dy in -HALF..=HALF { for dx in -HALF..=HALF {
            let v = (gray[((iy + dy) * pw + ix + dx) as usize] - bg).max(0.0) as f64;
            sw += v; sx += v * dx as f64; sy += v * dy as f64;
        }}
        if sw <= 1e-6 { continue; }
        let (cx, cy) = (sx / sw, sy / sw);
        let (mut mxx, mut myy, mut mxy) = (0f64, 0f64, 0f64);
        for dy in -HALF..=HALF { for dx in -HALF..=HALF {
            let v = (gray[((iy + dy) * pw + ix + dx) as usize] - bg).max(0.0) as f64;
            let (rx, ry) = (dx as f64 - cx, dy as f64 - cy);
            mxx += v * rx * rx; myy += v * ry * ry; mxy += v * rx * ry;
        }}
        mxx /= sw; myy /= sw; mxy /= sw;
        let tr = mxx + myy;
        let disc = ((mxx - myy) * (mxx - myy) / 4.0 + mxy * mxy).sqrt();
        let (lmax, lmin) = (tr / 2.0 + disc, (tr / 2.0 - disc).max(1e-6));
        let r = (lmax / lmin).sqrt() as f32;
        if r.is_finite() && r >= 1.0 { ratios.push(r); }
    }
    if ratios.len() < 8 { 0.0 } else { median_f32(&mut ratios) }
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
    let (bg_median, bg_spread) = {
        let mut lum: Vec<f32> = cells.iter()
            .map(|c| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2])
            .filter(|v| v.is_finite() && *v >= 0.0).collect();
        if lum.len() >= 8 {
            lum.sort_by(|a, b| a.total_cmp(b));
            let med = lum[lum.len() / 2];
            let p10 = lum[lum.len() / 10];
            let p90 = lum[lum.len() * 9 / 10];
            (med, if med > 1e-9 { (p90 - p10) / med } else { 0.0 })
        } else { (0.0, 0.0) }
    };
    let sat_frac_all = match linear_saturated {
        Some(m) if !m.is_empty() => m.iter().filter(|&&v| v != 0).count() as f32 / m.len() as f32,
        _ => 0.0,
    };
    FrameQuality {
        stars: stars.len() as i32,
        fwhm: measure_fwhm_masked(gray, pw, ph, stars, valid),
        noise: sigma,
        star_flux,
        cells,
        bg_median,
        bg_spread,
        elong: measure_elong(gray, pw, ph, stars),
        sat_frac: sat_frac_all,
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
        bg_median: if x.bg_median.is_finite() && x.bg_median > 0.0 { x.bg_median } else { 0.0 },
        bg_spread: if x.bg_spread.is_finite() && x.bg_spread >= 0.0 { x.bg_spread } else { 0.0 },
        elong: if x.elong.is_finite() && x.elong >= 1.0 { x.elong } else { 0.0 },
        sat_frac: if x.sat_frac.is_finite() { x.sat_frac.clamp(0.0, 1.0) } else { 0.0 },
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

// ================= 筛片评分 (screen) =================
// 逐帧相对评分: 基线取本组高分位 (星数/流量 p75, FWHM/噪声/拉长 p25,
// 背景中位), 分项 0..1 分开记, 权重明示; 三档 keep/downweight/exclude,
// 排除仅硬坏 (单项极端), 薄云只降权。默认只评分明示, 不自动删帧:
// apply=false 时 action 仅为建议; 一键排除/撤销/流星帧免疫名单由调用方传入。
// 参考帧 (0) 恒豁免; HDR 不用绝对/相对背景亮度判过曝; 地景口径背景
// 展宽不判排除 (地面格污染), 星数门放宽。

pub const SCREEN_WEIGHTS: [f32; 6] = [0.25, 0.20, 0.15, 0.15, 0.15, 0.10]; // stars,sharp,bg,noise,trail,cloud

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenAction { Keep, Downweight, Exclude }
impl ScreenAction {
    pub fn label(self) -> &'static str {
        match self { Self::Keep => "keep", Self::Downweight => "downweight", Self::Exclude => "exclude" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExcludeReason { None, Cloud, Trail, Defocus, Overexposure, Noise, Gradient, StarLoss, Manual, Protected }
impl ExcludeReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none", Self::Cloud => "cloud", Self::Trail => "trail",
            Self::Defocus => "defocus", Self::Overexposure => "overexposure",
            Self::Noise => "noise", Self::Gradient => "gradient",
            Self::StarLoss => "star_loss", Self::Manual => "manual",
            Self::Protected => "protected",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FrameScore {
    pub total: f32,
    /// [stars, sharp, bg, noise, trail, cloud]
    pub parts: [f32; 6],
    pub action: ScreenAction,
    pub reason: ExcludeReason,
    /// 原因分不清 (多信号接近/冲突) 时明示近似, 不冒充确定原因;
    /// diag 标签带 _approximate 后缀。
    pub reason_approx: bool,
    pub protected: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ScreenOptions {
    pub enabled: bool,
    /// 应用建议 (降权/排除进融合); 默认 false = 只明示不删帧。
    pub apply: bool,
    pub landscape: bool,
    pub hdr: bool,
    /// 降权线 / 排除参考线 (总分); 硬坏单项门独立于总分。
    pub downweight_score: f32,
    pub exclude_score: f32,
    pub protect: Vec<i32>,
    pub manual_exclude: Vec<i32>,
    pub undo: Vec<i32>,
}

#[derive(Clone, Debug, Default)]
pub struct ScreenPlan {
    pub scores: Vec<FrameScore>,
    pub baseline: String,
    pub counts: (usize, usize, usize), // keep, downweight, exclude
    pub undo_applied: Vec<i32>,
    pub note: String,
    /// 历史臂 diag (screen_dual 恒写): requested/effective/reason/线/变更/护栏。
    pub history_diag: String,
    pub history_effective: bool,
    pub history_changed: usize,
    pub history_guard_promoted: usize,
}

fn percentile(v: &[f32], q: f32) -> f32 {
    let mut x: Vec<f32> = v.iter().copied().filter(|a| a.is_finite() && *a > 0.0).collect();
    if x.is_empty() { return 0.0; }
    x.sort_by(|a, b| a.total_cmp(b));
    let i = ((x.len() - 1) as f32 * q).round() as usize;
    x[i.min(x.len() - 1)]
}

pub fn screen(q: &[FrameQuality], o: &ScreenOptions) -> ScreenPlan {
    let n = q.len();
    let mut plan = ScreenPlan::default();
    if n == 0 || !o.enabled { return plan; }
    let down_line = if o.downweight_score > 0.0 { o.downweight_score } else { 0.85 };
    let excl_line = if o.exclude_score > 0.0 { o.exclude_score } else { 0.45 };
    let b_stars = percentile(&q.iter().map(|x| x.stars as f32).collect::<Vec<_>>(), 0.75).max(1.0);
    let b_fwhm = percentile(&q.iter().map(|x| x.fwhm).collect::<Vec<_>>(), 0.25);
    let b_noise = percentile(&q.iter().map(|x| x.noise).collect::<Vec<_>>(), 0.25);
    let b_bg = percentile(&q.iter().map(|x| x.bg_median).collect::<Vec<_>>(), 0.25); // majority-bad fallback: p25 not median
    let b_flux = {
        // 好帧子集流量中位: 过曝/噪声帧流量虚高污染全组分位。
        let good: Vec<f32> = q.iter().filter(|x| {
            x.star_flux > 0.0 && x.stars as f32 >= 0.8 * b_stars
                && (b_bg <= 0.0 || x.bg_median <= 0.0 || (0.67..=1.5).contains(&(x.bg_median / b_bg)))
                && (b_noise <= 0.0 || x.noise <= 3.0 * b_noise)
                && (x.elong < 1.0 || x.elong <= 1.5)
        }).map(|x| x.star_flux).collect();
        if good.len() >= 2 { percentile(&good, 0.5) }
        else { percentile(&q.iter().map(|x| x.star_flux).collect::<Vec<_>>(), 0.75) } // majority-bad fallback
    };
    let b_elong = percentile(&q.iter().map(|x| x.elong).collect::<Vec<_>>(), 0.25);
    // 背景展宽组内基线 (暗角常态全组一致): 梯度判相对超出量,
    // 不用绝对值误伤真实暗角 (镇安类好帧)。
    let b_spread = percentile(&q.iter().map(|x| x.bg_spread).collect::<Vec<_>>(), 0.25);
    plan.baseline = format!(
        "stars_p75={:.0},fwhm_p25={:.2},noise_p25={:.4},bg_p25={:.5},flux_base={:.3},elong_p25={:.2},weights=0.25/0.20/0.15/0.15/0.15/0.10,downweight<{:.2},exclude<{:.2}",
        b_stars, b_fwhm, b_noise, b_bg, b_flux, b_elong, down_line, excl_line);
    let star_hard = if o.landscape { 0.25 } else { 0.35 };
    for i in 0..n {
        let x = &q[i];
        let sr = x.stars as f32 / b_stars;
        let s_stars = sr.clamp(0.0, 1.0);
        let fr = if b_fwhm > 0.0 && x.fwhm > 0.0 { x.fwhm / b_fwhm } else { 1.0 };
        let s_sharp = if x.fwhm > 0.0 { (1.0 / fr).clamp(0.0, 1.0) } else { 0.5 };
        let bg_ratio = if b_bg > 0.0 && x.bg_median > 0.0 { x.bg_median / b_bg } else { 1.0 };
        // 过曝看背景/中位数相对抬升; HDR 包围不用亮度判 (曝光差是设计)。
        let s_bg = if o.hdr { 1.0 }
            else if bg_ratio <= 1.5 { 1.0 }
            else { (1.5 / bg_ratio).clamp(0.0, 1.0) };
        let nr = if b_noise > 0.0 && x.noise > 0.0 { x.noise / b_noise } else { 1.0 };
        let s_noise = (1.0 / nr.max(1.0)).clamp(0.0, 1.0);
        let elong = if x.elong >= 1.0 { x.elong } else { 1.0 };
        let s_trail = ((2.4 - elong) / 1.4).clamp(0.0, 1.0);
        let flux_r = if b_flux > 0.0 && x.star_flux > 0.0 { x.star_flux / b_flux } else { 1.0 };
        // 云遮: 星流量下降 + 背景空间展宽; 地景展宽含地面, 只用流量。
        let spread_pen = if o.landscape { 0.0 } else { (x.bg_spread - b_spread.max(0.25)).max(0.0) };
        let s_cloud = (flux_r.clamp(0.0, 1.0) - spread_pen * 0.5).clamp(0.0, 1.0);
        let parts = [s_stars, s_sharp, s_bg, s_noise, s_trail, s_cloud];
        let total: f32 = parts.iter().zip(SCREEN_WEIGHTS.iter()).map(|(a, w)| a * w).sum();
        // 原因签名: 云遮 = 流量下降 (+展宽/星数下降); 梯度 =
        // 展宽相对组内基线超出且流量正常。签名优先于固定优先级链,
        // 防 cloud 被伴随的 noise/gradient 信号抢标。
        let spread_excess = if o.landscape { 0.0 } else { (x.bg_spread - b_spread).max(0.0) };
        let cloud_sig = flux_r < 0.85 && (spread_pen > 0.05 || sr < 0.9);
        let gradient_sig = !o.landscape && spread_excess > 0.15 && x.bg_spread > 0.3 && flux_r >= 0.85;
        // 硬坏单项门 (排除仅限于此; 总分低但无硬坏只降权):
        // 收集全部命中, 多命中分不清时标 approximate。
        let mut hard_hits: Vec<ExcludeReason> = Vec::new();
        if sr < star_hard { hard_hits.push(ExcludeReason::StarLoss); }
        if fr > 1.9 { hard_hits.push(ExcludeReason::Defocus); }
        if elong > 2.2 { hard_hits.push(ExcludeReason::Trail); }
        if nr > 12.0 { hard_hits.push(ExcludeReason::Noise); }
        if !o.hdr && bg_ratio > 3.0 { hard_hits.push(ExcludeReason::Overexposure); }
        if !o.landscape && x.bg_spread > 0.6 && spread_excess > 0.25 && flux_r >= 0.85 { hard_hits.push(ExcludeReason::Gradient); }
        if flux_r < 0.4 && sr < 0.75 { hard_hits.push(ExcludeReason::Cloud); }
        let mut hard_approx = hard_hits.len() > 1;
        let mut hard: Option<ExcludeReason> = if hard_hits.contains(&ExcludeReason::Cloud) {
            Some(ExcludeReason::Cloud)
        } else { hard_hits.first().copied() };
        // 薄云防线: 仅云遮信号 (流量/展宽) 而星数未崩、其余项正常 -> 只降权。
        let cloud_only = hard == Some(ExcludeReason::Gradient)
            && sr >= 0.75 && fr <= 1.6 && elong <= 1.8 && nr <= 3.0 && x.bg_spread <= 1.2 && (bg_ratio < 0.8 || flux_r < 0.85);
        if cloud_only { hard = None; hard_approx = false; }
        let protected = i == 0 || o.protect.contains(&(i as i32));
        // gradient_light 与薄云同口径: 只降权不排除 (相对基线
        // 展宽超出即触发, 不等绝对 spread_pen>0.35)。
        let gradient_light = gradient_sig && x.bg_spread <= 0.6;
        let (mut action, mut reason, mut reason_approx) = if protected {
            (ScreenAction::Keep, ExcludeReason::Protected, false)
        } else if o.manual_exclude.contains(&(i as i32)) {
            (ScreenAction::Exclude, ExcludeReason::Manual, false)
        } else if let Some(r) = hard {
            (ScreenAction::Exclude, r, hard_approx)
        } else if total < down_line || s_cloud < 0.65 || spread_pen > 0.35 || s_bg < 0.8 || gradient_light {
            // 按分项加权缺额如实归因; 云/梯度签名优先;
            // 前两名接近或签名与噪声冲突 -> approximate。
            let deficits = [
                (ExcludeReason::StarLoss, SCREEN_WEIGHTS[0] * (1.0 - s_stars)),
                (ExcludeReason::Defocus, SCREEN_WEIGHTS[1] * (1.0 - s_sharp)),
                (ExcludeReason::Overexposure, SCREEN_WEIGHTS[2] * (1.0 - s_bg)),
                (ExcludeReason::Noise, SCREEN_WEIGHTS[3] * (1.0 - s_noise)),
                (ExcludeReason::Trail, SCREEN_WEIGHTS[4] * (1.0 - s_trail)),
                (ExcludeReason::Cloud, SCREEN_WEIGHTS[5] * (1.0 - s_cloud)),
            ];
            let mut sorted = deficits;
            sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
            let (r, approx) = if cloud_sig {
                (ExcludeReason::Cloud, s_noise < 0.5 || s_bg < 0.8)
            } else if gradient_sig {
                (ExcludeReason::Gradient, s_noise < 0.5)
            } else if sorted[0].1 <= 0.0 {
                (ExcludeReason::None, false)
            } else {
                (sorted[0].0, sorted[1].1 >= 0.75 * sorted[0].1)
            };
            (ScreenAction::Downweight, r, approx)
        } else {
            (ScreenAction::Keep, ExcludeReason::None, false)
        };
        let _ = excl_line; // 总分排除线仅作参考明示, 硬坏门决定排除 (保守)
        if o.undo.contains(&(i as i32)) && action != ScreenAction::Keep {
            action = ScreenAction::Keep;
            reason = ExcludeReason::None;
            reason_approx = false;
            plan.undo_applied.push(i as i32);
        }
        match action {
            ScreenAction::Keep => plan.counts.0 += 1,
            ScreenAction::Downweight => plan.counts.1 += 1,
            ScreenAction::Exclude => plan.counts.2 += 1,
        }
        plan.scores.push(FrameScore { total, parts, action, reason, reason_approx, protected });
    }
    // 整组同特征防灾难误排: 排除占比 >30% 时降级为仅降权提示
    // (整组同渐变/同地景是场景特征不是坏帧), 手动排除不受影响。
    // 只针对单一原因整组误排 (同特征), 多类硬坏各占少数不降级
    let dominant = [ExcludeReason::Cloud, ExcludeReason::Trail, ExcludeReason::Defocus,
        ExcludeReason::Overexposure, ExcludeReason::Noise, ExcludeReason::Gradient,
        ExcludeReason::StarLoss].into_iter().max_by_key(|r|
        plan.scores.iter().filter(|sc| sc.action == ScreenAction::Exclude && sc.reason == *r).count());
    let dominant_count = dominant.map(|r| plan.scores.iter()
        .filter(|sc| sc.action == ScreenAction::Exclude && sc.reason == r).count()).unwrap_or(0);
    if n >= 8 && dominant_count as f32 > 0.3 * n as f32 {
        let mut downgraded = 0usize;
        for sc in plan.scores.iter_mut() {
            if sc.action == ScreenAction::Exclude && Some(sc.reason) == dominant {
                sc.action = ScreenAction::Downweight;
                sc.reason_approx = true;
                downgraded += 1;
            }
        }
        plan.counts.1 += downgraded;
        plan.counts.2 -= downgraded;
        plan.baseline.push_str(&format!(",group_guard_downgraded={}", downgraded));
    }
    plan.note = format!(
        "筛片评分: 保留 {} / 降权 {} / 建议排除 {} (权重 星数.25 锐度.20 背景.15 噪声.15 拖线.15 云遮.10; {})\n",
        plan.counts.0, plan.counts.1, plan.counts.2,
        if o.apply { "已应用: 降权×0.5, 排除帧不进融合, 可撤销" } else { "默认不自动删帧, 仅明示, 一键排除后下趟生效" });
    plan
}

impl ScreenPlan {
    pub fn diag_frame_score(&self) -> String {
        self.scores.iter().enumerate().map(|(i, s)| format!(
            "{}:{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}",
            i, s.total, s.parts[0], s.parts[1], s.parts[2], s.parts[3], s.parts[4], s.parts[5]
        )).collect::<Vec<_>>().join(";")
    }
    pub fn diag_frame_action(&self) -> String {
        self.scores.iter().enumerate()
            .map(|(i, s)| format!("{}:{}", i, s.action.label()))
            .collect::<Vec<_>>().join(";")
    }
    pub fn diag_exclude_reason(&self) -> String {
        self.scores.iter().enumerate()
            .map(|(i, s)| format!("{}:{}{}", i, s.reason.label(),
                if s.reason_approx { "_approximate" } else { "" }))
            .collect::<Vec<_>>().join(";")
    }
    pub fn diag_counts(&self) -> String {
        format!("keep={},downweight={},exclude={}", self.counts.0, self.counts.1, self.counts.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fq(stars: i32, fwhm: f32, bg: f32) -> FrameQuality {
        FrameQuality { stars, fwhm, noise: 1.0, star_flux: 0.0, cells: vec![[bg, bg, bg]; (QG_X * QG_Y) as usize], bg_median: bg, bg_spread: 0.0, elong: 1.0, sat_frac: 0.0 }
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


    fn sq(stars: i32, fwhm: f32, noise: f32, bg: f32, flux: f32, elong: f32, spread: f32) -> FrameQuality {
        FrameQuality { stars, fwhm, noise, star_flux: flux, cells: vec![[bg, bg, bg]; (QG_X * QG_Y) as usize],
            bg_median: bg, bg_spread: spread, elong, sat_frac: 0.0 }
    }
    fn screen_opts() -> ScreenOptions {
        ScreenOptions { enabled: true, apply: false, landscape: false, hdr: false,
            downweight_score: 0.0, exclude_score: 0.0, protect: vec![], manual_exclude: vec![], undo: vec![] }
    }
    #[test]
    fn screen_hard_bad_excluded_good_kept_thin_cloud_downweighted() {
        let mut q: Vec<FrameQuality> = (0..8).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.02)).collect();
        q.push(sq(200, 3.0, 1.0, 0.02, 70.0, 1.05, 0.8)); // 薄云
        q.push(sq(60, 3.0, 1.0, 0.02, 55.0, 1.05, 0.8));   // 重云星崩
        q.push(sq(200, 3.0, 1.0, 0.02, 100.0, 4.3, 0.02)); // 重拖线
        q.push(sq(200, 9.0, 1.0, 0.02, 100.0, 1.05, 0.02)); // 重失焦
        q.push(sq(200, 3.0, 1.0, 0.11, 100.0, 1.05, 0.02)); // 过曝 bg 5.5x
        q.push(sq(200, 3.0, 20.0, 0.02, 100.0, 1.05, 0.02)); // 高噪声
        q.push(sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 1.7));  // 重梯度
        let p = screen(&q, &screen_opts());
        for i in 0..8 { assert_eq!(p.scores[i].action, ScreenAction::Keep, "good {i}"); }
        assert_eq!(p.scores[8].action, ScreenAction::Downweight, "thin cloud");
        for i in 9..15 { assert_eq!(p.scores[i].action, ScreenAction::Exclude, "hard {i} {:?}", p.scores[i].reason); }
        assert!(p.diag_frame_score().starts_with("0:"));
        assert!(p.diag_counts().contains("exclude=6"));
    }
    #[test]
    fn screen_protects_reference_meteor_hdr_landscape_and_undo() {
        let mut q: Vec<FrameQuality> = (0..6).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.02)).collect();
        q[0] = sq(10, 9.0, 20.0, 0.2, 10.0, 5.0, 2.0); // 参考帧再差也豁免
        q.push(sq(10, 9.0, 20.0, 0.2, 10.0, 5.0, 2.0)); // 流星帧免疫
        q.push(sq(200, 3.0, 1.0, 0.16, 100.0, 1.05, 0.02)); // HDR 长曝背景高
        let mut o = screen_opts(); o.protect = vec![6]; o.hdr = true;
        let p = screen(&q, &o);
        assert_eq!(p.scores[0].action, ScreenAction::Keep);
        assert_eq!(p.scores[6].action, ScreenAction::Keep);
        assert_ne!(p.scores[7].action, ScreenAction::Exclude, "HDR 不用亮度排除");
        // 地景: 背景展宽大不排除
        let mut q2: Vec<FrameQuality> = (0..6).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.02)).collect();
        q2.push(sq(180, 3.1, 1.0, 0.05, 95.0, 1.05, 1.8));
        let mut o2 = screen_opts(); o2.landscape = true;
        assert_ne!(screen(&q2, &o2).scores[6].action, ScreenAction::Exclude);
        // 撤销 + 手动排除
        let mut o3 = screen_opts(); o3.manual_exclude = vec![3]; o3.undo = vec![3];
        let p3 = screen(&q2, &o3);
        assert_eq!(p3.scores[3].action, ScreenAction::Keep);
        assert_eq!(p3.undo_applied, vec![3]);
    }

    #[test]
    fn screen_reason_signature_approx_and_gradient_light() {
        let mut q: Vec<FrameQuality> = (0..8).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.02)).collect();
        q.push(sq(170, 3.0, 2.5, 0.02, 70.0, 1.05, 0.8));  // cloud 伴随噪声信号
        q.push(sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.45)); // gradient_light
        q.push(sq(200, 3.0, 1.0, 0.02, 72.0, 1.05, 0.7));   // 薄云
        let p = screen(&q, &screen_opts());
        for i in 0..8 { assert_eq!(p.scores[i].action, ScreenAction::Keep, "clean {i}"); }
        assert_eq!(p.scores[8].reason, ExcludeReason::Cloud, "cloud 不得标 noise/gradient");
        assert!(p.scores[8].reason_approx, "cloud+noise 分不清明示 approximate");
        assert_eq!(p.scores[9].action, ScreenAction::Downweight, "gradient_light 降权");
        assert_eq!(p.scores[9].reason, ExcludeReason::Gradient);
        assert_eq!(p.scores[10].action, ScreenAction::Downweight, "薄云降权同口径");
        assert_eq!(p.scores[10].reason, ExcludeReason::Cloud);
        eprintln!("DIAG screen {}", p.diag_exclude_reason());
        eprintln!("DIAG screen_action {}", p.diag_frame_action());
        eprintln!("DIAG screen_counts {}", p.diag_counts());
    }
    #[test]
    fn screen_uniform_good_20_all_keep() {
        // 镇安类: 20 帧均匀好帧 (含一致暗角展宽) keep 20 误排 0
        let q: Vec<FrameQuality> = (0..20).map(|i| sq(195 + (i % 5), 3.0, 1.0, 0.02, 100.0, 1.05, 0.45)).collect();
        let p = screen(&q, &screen_opts());
        assert_eq!(p.counts, (20, 0, 0));
        eprintln!("DIAG zhenan_like counts={} reasons={}", p.diag_counts(), p.diag_exclude_reason());
    }

    #[test]
    fn screen_dual_history_downweights_and_guard_keeps_three() {
        // 整组同坏: 全帧同参数 total 相同, 基线全 keep; history=1.0
        // 降权线抬至 0.85, total<0.85 时全降权, 护栏回升至 keep=3。
        // 全帧 elong=2.1 (未触硬门 2.2) total~0.916: 基线全 keep,
        // history=1.0 降权线 0.92 全降权 (帧0 protected), 护栏回升至 3。
        let q: Vec<FrameQuality> = (0..8).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 2.1, 0.02)).collect();
        let base = screen(&q, &screen_opts());
        assert_eq!(base.counts, (8, 0, 0));
        eprintln!("DIAG dual base total={:.3} counts={:?}", base.scores[1].total, base.counts);
        let p = screen_dual(&q, &screen_opts(), 1.0);
        eprintln!("DIAG dual hist counts={:?} diag={}", p.counts, p.history_diag);
        assert!(p.history_effective);
        assert_eq!(p.counts.0, 3, "护栏恰回升至 keep=3: {:?}", p.counts);
        assert_eq!(p.history_guard_promoted, 2);
        assert_eq!(p.history_changed, 5);
        // 无历史: 与基线逐帧动作一致, effective=0
        let p0 = screen_dual(&q, &screen_opts(), 0.0);
        assert!(!p0.history_effective);
        assert_eq!(p0.counts, base.counts);
        assert!(p0.history_diag.contains("reason=no_history"));
        // 坏值禁用
        for h in [f32::NAN, -0.5, 1.5] {
            let pb = screen_dual(&q, &screen_opts(), h);
            assert!(!pb.history_effective, "h={}", h);
            assert_eq!(pb.counts, base.counts);
        }
    }

    #[test]
    fn screen_dual_history_partial_downgrade_counts() {
        // 好帧 total 高, 次帧流量略低 total 落在基线线与历史线之间:
        // 基线 keep, 历史降权; keep 仍 >=3 护栏不触发。
        let mut q: Vec<FrameQuality> = (0..6).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.02)).collect();
        q.push(sq(170, 3.6, 1.3, 0.02, 82.0, 1.2, 0.02));
        q.push(sq(165, 3.7, 1.35, 0.02, 80.0, 1.25, 0.02));
        let base = screen(&q, &screen_opts());
        let p = screen_dual(&q, &screen_opts(), 0.99);
        eprintln!("DIAG dual partial base={:?} hist={:?} totals={:?} diag={}",
            base.counts, p.counts,
            p.scores.iter().map(|s| format!("{:.3}", s.total)).collect::<Vec<_>>(), p.history_diag);
        assert!(p.history_effective);
        assert_eq!(p.history_changed, 1, "total0.855 帧被历史降权");
        assert_eq!(p.counts, (6, 2, 0));
        assert_eq!(p.history_guard_promoted, 0);
    }

    #[test]
    fn screen_dual_history_arm_tightens_lines() {
        // 均匀好帧组内相对线全 keep; history 基线高时双线收紧:
        // down<0.85*1.2=1.02 全降权, excl<0.64*1.2=0.768 无排除。
        let q: Vec<FrameQuality> = (0..20).map(|i| sq(195 + (i % 5), 3.0, 1.0, 0.02, 100.0, 1.05, 0.45)).collect();
        let o = screen_opts();
        assert_eq!(super::screen_dual(&q, &o, 0.0).counts, (20, 0, 0));
        assert_eq!(super::screen_dual(&q, &o, -1.0).counts, (20, 0, 0));
        // 合并树 history 基线口径 0..=1: 1.2 越界禁用明示, 不收紧
        // (批10 副本 1.2 系数分支未合并, 不得冒充生效)。
        let p = super::screen_dual(&q, &o, 1.2);
        assert!(!p.history_effective, "越界基线须禁用: {}", p.history_diag);
        assert_eq!(p.counts, (20, 0, 0));
    }

    #[test]
    fn screen_uniform_gradient_group_not_mass_excluded() {
        // 真机复现: 117 张地景同渐变 spread0.89 总分高, 不得全排除
        let q: Vec<FrameQuality> = (0..117).map(|_| sq(200, 3.0, 1.0, 0.02, 100.0, 1.05, 0.89)).collect();
        let p = screen(&q, &screen_opts());
        assert_eq!(p.counts, (117, 0, 0), "同渐变组误排须为 0: {:?}", p.counts);
        eprintln!("DIAG uniform_gradient counts={} baseline={}", p.diag_counts(), p.baseline);
        // 地景口径同组全 keep
        let mut o = screen_opts(); o.landscape = true;
        let p2 = screen(&q, &o);
        assert_eq!(p2.counts, (117, 0, 0));
    }
}

/// Dual fallback: normalized lines (already group-relative via p25/p75 baselines)
/// plus historical same-scene baseline. history<=0/非有限/>1 禁用历史臂。
/// 动作口径与 screen 一致: 历史抬高降权线。原式 0.85*history<=0.85
/// 恒不高于基线降权线 0.85, 历史臂数学上永不触发 (本轮实测 changed=0);
/// 候选改 0.92*history (帧分低于历史中位 92% 降权, 系数待拍板) 与现行取 max。
/// 排除参考线 (0.75*history) 只进 baseline 明示, 排除仍仅硬坏门决定
/// (保守口径不变, 历史不新增排除)。护栏: 历史降级不得把 keep 压到
/// min(3,n) 以下——只回升被历史降级的帧 (基线 keep -> 历史非 keep,
/// 按 total 降序), 不回升基线本就降权/排除/手动排除的帧。
pub fn screen_dual(q: &[FrameQuality], o: &ScreenOptions, history_score: f32) -> ScreenPlan {
    let base = screen(q, o);
    let valid = history_score.is_finite() && history_score > 0.0 && history_score <= 1.0;
    if !valid || !o.enabled || q.is_empty() {
        let mut p = base;
        let reason = if !o.enabled { "screen_off" } else if q.is_empty() { "no_frames" } else { "no_history" };
        p.history_diag = format!(
            "requested={},effective=0,reason={},score={:.3},down_line=na,exclude_ref=na,changed=0,guard_promoted=0,keep={}",
            if history_score.is_finite() && history_score > 0.0 { 1 } else { 0 },
            reason, if history_score.is_finite() { history_score } else { 0.0 }, p.counts.0);
        return p;
    }
    let mut o2 = o.clone();
    let down = if o.downweight_score > 0.0 { o.downweight_score } else { 0.85 };
    let excl = if o.exclude_score > 0.0 { o.exclude_score } else { 0.45 };
    o2.downweight_score = down.max(0.92 * history_score);
    o2.exclude_score = excl.max(0.75 * history_score);
    let mut p = screen(q, &o2);
    // 护栏 keep>=min(3,n): 只回升历史降级帧。
    let floor = 3usize.min(q.len());
    let mut promoted = 0usize;
    if p.counts.0 < floor {
        let mut cand: Vec<usize> = (0..q.len()).filter(|&i|
            base.scores.get(i).map(|s| s.action) == Some(ScreenAction::Keep)
            && p.scores[i].action != ScreenAction::Keep).collect();
        cand.sort_by(|&a, &b| p.scores[b].total.total_cmp(&p.scores[a].total));
        for i in cand {
            if p.counts.0 >= floor { break; }
            match p.scores[i].action {
                ScreenAction::Downweight => p.counts.1 -= 1,
                ScreenAction::Exclude => p.counts.2 -= 1,
                ScreenAction::Keep => {}
            }
            p.scores[i].action = ScreenAction::Keep;
            p.scores[i].reason = ExcludeReason::None;
            p.scores[i].reason_approx = false;
            p.counts.0 += 1;
            promoted += 1;
        }
    }
    let changed = (0..q.len()).filter(|&i|
        base.scores.get(i).map(|s| s.action) != Some(p.scores[i].action)).count();
    p.history_effective = true;
    p.history_changed = changed;
    p.history_guard_promoted = promoted;
    p.history_diag = format!(
        "requested=1,effective=1,reason=ok,score={:.3},down_line={:.3},exclude_ref={:.3},changed={},guard_promoted={},keep={}",
        history_score, o2.downweight_score, o2.exclude_score, changed, promoted, p.counts.0);
    p.baseline.push_str(&format!(",history={:.3},history_down<{:.3},history_exclude_ref<{:.3},history_changed={},history_guard_promoted={}",
        history_score, o2.downweight_score, o2.exclude_score, changed, promoted));
    p.note.push_str(&format!(
        "筛片历史基线: score={:.3} 降权线抬至 {:.3} (排除参考 {:.3}, 排除仍仅硬坏), 历史变更 {} 帧, 护栏回升 {} 帧 (keep>={})\n",
        history_score, o2.downweight_score, o2.exclude_score, changed, promoted, floor));
    p
}
