//! 缩星候选档 R5+中心窗+f0.60 (spec star_shrink_nox=1, 默认关): noX 分离
//! 的 starless 显示域图由外部提供 (star_shrink_starless_file, 与成品
//! argb 同尺寸的 LE i32 argb 原始文件; 模型推理不在引擎内, 见集成
//! 规格), 本模块做门控自适应 gamma + 重合成:
//!   stars = clip(rgb - starless, 0, 1), s = luma(stars)
//!   peak31 = 31x31 最大滤波(s); scale = clip(p95(peak31)/0.55, 0.60, 1)
//!   lo/hi = 0.20/0.35 * scale; gamma = 1 + 0.5*smoothstep((peak31-lo)/(hi-lo))
//!   亮峰中心 = s 的 5x5 局部极大且 s >= hi; gamma-1 乘空间权重
//!   w(d): d<=R-3 为 1, smoothstep 羽化至 d=R=5 为 0
//!   out = clip(starless + stars * (s/peak31)^(gamma-1), 0, 1)  (RGB 等比)
//! 证据口径同 nox-verify centerwin 臂 (1024 显示域裁切): M45 半高
//! -19.4%/改动 0.747%, M42 半高 -15.4%/改动 0.328%, prom/背景无损;
//! 翼收益双组几乎全失 (-1.2%/-0.0%, 翼窗口 r5-15 在 R5 门控外),
//! 过 A 建议线靠半高单项, 验收线未定, 本档不作定版判定。
//! 关时不读文件不触像素, 逐字节不变; 开但 starless 缺失/尺寸不符/
//! 无亮峰时 effective=0 + reason 明示, 像素不动 (不静默劣化)。

use super::*;
use crate::store::BandStore;

pub const SHRINK_R: f32 = 5.0;
pub const SHRINK_FEATHER: f32 = 3.0;
pub const SHRINK_FLOOR: f32 = 0.60;
pub const SHRINK_REF_P95: f32 = 0.55;
pub const SHRINK_LO: f32 = 0.20;
pub const SHRINK_HI: f32 = 0.35;
pub const SHRINK_GAMMA_BRIGHT: f32 = 1.5;
/// NGC 类致密星云纹理门控: 默认档门覆盖 >2.5% (NGC 实测
/// 6.910%/changed 4.654%; 其余四组覆盖 <=~1.7%) 时回退
/// R4 + bright_hi x1.4286 档 (host 臂 changed 0.998%/
/// 半高 -6.8%); 回退后 changed 仍 >2% 则整段回退像素
/// effective=0 reason=changed_gate_fallback 明示。
pub const DENSITY_COVER_TRIGGER_PCT: f32 = 2.5;
pub const DENSITY_FALLBACK_R: f32 = 4.0;
pub const DENSITY_BRIGHT_FACTOR: f32 = 1.4286;
pub const CHANGED_FALLBACK_PCT: f32 = 2.0;

#[derive(Clone, Debug, Default)]
pub struct StarShrinkDiag {
    pub effective: bool,
    pub reason: String,
    pub scale: f32,
    pub lo: f32,
    pub hi: f32,
    pub p95_peak31: f32,
    pub n_bright: usize,
    pub gate_cover_pct: f32,
    pub changed_pct: f32,
    pub density_fallback: bool,
    pub radius_used: f32,
}

impl StarShrinkDiag {
    pub fn to_diag_string(&self) -> String {
        format!(
            "r{:.0}_f{:.2} scale={:.4} lo={:.4} hi={:.4} p95={:.4} bright={} gate_cover={:.3}% changed={:.3}% density_fallback={} changed_def=luma299_587_114_gt1dn_per_pixel",
            if self.radius_used > 0.0 { self.radius_used } else { SHRINK_R },
            SHRINK_FLOOR, self.scale, self.lo, self.hi,
            self.p95_peak31, self.n_bright, self.gate_cover_pct, self.changed_pct,
            if self.density_fallback { 1 } else { 0 }
        )
    }
}

