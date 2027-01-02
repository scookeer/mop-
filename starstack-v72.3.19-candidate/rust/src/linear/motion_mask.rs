//! R39 时序运动一致性天地分割模块 (Temporal Motion Consistency Sky/Foreground Mask)。
//!
//! 物理原理:
//! 对于固定三脚架拍摄的星野序列，对比同一像素在两种坐标系下的时序离散度:
//! - `v_static`: 未对齐（地面静止坐标系）帧序列的时序离散度。地景处仅含噪声（低），旋转星空处星点扫过（高）。
//! - `v_sky`: 星空对齐（天球静止坐标系）帧序列的时序离散度。星空处星点锁定仅含噪声（低），地景/树枝/灯光被拖移（高）。
//!
//! 归一化对比度分数:
//!   `score = (v_static - v_sky) / (v_static + v_sky + eps)` ∈ [-1, 1]
//!   - score > 0 → 倾向天空（随天球对齐更稳定）
//!   - score < 0 → 倾向地景（在脚架静态坐标系更稳定）
//!
//! 该物理量完全独立于绝对亮度，不受银河核心亮度、暗云、光污染渐变或曝光/ISO 缩放影响，
//! 从根源上杜绝“银河正下方把暗夜空误判为地景黑雾”的现象。
//! 在无纹理平场区域（`v_static` 与 `v_sky` 同时低于噪声门限时），平滑回退到先验蒙版 `prior_sky` ∈ [0, 1]。

/// 计算单像素归一化运动一致性分数 ∈ [-1, 1]。
/// - 正值: 天空（星点对齐后更静止）
/// - 负值: 地景（脚架原位更静止）
#[inline]
pub fn motion_consistency_score(v_static: f32, v_sky: f32, eps: f32) -> f32 {
    let vs = if v_static.is_finite() { v_static.max(0.0) } else { 0.0 };
    let vk = if v_sky.is_finite() { v_sky.max(0.0) } else { 0.0 };
    let e = if eps.is_finite() && eps > 0.0 { eps } else { 1e-6 };
    ((vs - vk) / (vs + vk + e)).clamp(-1.0, 1.0)
}

