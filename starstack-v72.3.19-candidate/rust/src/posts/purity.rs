//! purity 匹配滤波门 + 背景平滑 (B-08/B-09 落点)
//! 自原 posts.rs (7372 行) 按职责机械拆分 (审计 Phase3-2 第5项):
//! 内容逐字搬运, 仅文件头 use 与跨文件可见性调整; 公共路径
//! 经 mod.rs 重导出保持 crate::posts::* 不变。

#[allow(unused_imports)]
use super::*;
#[allow(unused_imports)]
use crate::detector::Star;
#[allow(unused_imports)]
use crate::post::*;
#[allow(unused_imports)]
use crate::store::{BandStore, SRes, F32, U8, U32};

/// v68.36 弱星 PSF 匹配滤波保护门: mf=gauss1.2(lum-box5(lum))/MAD,
/// 软门 t0..t1 后 box r1 羽化。PSF 形弱星响应集中、单 px 尖峰摊低。
/// v68.42 B-08/B-09 消融旋钮 (默认=现行逐字节不变):
/// SF_PURITY_MF_SIGMA 核宽 (默认 1.2; 线性 PSF σ≈2.5, 核宽
/// 自适应候选), SF_PURITY_MF_FEATHER 羽化半径 (默认 1)。
/// 注: MAD 逐 256 行条带独立估计, 成品折叠剖面实测条带边界
/// hp 跳变 ratio 1.000 (无接缝, 样本 ~20 万/条带), 不改全局。
pub fn purity_mf_gate(lum: &[f32], w: i32, sh: i32, t0: f32, t1: f32) -> Vec<f32> {
    purity_mf_gate_ex(lum, w, sh, t0, t1, None, None)
}

/// FWHM 自适应核宽 (B-09 评估, SF_PURITY_GLOBAL 配套):
/// sigma = clamp(fwhm/2.355, 0.6, 2.0) * grid_scale。fwhm 为
/// 堆栈 PSF 半高宽 (px, 原生网格); None/非正/非有限回现行
/// gs(1.2)。显式 SF_PURITY_MF_SIGMA 仍优先 (扫描口径)。
/// 接线点: accum/drizzle 的 purity_mf_gate 调用方持有逐帧
/// fq.fwhm (quality::measure_masked), 须先聚合中位再传入;
/// 本项只动 posts 侧 API, 调用方接线留合并后 (跨线地盘)。
pub fn mf_sigma_for_fwhm(fwhm: Option<f32>) -> f64 {
    match fwhm {
        Some(f) if f.is_finite() && f > 0.5 => gs((f as f64 / 2.355).clamp(0.6, 2.0)),
        _ => gs(1.2),
    }
}

/// 带 FWHM 的 mf 门: SF_PURITY_GLOBAL=1 且给了 fwhm 时核宽
/// 自适应; 否则与 purity_mf_gate 逐字节相同。
pub fn purity_mf_gate_fwhm(
    lum: &[f32],
    w: i32,
    sh: i32,
    t0: f32,
    t1: f32,
    fwhm: Option<f32>,
) -> Vec<f32> {
    let pp = params::PurityParams::from_env();
    let sigma = if pp.global_noise && pp.mf_sigma.is_none() {
        Some(mf_sigma_for_fwhm(fwhm))
    } else {
        None
    };
    purity_mf_gate_ex(lum, w, sh, t0, t1, sigma, None)
}

/// mf 响应与条带 MAD (msig): gate 与全局预扫共用同一估计式。
fn mf_response(lum: &[f32], w: i32, sh: i32, sigma: f64) -> (Vec<f32>, f32) {
    let n = lum.len();
    let bg5 = box_blur(lum, w, sh, gsi(5));
    let hp: Vec<f32> = (0..n).map(|j| lum[j] - bg5[j]).collect();
    let mf = if (sigma - 1.2).abs() < 1e-9 {
        gauss_blur12(&hp, w, sh)
    } else {
        gauss_blur_sigma(&hp, w, sh, sigma.clamp(0.4, 4.0))
    };
    let mut msamp: Vec<f32> = (0..n).step_by(7).map(|j| mf[j].abs()).collect();
    let mmid = msamp.len() / 2;
    let msig = (1.4826 * *msamp.select_nth_unstable_by(mmid, |a, b| a.total_cmp(b)).1).max(1e-9);
    (mf, msig)
}