/// 自适应 scale: p95 峰值低的场 (M42 类) 降 lo/hi 补强度,
/// floor 0.60 封底, 高峰场 (M45 类 scale~0.9976) 近恒等。
pub fn shrink_scale(p95_peak31: f32) -> f32 {
    (p95_peak31 / SHRINK_REF_P95).clamp(SHRINK_FLOOR, 1.0)
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// numpy percentile 默认 linear 插值口径。
fn percentile95(v: &[f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let rank = 0.95 * (s.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = (lo + 1).min(s.len() - 1);
    (s[lo] as f64 + (s[hi] as f64 - s[lo] as f64) * (rank - lo as f64)) as f32
}

/// peak31 邻域峰值: 中心对称 31x31 窗口 ——行 y-15..=y+15、
/// 列 x-15..=x+15 (edge 填充), 与 centerwin.py
/// maxfilter31_center 同口径。旧证据窗为非对称行 y-30..=y;
/// 中心窗 R5 双组数字见集成规格 (M45 改动 0.747%、
/// M42 改动 0.328%), 定版/验收待定, 不作判定。
fn maxfilter31(s: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut tmp = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut m = f32::MIN;
            for dx in -15i32..=15 {
                let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                m = m.max(s[y * w + xx]);
            }
            tmp[y * w + x] = m;
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut m = f32::MIN;
            for dy in -15i32..=15 {
                let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                m = m.max(tmp[yy * w + x]);
            }
            out[y * w + x] = m;
        }
    }
    out
}

/// 纯函数核心: rgb/starless 为交织 f32 RGB 0..1, 原地写回 rgb。
/// 无亮峰时不写像素, effective=false reason=no_bright_peaks。
pub fn star_shrink_apply(rgb: &mut [f32], starless: &[f32], w: usize, h: usize) -> StarShrinkDiag {
    star_shrink_apply_base(rgb, starless, starless, w, h)
}

/// 双开串联版: 星层仍由原 starless 分离, 重合成底图换成降噪后
/// starless (base); base=starless 时与单开逐字节一致。
pub fn star_shrink_apply_base(rgb: &mut [f32], starless: &[f32], base: &[f32], w: usize, h: usize) -> StarShrinkDiag {
    let n = w * h;
    let mut diag = StarShrinkDiag::default();
    if n == 0 || rgb.len() < n * 3 || starless.len() < n * 3 || base.len() < n * 3 {
        diag.reason = "bad_input".to_string();
        return diag;
    }
    let mut stars = vec![0f32; n * 3];
    let mut s = vec![0f32; n];
    for i in 0..n {
        for c in 0..3 {
            stars[i * 3 + c] = (rgb[i * 3 + c] - starless[i * 3 + c]).clamp(0.0, 1.0);
        }
        s[i] = 0.299 * stars[i * 3] + 0.587 * stars[i * 3 + 1] + 0.114 * stars[i * 3 + 2];
    }
    let peak = maxfilter31(&s, w, h);
    diag.p95_peak31 = percentile95(&peak);
    diag.scale = shrink_scale(diag.p95_peak31);
    diag.lo = SHRINK_LO * diag.scale;
    diag.hi = SHRINK_HI * diag.scale;
    // 亮峰中心 + 门控距离 (只须 d<=R 精确, 逐峰盖窗取 min);
    // 密度门控: 默认档覆盖超触发线回退 R4+bright 抬阈重算。
    let compute_gate = |bright_hi: f32, radius: f32| -> (usize, Vec<f32>, usize) {
        let mut dist = vec![f32::INFINITY; n];
        let mut n_bright = 0usize;
        let r = radius as i32;
        for y in 0..h {
            for x in 0..w {
                let v = s[y * w + x];
                if v < bright_hi { continue; }
                let mut is_max = true;
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let xx = x as i32 + dx;
                        let yy = y as i32 + dy;
                        if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 { continue; }
                        if s[yy as usize * w + xx as usize] > v + 1e-9 { is_max = false; }
                    }
                }
                if !is_max { continue; }
                n_bright += 1;
                for dy in -r..=r {
                    for dx in -r..=r {
                        let xx = x as i32 + dx;
                        let yy = y as i32 + dy;
                        if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 { continue; }
                        let d = ((dx * dx + dy * dy) as f32).sqrt();
                        let idx = yy as usize * w + xx as usize;
                        if d < dist[idx] { dist[idx] = d; }
                    }
                }
            }
        }
        let cover = dist.iter().filter(|&&d| d < radius).count();
        (n_bright, dist, cover)
    };
    let (nb, dist0, cover0) = compute_gate(diag.hi, SHRINK_R);
    diag.n_bright = nb;
    diag.radius_used = SHRINK_R;
    let mut dist = dist0;
    if nb > 0 && 100.0 * cover0 as f32 / n as f32 > DENSITY_COVER_TRIGGER_PCT {
        let (nb2, dist2, _cover2) =
            compute_gate(diag.hi * DENSITY_BRIGHT_FACTOR, DENSITY_FALLBACK_R);
        if nb2 > 0 {
            diag.n_bright = nb2;
            diag.radius_used = DENSITY_FALLBACK_R;
            diag.density_fallback = true;
            dist = dist2;
        }
    }
    if diag.n_bright == 0 {
        diag.reason = "no_bright_peaks".to_string();
        return diag;
    }
    let mut gate_cover = 0usize;
    let mut changed = 0usize;
    for i in 0..n {
        let pk = peak[i].max(1e-6);
        let t = ((pk - diag.lo) / (diag.hi - diag.lo)).clamp(0.0, 1.0);
        let gamma = 1.0 + (SHRINK_GAMMA_BRIGHT - 1.0) * smoothstep(t);
        let wgt = smoothstep((diag.radius_used - dist[i]) / SHRINK_FEATHER);
        if wgt > 0.0 {
            gate_cover += 1;
        }
        let g = 1.0 + (gamma - 1.0) * wgt;
        let ratio = (s[i] / pk).clamp(0.0, 1.0);
        let factor = if s[i] > 0.0 { ratio.max(1e-9).powf(g - 1.0) } else { 1.0 };
        // 分阶段 changed 口径: 缩星阶段相对未缩重合成 (base+stars),
        // 不含降噪底图差异 (总 changed 在 ai_chain 另计)。
        let y0 = 0.299 * (base[i*3] + stars[i*3]).clamp(0.0, 1.0)
            + 0.587 * (base[i*3+1] + stars[i*3+1]).clamp(0.0, 1.0)
            + 0.114 * (base[i*3+2] + stars[i*3+2]).clamp(0.0, 1.0);
        for c in 0..3 {
            rgb[i * 3 + c] = (base[i * 3 + c] + stars[i * 3 + c] * factor).clamp(0.0, 1.0);
        }
        let y1 = 0.299 * rgb[i * 3] + 0.587 * rgb[i * 3 + 1] + 0.114 * rgb[i * 3 + 2];
        if (y1 - y0).abs() > 1.0 / 255.0 {
            changed += 1;
        }
    }
    diag.gate_cover_pct = 100.0 * gate_cover as f32 / n as f32;
    diag.changed_pct = 100.0 * changed as f32 / n as f32;
    if diag.density_fallback && diag.changed_pct > CHANGED_FALLBACK_PCT {
        // changed 回退: 恢复未缩重合成 (base+stars), 明示未生效
        for i in 0..n {
            for c in 0..3 {
                rgb[i * 3 + c] = (base[i * 3 + c] + stars[i * 3 + c]).clamp(0.0, 1.0);
            }
        }
        diag.reason = "changed_gate_fallback".to_string();
        return diag;
    }
    diag.effective = true;
    diag
}