/// 计算单像素运动证据置信度 ∈ [0, 1]。
/// 当 `max(v_static, v_sky)` 接近噪声底噪时置信度趋于 0（无星纯暗空或无纹理暗地面），
/// 随运动信号超过 `noise_floor` 平滑升至 1。
#[inline]
pub fn motion_confidence(v_static: f32, v_sky: f32, noise_floor: f32) -> f32 {
    let vs = if v_static.is_finite() { v_static.max(0.0) } else { 0.0 };
    let vk = if v_sky.is_finite() { v_sky.max(0.0) } else { 0.0 };
    let nf = if noise_floor.is_finite() && noise_floor > 0.0 { noise_floor } else { 1e-4 };
    let peak = vs.max(vk);
    let t = ((peak - nf) / (2.0 * nf)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 融合时序运动证据与先验天空蒙版 `prior_sky` ∈ [0, 1]，输出最终天空概率 ∈ [0, 1]。
/// - `gain`: 分数到 logits 的陡度（推荐 4.0..=6.0）。
/// - 当证据置信度高时由物理运动主导；无纹理区平滑回退至 `prior_sky`。
#[inline]
pub fn motion_sky_probability(
    v_static: f32,
    v_sky: f32,
    prior_sky: f32,
    noise_floor: f32,
    eps: f32,
    gain: f32,
) -> f32 {
    let score = motion_consistency_score(v_static, v_sky, eps);
    let conf = motion_confidence(v_static, v_sky, noise_floor);
    let prior = if prior_sky.is_finite() { prior_sky.clamp(0.0, 1.0) } else { 0.5 };
    let g = if gain.is_finite() && gain > 0.0 { gain } else { 5.0 };
    let p_motion = 1.0 / (1.0 + (-g * score).exp());
    (conf * p_motion + (1.0 - conf) * prior).clamp(0.0, 1.0)
}

/// 从一组标量样本计算鲁棒离散度 (1.4826 * MAD)，忽略 NaN/Inf。
pub fn robust_mad_sigma(samples: &[f32]) -> f32 {
    let mut vals: Vec<f32> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.len() < 2 {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let med = vals[vals.len() / 2];
    let mut devs: Vec<f32> = vals.iter().map(|&v| (v - med).abs()).collect();
    devs.sort_by(|a, b| a.total_cmp(b));
    1.4826 * devs[devs.len() / 2]
}

/// v68.28: motion 置信标定 v2。ds=2 面积平均后噪声底更低、星点证据
/// 被 2x2 平均稀释, 旧门限 (peak-nf)/(2nf) 升得太慢: 纯天空多数格
/// conf 中等、p_motion≈0.5, 与 prior=1 线性混合把天空 mk 拉到 ≈0.93
/// (合成混入约 6% 参考单帧)。v2 门限提前: (peak-0.7nf)/(1.3nf)。
#[inline]
pub fn motion_confidence_v2(v_static: f32, v_sky: f32, noise_floor: f32) -> f32 {
    let vs = if v_static.is_finite() { v_static.max(0.0) } else { 0.0 };
    let vk = if v_sky.is_finite() { v_sky.max(0.0) } else { 0.0 };
    let nf = if noise_floor.is_finite() && noise_floor > 0.0 { noise_floor } else { 1e-4 };
    let peak = vs.max(vk);
    let t = ((peak - 0.7 * nf) / (1.3 * nf)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// v68.28: motion 概率 v2 —— logit 域非对称融合, 治天空软塌。
/// 旧: p = conf*sigmoid(gain*score) + (1-conf)*prior, 无星天空
/// score≈噪声、conf 中等时 p 被系统性拉离 1 (实测纯天空 mk≈0.93,
/// 过渡像素占全图 32-42%)。v2: logit(p) = logit(prior 钳 [0.02,0.98])
/// + conf*gain*score —— 先验极端值 (DP 脊上=1/脊下=0) 需要强反证才翻:
/// 纯天空弱噪声证据只把 mk 从 0.98 挪到 0.96-0.99; 树冠 prior=1 但
/// score≈-0.7/conf≈1 时 logit 3.9-9*0.7<0 翻成地面; 脊线误置入
/// 天空 (prior=0) 强天空证据同样能翻回。gain 默认 9 (SF_MOTION_GAIN)。
#[inline]
pub fn motion_sky_probability_v2(
    v_static: f32,
    v_sky: f32,
    prior_sky: f32,
    noise_floor: f32,
    eps: f32,
    gain: f32,
) -> f32 {
    let score = motion_consistency_score(v_static, v_sky, eps);
    let conf = motion_confidence_v2(v_static, v_sky, noise_floor);
    let prior = if prior_sky.is_finite() { prior_sky.clamp(0.02, 0.98) } else { 0.5 };
    let g = if gain.is_finite() && gain > 0.0 { gain } else { 9.0 };
    let logit = (prior / (1.0 - prior)).ln() + conf * g * score;
    let p = (1.0 / (1.0 + (-logit).exp())).clamp(0.0, 1.0);
    // 极端值锐化 p^a/(p^a+(1-p)^a): prior 钳 [0.02,0.98] 使纯天空 mk
    // 封顶 ~0.98、地面封底 ~0.02 (合成各混入约 2% 对侧帧); a=1.6 把
    // 0.98->0.998 / 0.02->0.002, 中段 0.6->0.66 只温和推离 0.5。
    // SF_MOTION_SHARP=1 关闭锐化。
    static SHARP: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let a: f32 = *SHARP.get_or_init(|| {
        std::env::var("SF_MOTION_SHARP").ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 1.0).unwrap_or(1.6)
    });
    if a <= 1.0 || p <= 0.0 || p >= 1.0 {
        return p;
    }
    let pa = p.powf(a);
    let qa = (1.0 - p).powf(a);
    (pa / (pa + qa)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod motion_v2_tests {
    use super::*;

    #[test]
    fn v2_pure_sky_prior_stays_near_one() {
        // 无星天空: 两坐标系都是噪声量级差分, score 弱、conf 低中
        let p = motion_sky_probability_v2(0.0012, 0.0016, 1.0, 0.0015, 0.0004, 9.0);
        assert!(p > 0.95, "pure sky mk collapsed: {p}");
        let p2 = motion_sky_probability_v2(0.0016, 0.0012, 1.0, 0.0015, 0.0004, 9.0);
        assert!(p2 > 0.97, "pure sky mk collapsed: {p2}");
        // 中等证据反向噪声: 旧公式线性混合塌到 ~0.63, v2 logit+锐化 ~0.74
        let old = motion_sky_probability(0.0012, 0.0028, 1.0, 0.0015, 0.0004, 5.5);
        let v2 = motion_sky_probability_v2(0.0012, 0.0028, 1.0, 0.0015, 0.0004, 9.0);
        assert!(old < 0.7 && v2 > old, "old {old} v2 {v2}");
    }

    #[test]
    fn v2_canopy_prior_one_flips_to_ground_on_strong_evidence() {
        // 树冠: 静态坐标差分小 (枝不动), 天空对齐差分大 (枝被拖)
        let p = motion_sky_probability_v2(0.001, 0.02, 1.0, 0.0015, 0.0004, 9.0);
        assert!(p < 0.2, "canopy should flip to ground: {p}");
    }

    #[test]
    fn v2_ground_prior_zero_stays_ground_and_sky_evidence_flips() {
        let p = motion_sky_probability_v2(0.0012, 0.0016, 0.0, 0.0015, 0.0004, 9.0);
        assert!(p < 0.05, "ground prior should stay: {p}");
        // 脊线误置: prior=0 但强天空证据 (星扫过静态坐标)
        let p2 = motion_sky_probability_v2(0.02, 0.001, 0.0, 0.0015, 0.0004, 9.0);
        assert!(p2 > 0.8, "strong sky evidence should flip: {p2}");
    }
}