/// sigma_override/msig_override 仅 SF_PURITY_GLOBAL 路径传入
/// (全局 msig = 各条带 msig 中位); None 时与原实现逐式相同。
pub(crate) fn purity_mf_gate_ex(
    lum: &[f32],
    w: i32,
    sh: i32,
    t0: f32,
    t1: f32,
    sigma_override: Option<f64>,
    msig_override: Option<f32>,
) -> Vec<f32> {
    let pp = params::PurityParams::from_env();
    let sigma = sigma_override
        .or(pp.mf_sigma)
        .unwrap_or_else(|| gs(1.2));
    let (mf, msig_local) = mf_response(lum, w, sh, sigma);
    let msig = msig_override.unwrap_or(msig_local);
    let mut gate = vec![0f32; lum.len()];
    for j in 0..lum.len() {
        gate[j] = ((mf[j] / msig - t0) / (t1 - t0)).clamp(0.0, 1.0);
    }
    let feather = pp.mf_feather.unwrap_or_else(|| gsi(1)).clamp(0, 16);
    if feather == 0 {
        gate
    } else {
        box_blur(&gate, w, sh, feather)
    }
}

/// 门值 -> 平滑保留因子。现行 1-min(gate*gain,1) 硬截断
/// (gate>=1/gain 平滑全关, B-09); global 模式改
/// 1-smoothstep(gate) 全程平滑 (gain 不再参与)。
pub(crate) fn gate_keep_factor(gate: f32, gain: f32, global: bool) -> f32 {
    if global {
        let t = gate.clamp(0.0, 1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    } else {
        1.0 - (gate * gain).min(1.0)
    }
}

/// 单条带噪声标量 (与 smooth_background_s 内联估计逐式相同):
/// sig=暗星门 MAD, e_med=纹理能量中位, sig_d=细节层 MAD,
/// msig=mf 门 MAD。global 模式预扫各条带取中位作全局值。
pub(crate) struct StripNoise {
    pub sig: f32,
    pub e_med: f32,
    pub sig_d: f32,
    pub msig: f32,
    pub small: Vec<f32>,
    pub e2s: Vec<f32>,
}

pub(crate) fn strip_noise(lum: &[f32], w: i32, sh: i32, detail_on: bool, need_msig: bool) -> StripNoise {
    let n = lum.len();
    let small = gauss12_scaled(&median3(lum, w, sh), w, sh);
    let wide = box_blur(&small, w, sh, gsi(6));
    let mut dev: Vec<f32> = (0..n).step_by(7).map(|j| (small[j] - wide[j]).abs()).collect();
    let mid = dev.len() / 2;
    let sig = (1.4826 * *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1).max(1e-7);
    let msig = if need_msig {
        let pp = params::PurityParams::from_env();
        let sigma = pp.mf_sigma.unwrap_or_else(|| gs(1.2));
        mf_response(lum, w, sh, sigma).1
    } else {
        1.0
    };
    let (e2s, e_med, sig_d) = if detail_on {
        let wu = w as usize;
        let mut e2 = vec![0f32; n];
        for y in 0..sh as usize {
            let ym = if y == 0 { 0 } else { y - 1 };
            let yp = if y + 1 >= sh as usize { sh as usize - 1 } else { y + 1 };
            for x in 0..wu {
                let xm = if x == 0 { 0 } else { x - 1 };
                let xp = if x + 1 >= wu { wu - 1 } else { x + 1 };
                let gx = small[y * wu + xp] - small[y * wu + xm];
                let gy = small[yp * wu + x] - small[ym * wu + x];
                e2[y * wu + x] = gx * gx + gy * gy;
            }
        }
        let e2s = box_blur(&e2, w, sh, gsi(4));
        let mut esamp: Vec<f32> = (0..n).step_by(7).map(|j| e2s[j].max(0.0).sqrt()).collect();
        let emid = esamp.len() / 2;
        let e_med = (*esamp.select_nth_unstable_by(emid, |a, b| a.total_cmp(b)).1).max(1e-9);
        let mut dsamp: Vec<f32> = (0..n).step_by(7).map(|j| (lum[j] - small[j]).abs()).collect();
        let dmid = dsamp.len() / 2;
        let sig_d = (1.4826 * *dsamp.select_nth_unstable_by(dmid, |a, b| a.total_cmp(b)).1).max(1e-9);
        (e2s, e_med, sig_d)
    } else {
        (Vec::new(), 1.0, 1.0)
    };
    StripNoise { sig, e_med, sig_d, msig, small, e2s }
}

fn median_f32_of(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 1.0;
    }
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1
}