fn argb_to_rgb(px: i32) -> [f32; 3] {
    let u = px as u32;
    [
        ((u >> 16) & 0xFF) as f32 / 255.0,
        ((u >> 8) & 0xFF) as f32 / 255.0,
        (u & 0xFF) as f32 / 255.0,
    ]
}

fn rgb_to_argb(c: [f32; 3]) -> i32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u32;
    (0xFF00_0000u32 | (q(c[0]) << 16) | (q(c[1]) << 8) | q(c[2])) as i32
}

/// argb 平面入口: 读外部 starless argb 原始文件 (LE i32, 同尺寸),
/// 施加后写回。文件缺失/尺寸不符/无亮峰: effective=0 + reason,
/// 像素不动。内存: 全图 f32 交织 x2 + 平面, 大图分带化未做
/// (候选档保留项, 见集成规格)。
pub fn star_shrink_nox_argb(
    store: &mut BandStore,
    p_argb: i32,
    w: i32,
    h: i32,
    starless_path: Option<&str>,
) -> PRes<StarShrinkDiag> {
    let mut diag = StarShrinkDiag::default();
    let path = match starless_path {
        Some(p) if !p.is_empty() => p,
        _ => {
            diag.reason = "no_starless".to_string();
            return Ok(diag);
        }
    };
    let n = (w as usize) * (h as usize);
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => {
            diag.reason = "starless_unreadable".to_string();
            return Ok(diag);
        }
    };
    if bytes.len() != n * 4 {
        diag.reason = "starless_size_mismatch".to_string();
        return Ok(diag);
    }
    let mut starless = vec![0f32; n * 3];
    for i in 0..n {
        let px = i32::from_le_bytes([bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2], bytes[i * 4 + 3]]);
        starless[i * 3..i * 3 + 3].copy_from_slice(&argb_to_rgb(px));
    }
    let mut rgb = vec![0f32; n * 3];
    let mut y0 = 0;
    while y0 < h {
        let rows = 256.min(h - y0);
        let band = band_i(store, p_argb, w, y0, rows)?;
        for (j, &px) in band.iter().enumerate() {
            let i = (y0 as usize) * (w as usize) + j;
            rgb[i * 3..i * 3 + 3].copy_from_slice(&argb_to_rgb(px));
        }
        y0 += rows;
    }
    diag = star_shrink_apply(&mut rgb, &starless, w as usize, h as usize);
    if !diag.effective {
        return Ok(diag);
    }
    let mut y0 = 0;
    while y0 < h {
        let rows = 256.min(h - y0);
        let mut band = vec![0i32; (rows * w) as usize];
        for j in 0..band.len() {
            let i = (y0 as usize) * (w as usize) + j;
            band[j] = rgb_to_argb([rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]]);
        }
        store.write_band_i(p_argb, y0, &band, rows)?;
        y0 += rows;
    }
    Ok(diag)
}


/// AI 降噪阶段 diag (mi li 候选, 默认关): 模型不在引擎内,
/// provider 对 starless 施加 4 通道降噪 (sigma 原值) 后下发
/// denoised starless argb 文件 + sigma 原值; 材料缺失时
/// effective=0 reason=no_model 明示, 禁静默替代 sigma/代理降噪。
#[derive(Clone, Debug, Default)]
pub struct AiDenoiseDiag {
    pub effective: bool,
    pub reason: String,
    pub sigma: f32,
    /// 门控 diag: sigma 原始值 (钳 0.06 前) 与钳触发; alpha 恒 1。
    pub sigma_raw: f32,
    pub sigma_cap_hit: bool,
    pub changed_pct: f32,
    /// 归一/sigma 聚合域声明: global_scalar=主臂 (全局标量
    /// median/p99.9 + 归一 luma 水平差 sigma); per_channel
    /// 仅敏感性对照, 不作验收主臂。provider 下发时声明,
    /// 未声明按 global_scalar 明示, 不静默猜测。
    pub agg: String,
}
impl AiDenoiseDiag {
    pub fn to_diag_string(&self) -> String {
        format!("provider={} sigma={:.6} sigma_raw={:.6} sigma_used={:.6} cap_hit={} alpha=1.00 sigma_source={} agg={} changed={:.3}% changed_def=luma299_587_114_gt1dn_per_pixel",
            if self.effective { "external_denoised_starless" } else { "none" },
            self.sigma, self.sigma_raw, self.sigma,
            if self.sigma_cap_hit { 1 } else { 0 },
            if self.sigma > 0.0 { "provider_raw" } else { "missing" },
            if self.agg.is_empty() { "global_scalar" } else { &self.agg },
            self.changed_pct)
    }
}

fn read_argb_rgb(path: &str, n: usize) -> Result<Vec<f32>, &'static str> {
    let bytes = std::fs::read(path).map_err(|_| "unreadable")?;
    if bytes.len() != n * 4 { return Err("size_mismatch"); }
    let mut rgb = vec![0f32; n * 3];
    for i in 0..n {
        let px = i32::from_le_bytes([bytes[i*4],bytes[i*4+1],bytes[i*4+2],bytes[i*4+3]]);
        rgb[i*3..i*3+3].copy_from_slice(&argb_to_rgb(px));
    }
    Ok(rgb)
}


/// 逐通道三口径 (total 成品 vs 原成品): any/R/G/B 任一或单
/// 通道 |Δ|>1DN 像素占比 (分母 w*h) + RGB 有符号均值 DN。
/// luma changed 会掩盖单通道系统偏 (B -2DN 仅 0.228DN luma),
/// 五键恒写: any_changed/r_changed/g_changed/b_changed/
/// rgb_signed_mean_dn; 关/失败为全 0。像素路径零改。
#[derive(Clone, Copy, Default)]
struct ChannelStats { any: f32, rgb_pct: [f32; 3], signed_mean_dn: [f32; 3] }
fn channel_stats(rgb: &[f32], orig: &[f32], n: usize) -> ChannelStats {
    if n == 0 { return ChannelStats::default(); }
    let (mut any, mut per) = (0usize, [0usize; 3]);
    let mut sum = [0f64; 3];
    for i in 0..n {
        let mut hit = false;
        for c in 0..3 {
            let d = rgb[i*3+c] - orig[i*3+c];
            sum[c] += d as f64 * 255.0;
            if d.abs() > 1.0/255.0 { per[c] += 1; hit = true; }
        }
        if hit { any += 1; }
    }
    let pct = |k: usize| 100.0 * k as f32 / n as f32;
    ChannelStats { any: pct(any),
        rgb_pct: [pct(per[0]), pct(per[1]), pct(per[2])],
        signed_mean_dn: [ (sum[0]/n as f64) as f32, (sum[1]/n as f64) as f32, (sum[2]/n as f64) as f32 ] }
}