/// 背景专用平滑 (S 版): 中值+高斯级联, protect 羽化混合。
/// `level`: 0 = 轻, 1 = 标准 (两档都让开暗星), 2 = 强 (不让开, 暗星会变胖)。
pub fn smooth_background_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    p_protect: i32,
    level: i32,
    p_fg: i32, // >=0: 天空侧前景因子 (1=前景), 前景不参与背景平滑 (v68.23)
    p_fg_full: i32, // >=0: 完整前景因子 (含地面); v68.26 细节保护只作用天空
) -> PRes<()> {
    const STRIP: i32 = 256;
    let m_margin: i32 = gsi(12);
    let pp = params::PostParams::from_env();
    let global = pp.purity.global_noise && level < 2;
    // (暗星起保倍数, 全保倍数, 混合强度)
    let (k0, k1, strength) = match level {
        0 => (1.5f32, 3.0f32, 0.6f32),
        1 => (2.5, 4.5, 1.0),
        _ => (0.0, 0.0, 1.0),
    };
    // v68.33 弱星保留扫描旋钮 (默认 = 现行值, 扫描定版后改默认):
    // SF_PURITY_K0/K1 暗星起保/全保倍数, SF_PURITY_STRENGTH 平滑强度。
    let (k0, k1, strength) = if level < 2 {
        let k0 = pp.purity.k0.unwrap_or(k0).max(0.0);
        let k1 = pp.purity.k1.unwrap_or(k1).max(k0 + 0.01);
        (k0, k1, pp.purity.strength.unwrap_or(strength).clamp(0.0, 1.0))
    } else {
        (k0, k1, strength)
    };
    // v68.39 深空档: purity 平滑吃像素纹理 (v68.37 段 dump core px
    // 带 -29%)。标准档 strength=1.0 全量 median3+gauss1.2 混合在
    // 深空档封顶 0.6 (=轻档强度, 暗星门 k0/k1 不动); 显式
    // SF_PURITY_STRENGTH 仍覆盖。SF_DS_TEX=0/SF_DS_TEX_PURITY=0 回旧。
    let strength = if pp.ds.tex_part(params::DsTexPart::Purity) && pp.purity.strength.is_none() {
        strength.min(
            pp.ds
                .tex_purity_cap
                .unwrap_or(if ds_bright() { 0.15 } else { 0.6 }) // v68.46: 亮天空 cap 0.3->0.15 (M42 消融 lap+1.6% 锚不动)
                .clamp(0.0, 1.0),
        )
    } else {
        strength
    };
    // v68.25 细节感知纯净平滑 (仅轻/标准档): v68.24 消融坐实背景平滑
    // (median3+gauss1.2 全量混合) 吃银河高频细节 (purity 关银河 lap
    // 6.74->8.69, 但天空 σ 0.84->1.31)。两重保护, 平坦背景照常平滑:
    // (1) 相干纹理保护: small 的梯度能量经 box r4 平滑后与条带中位比,
    //     银河尘埃带/星云团等持续纹理处减弱平滑, 随机噪声梯度不相干、
    //     平滑后能量低, 不触发;
    // (2) 细节层软阈值回注: |lum-small| 超过 tau*σ_d 的部分按 alpha
    //     比例保留 (等效该像素平滑权重乘 (1-f)), 强边缘/星点邻域保住,
    //     噪声量级细节仍被平滑。
    // SF_PURITY_DETAIL=0 精确回 v68.24 口径; 其余 env 为扫描旋钮。
    let detail_on = level < 2 && pp.purity.detail_on;
    let tex0 = pp.purity.tex0.unwrap_or(0.7); // v68.26 定版 (旧 1.0)
    let tex1 = pp.purity.tex1.unwrap_or(1.4).max(tex0 + 0.01);
    let tex_max = pp.purity.tex_max.unwrap_or(0.95).clamp(0.0, 1.0);
    // v68.39 深空档细节回注软阈值 tau 0.7->0.35 (弱纹理 d~tau 时
    // 回注比例 f=alpha*(d-tau)/d 近零, 纹理被平滑吃掉; 显式
    // SF_PURITY_TAU 覆盖, SF_DS_TEX_PURITY=0 回 0.7)。
    let tau_default = if pp.ds.tex_part(params::DsTexPart::Purity) { if ds_bright() { 0.2 } else { 0.35 } } else { 0.7 };
    let tau_k = pp.purity.tau.unwrap_or(tau_default).max(0.0);
    let alpha = pp.purity.alpha.unwrap_or(1.0).clamp(0.0, 1.0);
    // B-08 全局噪声 (SF_PURITY_GLOBAL=1, 默认关): 预扫各条带
    // 同一估计式的 sig/e_med/sig_d/msig, 取条带中位作全局值,
    // 主遍逐条带用全局值替代条带独立 MAD。预扫读未平滑平面
    // (主遍 carry 恢复的亦是原值, 口径一致)。代价: 预扫约
    // 再算一遍 strip_noise (opt-in 模式可接受, 默认零成本)。
    let global_noise: Option<(f32, f32, f32, f32)> = if global {
        let (mut sigs, mut emeds, mut sigds, mut msigs) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for y0 in (0..h).step_by(STRIP as usize) {
            crate::progress::check();
            let y1 = (y0 + STRIP).min(h);
            let sy0 = (y0 - m_margin).max(0);
            let sy1 = (y1 + m_margin).min(h);
            let sh = sy1 - sy0;
            let lum = luma_band(st, p_img, w, sy0, sh)?;
            let sn = strip_noise(&lum, w, sh, detail_on, true);
            sigs.push(sn.sig);
            emeds.push(sn.e_med);
            sigds.push(sn.sig_d);
            msigs.push(sn.msig);
        }
        let g = (
            median_f32_of(sigs),
            median_f32_of(emeds),
            median_f32_of(sigds),
            median_f32_of(msigs),
        );
        if pp.misc.debug {
            eprintln!("[purity-global] sig={:.6} e_med={:.6} sig_d={:.6} msig={:.6}", g.0, g.1, g.2, g.3);
        }
        Some(g)
    } else {
        None
    };
    // 上一条带写回前的尾部原值: 暗星判定要看邻域, 不能读到已平滑的行。
    let mut carry: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y0 in (0..h).step_by(STRIP as usize) {
        crate::progress::check();
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - m_margin).max(0);
        let sy1 = (y1 + m_margin).min(h);
        let sh = sy1 - sy0;
        let prot = band_b(st, p_protect, w, sy0, sh)?;
        let mut bw = vec![0f32; (sh * w) as usize];
        for j in 0..bw.len() {
            bw[j] = if prot[j] != 0 { 0.0 } else { 1.0 };
        }
        if p_fg >= 0 {
            let fg = band_f(st, p_fg, w, sy0, sh)?;
            for j in 0..bw.len() {
                bw[j] *= 1.0 - fg[j].clamp(0.0, 1.0);
            }
        }
        let mut bw_soft = box_blur(&bw, w, sh, gsi(3));
        let mut strips: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            strips[c] = band_f(st, p_img[c], w, sy0, sh)?;
            let head = carry[c].len();
            strips[c][..head].copy_from_slice(&carry[c]);
        }
        if y1 < h {
            let from = (((y1 - m_margin).max(0) - sy0) * w) as usize;
            let to = ((y1 - sy0) * w) as usize;
            for c in 0..3 {
                carry[c] = strips[c][from..to].to_vec();
            }
        }
        if level < 2 {
            let n = (sh * w) as usize;
            let mut lum = vec![0f32; n];
            for j in 0..n {
                lum[j] = 0.299 * strips[0][j] + 0.587 * strips[1][j] + 0.114 * strips[2][j];
            }
            // 暗星: 小尺度亮度高出周围 (高通) 超过噪声若干倍
            let sn = strip_noise(&lum, w, sh, detail_on, false);
            let small = &sn.small;
            let wide = box_blur(small, w, sh, gsi(6));
            let sig = global_noise.map(|g| g.0).unwrap_or(sn.sig);
            let mut star = vec![0f32; n];
            for j in 0..n {
                let z = (small[j] - wide[j]) / sig;
                star[j] = ((z - k0) / (k1 - k0)).clamp(0.0, 1.0);
            }
            let star = box_blur(&star, w, sh, gsi(1));
            for j in 0..n {
                bw_soft[j] *= strength * gate_keep_factor(star[j], 1.5, global);
            }
            // v68.36 弱星 PSF 匹配滤波保护 (换判据): 旧 z=(small-wide)/σ
            // 先 median3 再高斯, 弱星峰被中值压低、wide 又含星通量, z 对
            // 5-6σ 真星与噪声团区分差 (离线 ROC: z>=2.5 真星保留 98.4%/
            // 噪声误保 2.9%)。新判据 mf=gauss1.2(lum-box5(lum))/MAD:
            // PSF (σ≈1.18px, 亮星邻比 0.70 实测) 匹配响应集中, 单 px
            // 尖峰/噪声团 (邻比 ~0.35) 响应摊低; ROC mf>=3.0 保留
            // 100%/误保 2.8%, mf>=3.5 保留 98.8%/误保 0.7% (M45 28 帧
            // purity0 平面, PSF 形真星 vs 噪声形峰)。软门 t0..t1 与旧
            // star 门取 max (只减平滑权重, 不新增平滑)。SF_PURITY_MF=0
            // 精确回 v68.32; SF_PURITY_MF_T0/T1 为扫描旋钮。
            if pp.purity.mf_on {
                let t0 = pp.purity.mf_t0.unwrap_or(2.5).max(0.0);
                let t1 = pp.purity.mf_t1.unwrap_or(4.0).max(t0 + 0.01);
                // v68.42 B-09 消融: SF_PURITY_MF_GAIN 门增益 (默认
                // 1.5 硬截断, gate>=0.67 平滑全关留硬噪环候选;
                // =1.0 为 smoothstep 式软过渡对照)。
                // SF_PURITY_GLOBAL=1 时改 smoothstep 软截断 +
                // 全局 msig (见 gate_keep_factor/global_noise)。
                let mf_gain = pp.purity.mf_gain.unwrap_or(1.5).clamp(0.0, 3.0);
                let gate = purity_mf_gate_ex(
                    &lum,
                    w,
                    sh,
                    t0,
                    t1,
                    None,
                    global_noise.map(|g| g.3),
                );
                for j in 0..n {
                    bw_soft[j] *= gate_keep_factor(gate[j], mf_gain, global);
                }
            }
            if detail_on {
                // (1) 相干纹理能量 e2s/e_med 与 (2) 细节层 sig_d
                // 由 strip_noise 同式算出 (global 时换全局标量)。
                let e2s = &sn.e2s;
                let e_med = global_noise.map(|g| g.1).unwrap_or(sn.e_med);
                let sig_d = global_noise.map(|g| g.2).unwrap_or(sn.sig_d);
                let tau = tau_k * sig_d;
                // v68.26: 细节保护只作用天空。v68.25 地面/树冠纹理
                // (含紫色噪粒) 同样触发相干纹理保护、平滑被削,
                // 地面 B/G 1.185->1.250 变紫 (用户判定)。完整前景
                // 因子处保护权重按 (1-fg) 渐隐, 地面恢复全量平滑;
                // SF_PURITY_DETAIL_FG=0 回 v68.25 全图保护。
                let fg_full = if p_fg_full >= 0 && pp.purity.detail_fg_on {
                    band_f(st, p_fg_full, w, sy0, sh)?
                } else {
                    Vec::new()
                };
                for j in 0..n {
                    if bw_soft[j] <= 0.0 {
                        continue;
                    }
                    let er = e2s[j].max(0.0).sqrt() / e_med;
                    let t = ((er - tex0) / (tex1 - tex0)).clamp(0.0, 1.0);
                    let p_tex = t * t * (3.0 - 2.0 * t);
                    let d = (lum[j] - small[j]).abs();
                    let f = if d > tau { alpha * (d - tau) / d } else { 0.0 };
                    let keep = (1.0 - tex_max * p_tex) * (1.0 - f);
                    let sky_w = if fg_full.len() == n {
                        1.0 - fg_full[j].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    bw_soft[j] *= 1.0 - sky_w * (1.0 - keep);
                }
            }
        }
        for c in 0..3 {
            let strip = &strips[c];
            let blur = gauss_blur12(&median3(strip, w, sh), w, sh);
            let rows = y1 - y0;
            let mut out = band_f(st, p_img[c], w, y0, rows)?;
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let m = bw_soft[sbase + x];
                    if m <= 0.0 {
                        continue;
                    }
                    let j = base + x;
                    out[j] = out[j] + m * (blur[sbase + x] - out[j]);
                }
            }
            st.write_band_f(p_img[c], y0, &out, rows)?;
        }
    }
    Ok(())
}