/// 双开串联入口 (A 序): nox starless 分离 -> 降噪只施 starless
/// (provider 文件) -> 缩星只施星层 -> 重合成。任一阶段失败只
/// 降级该阶段: 降噪材料缺失时缩星照常, 缩星无亮峰时降噪照常;
/// 两阶段皆未生效像素不动。返回 (缩星 diag, 降噪 diag, 链路 diag)。
#[allow(clippy::too_many_arguments)]
pub fn ai_chain_argb(
    store: &mut BandStore, p_argb: i32, w: i32, h: i32,
    shrink_on: bool, denoise_on: bool,
    starless_path: Option<&str>, denoised_path: Option<&str>,
    sigma: f32, sigma_raw: f32, sigma_cap_hit: bool,
    denoise_provider_reason: &str, agg: &str,
) -> PRes<(StarShrinkDiag, AiDenoiseDiag, String)> {
    let mut sd = StarShrinkDiag::default();
    let mut dd = AiDenoiseDiag::default();
    dd.agg = match agg {
        "per_channel" => "per_channel".to_string(),
        _ => "global_scalar".to_string(),
    };
    if sigma.is_finite() && sigma > 0.0 { dd.sigma = sigma; }
    if sigma_raw.is_finite() && sigma_raw > 0.0 { dd.sigma_raw = sigma_raw; }
    dd.sigma_cap_hit = sigma_cap_hit;
    let n = (w as usize) * (h as usize);
    // 降噪 provider 门: 无 denoised 文件 = mi li 材料/模型缺失,
    // reason 用 provider 白名单口径 (默认 no_model), 不猜测替代。
    let mut denoised: Option<Vec<f32>> = None;
    if denoise_on && denoise_provider_reason == "scene_landscape" {
        // 景观场景门控关: 即使 denoised 文件已下发也不施加,
        // effective=0 明示, 像素不动 (镇安 lap 反升证据)。
        dd.reason = "scene_landscape".to_string();
    } else if denoise_on {
        match denoised_path {
            Some(path) if !path.is_empty() => {
                if dd.sigma <= 0.0 {
                    dd.reason = "sigma_missing".to_string();
                } else {
                    match read_argb_rgb(path, n) {
                        Ok(v) => denoised = Some(v),
                        Err("unreadable") => dd.reason = "denoised_unreadable".to_string(),
                        Err(_) => dd.reason = "denoised_size_mismatch".to_string(),
                    }
                }
            }
            _ => {
                dd.reason = if denoise_provider_reason.is_empty() {
                    "no_model".to_string()
                } else { denoise_provider_reason.to_string() };
            }
        }
    }
    // starless 分离底图: 双阶段共用; 缺失时两阶段皆降级明示
    // (降噪已有更具体的 provider reason 时保留)。
    let starless = match starless_path {
        Some(path) if !path.is_empty() => match read_argb_rgb(path, n) {
            Ok(v) => Some(v),
            Err("unreadable") => { sd.reason = "starless_unreadable".to_string(); None }
            Err(_) => { sd.reason = "starless_size_mismatch".to_string(); None }
        },
        _ => { sd.reason = "no_starless".to_string(); None }
    };
    // 分阶段 changed: denoise=denoised vs starless, shrink=
    // 缩星相对未缩重合成, total=成品 vs 原图 (luma >1DN);
    // changed 定义: |Δ(0.299R+0.587G+0.114B)|>1/255 (严格大于1DN),
    // 分母=w*h 像素 (非3*w*h通道样本), alpha 不计; 验收口径待拍板, 三者恒并报。
    let chain = |sd: &StarShrinkDiag, dd: &AiDenoiseDiag, total: f32, cs: &ChannelStats| format!(
        "order=nox>denoise_starless>shrink_stars>recompose denoise_eff={} shrink_eff={} base={} agg={} denoise_changed={:.3}% shrink_changed={:.3}% total_changed={:.3}% changed_def=luma299_587_114_gt1dn_per_pixel any_changed={:.3}% r_changed={:.3}% g_changed={:.3}% b_changed={:.3}% rgb_signed_mean_dn={:.3}/{:.3}/{:.3} channel_def=any_rgb_gt1dn_per_pixel_total",
        if dd.effective {1} else {0}, if sd.effective {1} else {0},
        if dd.effective {"denoised_starless"} else {"starless"},
        if dd.agg.is_empty() { "global_scalar" } else { &dd.agg },
        dd.changed_pct, sd.changed_pct, total,
        cs.any, cs.rgb_pct[0], cs.rgb_pct[1], cs.rgb_pct[2],
        cs.signed_mean_dn[0], cs.signed_mean_dn[1], cs.signed_mean_dn[2]);
    let starless = match starless {
        Some(v) => v,
        None => {
            if denoise_on && dd.reason.is_empty() { dd.reason = "no_starless".to_string(); }
            if !shrink_on { sd.reason.clear(); }
            return Ok((sd.clone(), dd.clone(), chain(&sd, &dd, 0.0, &ChannelStats::default())));
        }
    };
    if !shrink_on { sd.reason.clear(); }
    // 读成品 rgb
    let mut rgb = vec![0f32; n * 3];
    let mut y0 = 0;
    while y0 < h {
        let rows = 256.min(h - y0);
        let band = band_i(store, p_argb, w, y0, rows)?;
        for (j, &px) in band.iter().enumerate() {
            let i = (y0 as usize) * (w as usize) + j;
            rgb[i*3..i*3+3].copy_from_slice(&argb_to_rgb(px));
        }
        y0 += rows;
    }
    let orig = rgb.clone();
    if let Some(dn) = &denoised {
        let mut changed = 0usize;
        for i in 0..n {
            let y = |v: &[f32]| 0.299*v[i*3] + 0.587*v[i*3+1] + 0.114*v[i*3+2];
            if (y(dn) - y(&starless)).abs() > 1.0/255.0 { changed += 1; }
        }
        dd.changed_pct = 100.0 * changed as f32 / n.max(1) as f32;
        dd.effective = true;
    }
    let base: &[f32] = if dd.effective { denoised.as_deref().unwrap() } else { &starless };
    if shrink_on {
        sd = star_shrink_apply_base(&mut rgb, &starless, base, w as usize, h as usize);
        if !sd.effective && dd.effective {
            // 缩星降级 (无亮峰) 不吞降噪: 底图换 denoised, 星层原样
            for i in 0..n { for c in 0..3 {
                let stars = (orig[i*3+c] - starless[i*3+c]).clamp(0.0, 1.0);
                rgb[i*3+c] = (base[i*3+c] + stars).clamp(0.0, 1.0);
            } }
        }
    } else if dd.effective {
        for i in 0..n { for c in 0..3 {
            let stars = (orig[i*3+c] - starless[i*3+c]).clamp(0.0, 1.0);
            rgb[i*3+c] = (base[i*3+c] + stars).clamp(0.0, 1.0);
        } }
    }
    let total_changed = if sd.effective || dd.effective {
        let mut ch = 0usize;
        for i in 0..n {
            let y = |v: &[f32]| 0.299*v[i*3] + 0.587*v[i*3+1] + 0.114*v[i*3+2];
            if (y(&rgb) - y(&orig)).abs() > 1.0/255.0 { ch += 1; }
        }
        100.0 * ch as f32 / n.max(1) as f32
    } else { 0.0 };
    if sd.effective || dd.effective {
        let mut y0 = 0;
        while y0 < h {
            let rows = 256.min(h - y0);
            let mut band = vec![0i32; (rows * w) as usize];
            for j in 0..band.len() {
                let i = (y0 as usize) * (w as usize) + j;
                band[j] = rgb_to_argb([rgb[i*3], rgb[i*3+1], rgb[i*3+2]]);
            }
            store.write_band_i(p_argb, y0, &band, rows)?;
            y0 += rows;
        }
    }
    Ok((sd.clone(), dd.clone(), chain(&sd, &dd, total_changed, &channel_stats(&rgb, &orig, n))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denoise_diag_agg_defaults_global_scalar() {
        let d = AiDenoiseDiag::default();
        assert!(d.to_diag_string().contains("agg=global_scalar"), "{}", d.to_diag_string());
        let d2 = AiDenoiseDiag { agg: "per_channel".into(), ..Default::default() };
        assert!(d2.to_diag_string().contains("agg=per_channel"));
    }

    #[test]
    fn channel_stats_exposes_single_channel_bias() {
        // 4px: B 全 -2DN, R 一像素 +2DN; luma 口径会掩盖 B 偏
        let orig = vec![0.2f32; 12];
        let mut rgb = orig.clone();
        for i in 0..4 { rgb[i*3+2] -= 2.0/255.0; }
        rgb[0] += 2.0/255.0;
        let cs = channel_stats(&rgb, &orig, 4);
        assert!((cs.any - 100.0).abs() < 1e-4);
        assert!((cs.rgb_pct[0] - 25.0).abs() < 1e-4);
        assert_eq!(cs.rgb_pct[1], 0.0);
        assert!((cs.rgb_pct[2] - 100.0).abs() < 1e-4);
        assert!((cs.signed_mean_dn[2] + 2.0).abs() < 1e-3);
        let z = channel_stats(&orig, &orig, 4);
        assert_eq!((z.any, z.rgb_pct, z.signed_mean_dn), (0.0, [0.0;3], [0.0;3]));
    }

    #[test]
    fn shrink_scale_floor_and_identity() {
        assert_eq!(shrink_scale(0.0), 0.60);
        assert_eq!(shrink_scale(0.2323), 0.60); // M42 p95: floor 决定
        assert!((shrink_scale(0.5487) - 0.9976).abs() < 1e-3); // M45 近恒等
        assert_eq!(shrink_scale(0.9), 1.0);
    }

    #[test]
    fn gated_gamma_shrinks_wing_keeps_peak_and_far() {
        // 64x64: 中心亮星 (峰 0.9, 翼裙), 远处弱星, starless 全 0.05
        let (w, h) = (64usize, 64usize);
        let mut rgb = vec![0.05f32; w * h * 3];
        let sl = vec![0.05f32; w * h * 3];
        let set = |rgb: &mut [f32], x: usize, y: usize, v: f32| {
            for c in 0..3 {
                rgb[(y * w + x) * 3 + c] = v;
            }
        };
        set(&mut rgb, 32, 32, 0.95);
        set(&mut rgb, 34, 32, 0.35); // d=2 翼, 门内 w=1
        set(&mut rgb, 40, 32, 0.35); // d=8 门外
        set(&mut rgb, 8, 8, 0.20); // 弱星远离亮峰
        let orig = rgb.clone();
        let d = star_shrink_apply(&mut rgb, &sl, w, h);
        assert!(d.effective, "diag {:?}", d);
        assert_eq!(d.n_bright, 1);
        let at = |rgb: &[f32], x: usize, y: usize| rgb[(y * w + x) * 3];
        assert!((at(&rgb, 32, 32) - 0.95).abs() < 1e-6, "峰保住 {}", at(&rgb, 32, 32));
        assert!(at(&rgb, 34, 32) < at(&orig, 34, 32) - 0.05, "门内翼压低 {}", at(&rgb, 34, 32));
        assert!((at(&rgb, 40, 32) - 0.35).abs() < 1e-6, "门外不动 {}", at(&rgb, 40, 32));
        assert!((at(&rgb, 8, 8) - 0.20).abs() < 1e-6, "弱星不动 {}", at(&rgb, 8, 8));
    }

    #[test]
    fn dual_base_recompose_keeps_shrink_and_denoised_base() {
        let (w, h) = (64usize, 64usize);
        let mut rgb = vec![0.05f32; w * h * 3];
        let sl = vec![0.05f32; w * h * 3];
        let base = vec![0.03f32; w * h * 3]; // 降噪后底图更暗
        rgb[(32 * w + 32) * 3] = 0.95; rgb[(32 * w + 32) * 3 + 1] = 0.95; rgb[(32 * w + 32) * 3 + 2] = 0.95;
        let d = star_shrink_apply_base(&mut rgb, &sl, &base, w, h);
        assert!(d.effective);
        assert!((rgb[0] - 0.03).abs() < 1e-6, "远处=denoised底图 {}", rgb[0]);
        assert!((rgb[(32 * w + 32) * 3] - 0.93).abs() < 1e-6, "峰=底图+星层 {}", rgb[(32*w+32)*3]);
    }

    #[test]
    fn denoise_diag_reports_sigma_gate() {
        let d = AiDenoiseDiag { effective: true, sigma: 0.06,
            sigma_raw: 0.16773, sigma_cap_hit: true, ..Default::default() };
        let s = d.to_diag_string();
        assert!(s.contains("sigma_raw=0.167730"), "{s}");
        assert!(s.contains("sigma_used=0.060000"), "{s}");
        assert!(s.contains("cap_hit=1"), "{s}");
        assert!(s.contains("alpha=1.00"), "{s}");
    }

    #[test]
    fn dense_field_triggers_density_fallback() {
        // 256x256 每 8px 一亮峰 (峰 .9 翼 .45): 覆盖远超 2.5%
        let (w, h) = (256usize, 256usize);
        let mut rgb = vec![0.05f32; w * h * 3];
        let sl = vec![0.05f32; w * h * 3];
        for gy in (4..h).step_by(8) {
            for gx in (4..w).step_by(8) {
                for dy in -2i32..=2 { for dx in -2i32..=2 {
                    let v = if dx == 0 && dy == 0 { 0.95 } else { 0.50 };
                    let idx = ((gy as i32 + dy) as usize * w + (gx as i32 + dx) as usize) * 3;
                    rgb[idx] = v; rgb[idx + 1] = v; rgb[idx + 2] = v;
                } }
            }
        }
        let d = star_shrink_apply(&mut rgb, &sl, w, h);
        assert!(d.density_fallback, "diag {:?}", d);
        assert_eq!(d.radius_used, DENSITY_FALLBACK_R);
        assert!(d.to_diag_string().contains("density_fallback=1"));
    }

    #[test]
    fn sparse_field_no_density_fallback() {
        let (w, h) = (256usize, 256usize);
        let mut rgb = vec![0.05f32; w * h * 3];
        let sl = vec![0.05f32; w * h * 3];
        let idx = (128 * w + 128) * 3;
        rgb[idx] = 0.95; rgb[idx + 1] = 0.95; rgb[idx + 2] = 0.95;
        let d = star_shrink_apply(&mut rgb, &sl, w, h);
        assert!(d.effective && !d.density_fallback, "diag {:?}", d);
        assert_eq!(d.radius_used, SHRINK_R);
    }

    #[test]
    fn no_bright_peaks_is_explicit_noop() {
        let (w, h) = (32usize, 32usize);
        let mut rgb = vec![0.10f32; w * h * 3];
        let sl = vec![0.08f32; w * h * 3];
        let orig = rgb.clone();
        let d = star_shrink_apply(&mut rgb, &sl, w, h);
        assert!(!d.effective);
        assert_eq!(d.reason, "no_bright_peaks");
        assert_eq!(rgb, orig, "effective=0 像素逐字节不动");
    }
}

// ===== S1 超峰实验档 (默认关, 合并列车副本) =====
// 机制冻结同 s1-exceed-verify 预登记: 峰值钳制核 amp=A s=0.90
// beta2.5 rmax15 + 核流量缺额 sin^2(pi(r-5)/10) 返还 r5-15 环带
// + gentle satonly; 生成峰/alpha/A 同 S1 算子 (nox 星层 7x7
// thr25DN NMS12 cap4000)。证据: 计数组半高降 6.56-8.87%,
// 超峰中位 0DN, 弱 prom 中位 0.9983-1.0000/<0.9 占比 0%;
// 代价 changed any 1.41-12.17%, 流量 -0.52~-2.03%, 强星
// r15 流量 <0.9 占比 1.29-7.81% (补件)。依赖外部 starless
// 文件: ORT 砍除后 App 内无 starless 来源, 开而无文件
// effective=0 reason=no_model_pack 明示, 不静默、不冒充可用;
// 二期可选包下发 starless 后同算子生效。
#[derive(Clone, Debug, Default)]
pub struct S1ExceedDiag {
    pub effective: bool,
    pub reason: String,
    pub gen_peaks: usize,
    pub used: usize,
    pub alpha_median: f32,
    pub changed_pct: f32,
    pub any_changed_pct: f32,
    pub rgb_changed_pct: [f32; 3],
    pub rgb_signed_mean_dn: [f32; 3],
    pub satonly_capped_px: usize,
}
impl S1ExceedDiag {
    pub fn to_diag_string(&self) -> String {
        format!("mode=s1_exceed s=0.90 beta=2.5 rmax=15 annulus=sin2_r5_15 gen_peaks={} used={} alpha_median={:.3} changed={:.3}% satonly_capped_px={} changed_def=luma299_587_114_gt1dn_per_pixel any_changed={:.3}% r_changed={:.3}% g_changed={:.3}% b_changed={:.3}% rgb_signed_mean_dn={:.3}/{:.3}/{:.3} channel_def=any_rgb_gt1dn_per_pixel_total",
            self.gen_peaks, self.used, self.alpha_median, self.changed_pct, self.satonly_capped_px,
            self.any_changed_pct, self.rgb_changed_pct[0], self.rgb_changed_pct[1],
            self.rgb_changed_pct[2], self.rgb_signed_mean_dn[0],
            self.rgb_signed_mean_dn[1], self.rgb_signed_mean_dn[2])
    }
}

pub fn s1_exceed_apply(rgb: &mut [f32], starless: &[f32], w: usize, h: usize) -> S1ExceedDiag {
    let n = w * h;
    let mut diag = S1ExceedDiag::default();
    if n == 0 || rgb.len() < n * 3 || starless.len() < n * 3 {
        diag.reason = "bad_input".to_string();
        return diag;
    }
    // DN 域 (0..255) 与原型逐字同口径
    let orig: Vec<f32> = rgb.iter().map(|v| v * 255.0).collect();
    let sl: Vec<f32> = starless.iter().map(|v| v * 255.0).collect();
    let lum = |img: &[f32], i: usize| 0.299 * img[i*3] + 0.587 * img[i*3+1] + 0.114 * img[i*3+2];
    let star_y: Vec<f32> = (0..n).map(|i| lum(&orig, i) - lum(&sl, i)).collect();
    // 生成峰: 7x7 局部极大 thr25, 降序 NMS12 cap4000
    let mut cand: Vec<(usize, usize, f32)> = Vec::new();
    for y in 0..h { for x in 0..w {
        let v = star_y[y*w+x];
        if v < 25.0 { continue; }
        let mut mx = f32::MIN;
        for dy in -3i32..=3 { for dx in -3i32..=3 {
            let xx = x as i32 + dx; let yy = y as i32 + dy;
            if xx >= 0 && yy >= 0 && xx < w as i32 && yy < h as i32 {
                mx = mx.max(star_y[yy as usize*w + xx as usize]);
            }
        }}
        if v >= mx { cand.push((y, x, v)); }
    }}
    cand.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut occ = vec![false; n];
    let mut peaks: Vec<(usize, usize)> = Vec::new();
    for (y, x, _) in cand {
        if occ[y*w+x] { continue; }
        peaks.push((y, x));
        for yy in y.saturating_sub(12)..=(y+12).min(h-1) {
            for xx in x.saturating_sub(12)..=(x+12).min(w-1) { occ[yy*w+xx] = true; }
        }
        if peaks.len() >= 4000 { break; }
    }
    diag.gen_peaks = peaks.len();
    let rmax = 15i32;
    let mut out = orig.clone();
    let mut alphas: Vec<f32> = Vec::new();
    // 环带权重和 (circ 内)
    let mut wsum = 0f64;
    for dy in -rmax..=rmax { for dx in -rmax..=rmax {
        let r = ((dx*dx + dy*dy) as f32).sqrt();
        if r <= 15.0 && r >= 5.0 { wsum += (std::f32::consts::PI*(r-5.0)/10.0).sin().powi(2) as f64; }
    }}
    for (y, x) in peaks {
        if (y as i32) < rmax || (x as i32) < rmax || y as i32 >= h as i32 - rmax || x as i32 >= w as i32 - rmax { continue; }
        // 径向剖面 r0..10 环均值 -> 半高半径 (log 插值, clip 1..6, 缺省 2)
        let mut prof = [0f32; 11];
        for (ri, p) in prof.iter_mut().enumerate() {
            let (mut sum, mut cnt) = (0f64, 0usize);
            for dy in -rmax..=rmax { for dx in -rmax..=rmax {
                let r = ((dx*dx + dy*dy) as f32).sqrt();
                if r >= ri as f32 - 0.5 && r < ri as f32 + 0.5 {
                    sum += star_y[(y as i32+dy) as usize*w + (x as i32+dx) as usize] as f64; cnt += 1;
                }
            }}
            *p = if cnt > 0 { (sum / cnt as f64) as f32 } else { 0.0 };
        }
        let mut rh = 2.0f32;
        if prof[0] > 0.0 {
            let half = prof[0] / 2.0;
            for r in 1..prof.len() {
                if prof[r] <= half {
                    rh = if prof[r-1] <= 0.0 || prof[r] <= 0.0 || prof[r-1] == prof[r] { r as f32 }
                        else { (r-1) as f32 + (prof[r-1].ln()-half.ln())/(prof[r-1].ln()-prof[r].ln()) };
                    break;
                }
            }
        }
        let rh = rh.clamp(1.0, 6.0);
        let beta = 2.5f32;
        let alpha = rh / (2f32.powf(1.0/beta) - 1.0).sqrt();
        alphas.push(alpha);
        let a: [f32; 3] = [0,1,2].map(|c| (orig[(y*w+x)*3+c] - sl[(y*w+x)*3+c]).max(0.0));
        // 缺额 (circ 内 model-core 逐通道和)
        let mut deficit = [0f64; 3];
        for dy in -rmax..=rmax { for dx in -rmax..=rmax {
            let r2 = (dx*dx + dy*dy) as f32;
            if r2 > 225.0 { continue; }
            for c in 0..3 {
                let model = a[c] * (1.0 + r2/(alpha*alpha)).powf(-beta);
                let a2 = alpha * 0.90;
                let core = a[c] * (1.0 + r2/(a2*a2)).powf(-beta);
                deficit[c] += (model - core) as f64;
            }
        }}
        for dy in -rmax..=rmax { for dx in -rmax..=rmax {
            let r2 = (dx*dx + dy*dy) as f32;
            if r2 > 225.0 { continue; }
            let r = r2.sqrt();
            let wgt = if r >= 5.0 { (std::f32::consts::PI*(r-5.0)/10.0).sin().powi(2) } else { 0.0 };
            let idx = (y as i32+dy) as usize*w + (x as i32+dx) as usize;
            let mut delta = [0f32; 3];
            let (mut mmax, mut cmax, mut amax) = (f32::MIN, f32::MIN, f32::MIN);
            for c in 0..3 {
                let model = a[c] * (1.0 + r2/(alpha*alpha)).powf(-beta);
                let a2 = alpha * 0.90;
                let core = a[c] * (1.0 + r2/(a2*a2)).powf(-beta);
                let ann = (wgt as f64 / wsum * deficit[c]) as f32;
                delta[c] = core + ann - model;
                mmax = mmax.max(model); cmax = cmax.max(core); amax = amax.max(ann);
            }
            if mmax > 0.5 || cmax > 0.5 || amax > 0.01 {
                for c in 0..3 { out[idx*3+c] += delta[c]; }
            }
        }}
        diag.used += 1;
    }
    if diag.used == 0 {
        diag.reason = "no_bright_peaks".to_string();
        return diag;
    }
    alphas.sort_by(|a, b| a.total_cmp(b));
    diag.alpha_median = alphas[alphas.len()/2];
    // gentle satonly + changed (luma + any/逐通道五键同域:
    // DN 浮点 out vs orig, |Δ|>1DN 严格, 分母像素数)
    let mut changed = 0usize;
    let mut any_changed = 0usize;
    let mut rgb_changed = [0usize; 3];
    let mut rgb_signed = [0f64; 3];
    for i in 0..n {
        let sat_orig = (0..3).any(|c| orig[i*3+c] >= 254.0);
        let cap = if sat_orig { 255.0 } else { 253.0 };
        let mut capped = false;
        for c in 0..3 {
            let v = out[i*3+c].min(orig[i*3+c].max(cap));
            if out[i*3+c] - v > 0.01 { capped = true; }
            out[i*3+c] = v;
        }
        if capped { diag.satonly_capped_px += 1; }
        if (lum(&out, i) - lum(&orig, i)).abs() > 1.0 { changed += 1; }
        let mut any_c = false;
        for c in 0..3 {
            let d = out[i*3+c] - orig[i*3+c];
            if d.abs() > 1.0 { rgb_changed[c] += 1; any_c = true; }
            rgb_signed[c] += d as f64;
        }
        if any_c { any_changed += 1; }
        for c in 0..3 { rgb[i*3+c] = (out[i*3+c] / 255.0).clamp(0.0, 1.0); }
    }
    diag.changed_pct = 100.0 * changed as f32 / n as f32;
    diag.any_changed_pct = 100.0 * any_changed as f32 / n as f32;
    for c in 0..3 {
        diag.rgb_changed_pct[c] = 100.0 * rgb_changed[c] as f32 / n as f32;
        diag.rgb_signed_mean_dn[c] = (rgb_signed[c] / n as f64) as f32;
    }
    diag.effective = true;
    diag
}

/// argb 平面入口: starless 文件缺失 -> no_model_pack (ORT 砍除后
/// App 内无来源的显式降级); 尺寸不符/无峰同明示, 像素不动。
pub fn s1_exceed_argb(store: &mut BandStore, p_argb: i32, w: i32, h: i32,
    starless_path: Option<&str>) -> PRes<S1ExceedDiag> {
    let mut diag = S1ExceedDiag::default();
    let path = match starless_path {
        Some(p) if !p.is_empty() => p,
        _ => { diag.reason = "no_model_pack".to_string(); return Ok(diag); }
    };
    let n = (w as usize) * (h as usize);
    let starless = match read_argb_rgb(path, n) {
        Ok(v) => v,
        Err("unreadable") => { diag.reason = "starless_unreadable".to_string(); return Ok(diag); }
        Err(_) => { diag.reason = "starless_size_mismatch".to_string(); return Ok(diag); }
    };
    let mut rgb = vec![0f32; n * 3];
    let mut y0 = 0;
    while y0 < h {
        let rows = 256.min(h - y0);
        let band = band_i(store, p_argb, w, y0, rows)?;
        for (j, &px) in band.iter().enumerate() {
            let i = (y0 as usize) * (w as usize) + j;
            rgb[i*3..i*3+3].copy_from_slice(&argb_to_rgb(px));
        }
        y0 += rows;
    }
    diag = s1_exceed_apply(&mut rgb, &starless, w as usize, h as usize);
    if !diag.effective { return Ok(diag); }
    let mut y0 = 0;
    while y0 < h {
        let rows = 256.min(h - y0);
        let mut band = vec![0i32; (rows * w) as usize];
        for j in 0..band.len() {
            let i = (y0 as usize) * (w as usize) + j;
            band[j] = rgb_to_argb([rgb[i*3], rgb[i*3+1], rgb[i*3+2]]);
        }
        store.write_band_i(p_argb, y0, &band, rows)?;
        y0 += rows;
    }
    Ok(diag)
}
