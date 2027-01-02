//! 成品域修正/tone_strip/枢轴/LC/色度平滑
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

/// 紫色修复②: 调性成品近黑去紫 (defringe 式, 只动显示值不动线性数据)。
///
/// 在 argb 成品域 (色度平滑之后) 实施: 实测在 tone_strip 的 dch 域
/// 实施时成品柱体只降约 1/4 (dch 域通道比与成品不一致), 故落点
/// 改为成品域, 参数按成品像素分布标定 (fix-none 产物模拟)。
/// 目标形态: R 与 B 同时显著高于 G (柱体 (72,33,83) min(R,B)/G=2.18,
/// 地平线紫带 (60,34,69) 比值 1.76); 天空 (66,70,74)/辉光带
/// (122,116,103) 比值 <1.1 不触发。门限: 比值 >=1.35 起、1.70 全
/// 强度; 超额 min(R,B)-G >=8 起、20 全强度; 亮度 <=85 全强度、
/// >=130 零强度 (亮星云/星点不受影响)。全强度保留 6% 超额。
/// 模拟标定 (Small Tree 成品): 全图触发 1.27%, 上空触发 0.16%、
/// 银河区 0.09%, 柱1 R-G/B-G +39/+50 -> +4/+5。
/// 单像素去紫强度 0..1 (门限见上)。
pub fn defringe_strength(r: f32, g: f32, b: f32) -> f32 {
    fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
    if g < 2.0 {
        return 0.0;
    }
    let ratio = r.min(b) / g;
    let excess = r.min(b) - g;
    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
    if ratio < 1.35 || excess < 8.0 || lum > 130.0 {
        return 0.0;
    }
    smoothstep(1.35, 1.70, ratio)
        * smoothstep(8.0, 20.0, excess)
        * (1.0 - smoothstep(85.0, 130.0, lum))
}

pub fn defringe_pixel(r: f32, g: f32, b: f32) -> (f32, f32) {
    let s = defringe_strength(r, g, b);
    if s <= 0.0 {
        return (r, b);
    }
    let k = 1.0 - 0.94 * s;
    (g + (r - g) * k, g + (b - g) * k)
}

pub fn defringe_argb_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    // 强度场平滑: 逐像素判定使柱体/紫带呈盐椒斑点 (强度在相邻
    // 像素间跳变、个别像素漏触发)。实测孤立触发像素仅占触发量
    // 1.0%, 斑点来自强度抖动而非孤立点。取 s' = max(s, box3(s)):
    // 只补洞不削峰, 中位数值不回退; 离线模拟 (fix-carve9 成品)
    // 柱1 R-G 高频粗糙度 mean|lap| 5.66->4.35, 残余 R-G>15 占比
    // 2.67%->1.42%; 纯天空佳能触发面 0.051%->0.075% (mean|d|
    // 0.0041->0.0046)。纯 box3(s) 会削峰 (柱2 中位 +6/+7->+9/+13)
    // 故不用。
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let rows = y1 - y0;
        // 上下各 1 行晕, 供 3x3 模糊跨带一致。
        let sy0 = (y0 - 1).max(0);
        let sy1 = (y1 + 1).min(h);
        let sh = sy1 - sy0;
        let band = band_i(st, p_argb, w, sy0, sh)?;
        let mut s = vec![0f32; band.len()];
        for (j, px) in band.iter().enumerate() {
            s[j] = defringe_strength(
                argb_r(*px) as f32,
                argb_g(*px) as f32,
                argb_b(*px) as f32,
            );
        }
        let blurred = box_blur(&s, w, sh, 1);
        let top = (y0 - sy0) as usize;
        let wu = w as usize;
        let mut argb = band[top * wu..(top + rows as usize) * wu].to_vec();
        let mut dirty = false;
        for ly in 0..rows as usize {
            let src_row = (top + ly) * wu;
            for x in 0..wu {
                let j = src_row + x;
                let sv = s[j].max(blurred[j]);
                if sv <= 0.0 {
                    continue;
                }
                let px = argb[ly * wu + x];
                let (r, g, b) = (argb_r(px) as f32, argb_g(px) as f32, argb_b(px) as f32);
                let k = 1.0 - 0.94 * sv;
                let nr = g + (r - g) * k;
                let nb = g + (b - g) * k;
                if nr != r || nb != b {
                    argb[ly * wu + x] = pack_argb(
                        clamp255(nr.round() as i32),
                        g as i32,
                        clamp255(nb.round() as i32),
                    );
                    dirty = true;
                }
            }
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// v68.33 亮星高光去饱和 (显示域, 纯函数供单测): 亮星肩部通道
/// 饱和不一致 (G 先掉队) 形成品红/紫环, 饱和回补再外扩色度。
/// max>170 起按 ((max-170)/85)^1.5*0.88 向亮度混合; 另把品红孔
/// (R,B 高而 G 低) 的 G 向 min(R,B) 抬 55%。原型 (detail-audit
/// highlight_proto.py) 实测 M42 品红像素 1065->387、M45 1716->1039,
/// 改动像素 <0.35%。strength=0 时逐值不变。
pub fn highlight_desat_pixel(rgb: [f32; 3], strength: f32) -> [f32; 3] {
    highlight_desat_pixel_purple(rgb, strength, 0.0)
}

/// v68.40 C线①: 亮星淡紫晕定向去饱和。归因 (M45 25 颗亮星
/// 100% 同裁切): 线性翼部 R 超额平台 (r6-7 exc R/G 3.3-5.3,
/// Siril 线性翼 R/G 0.54 平坦), 显示肩部 r4-8 min(R,B)-G
/// 15-20 形成紫晕 56px/星 (Siril 4.8), 翼环带色度中位 31
/// (Siril 19)。旧 hidesat 在 mx 110-170 肩部 k 仅 0.02-0.18,
/// 够不到紫晕带。新增紫晕项: exc=min(R,B)-G 在 6..34 带内
/// (超额更大者为星云粉/品红孔, 由旧项与 hole 项处理, 本项
/// 渐隐退出防吃 Hα), mx 90..215, 向白点混合 k 上限 0.75
/// (8帧强度 1.0 紫晕 -21%, 全量等效 1.5 紫晕 56.3->31.5
/// px/星、翼色度 31->22, Siril 4.8/19; 故定版 0.75)。
/// 离线成品模拟: 紫晕 56.3->20.2px/星, 翼色度 31->19.7,
/// 星云裁切中位仅 G+1, 改动像素 0.65%。purple=0 时与旧式
/// 逐值一致 (SF_TONE_PURPLE_DESAT=0 回旧锚)。
pub fn highlight_desat_pixel_purple(rgb: [f32; 3], strength: f32, purple: f32) -> [f32; 3] {
    if strength <= 0.0 && purple <= 0.0 {
        return rgb;
    }
    let mx = rgb[0].max(rgb[1]).max(rgb[2]);
    // v68.34: 起点 150->110。残留淡青/粉翼在 max 110-170 肩部
    // (M45 翼部像素均值 B164/R139), 旧门 170 起混合完全够不到;
    // 110 起按 ((mx-110)/145)^1.5*0.88 向白点混合, 肩部只动
    // 数级、星核仍近白。SF_TONE_HIDESAT=0 关。
    let ss = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let exc = rgb[0].min(rgb[2]) - rgb[1];
    let k_purple = if purple > 0.0 {
        0.75 * purple.clamp(0.0, 2.0)
            * ss(6.0, 16.0, exc)
            * (1.0 - ss(34.0, 55.0, exc))
            * ss(90.0, 120.0, mx)
            * (1.0 - ss(215.0, 245.0, mx))
    } else {
        0.0
    };
    if mx <= 110.0 && k_purple <= 0.0 {
        return rgb;
    }
    // 向 max (白点) 混合而非亮度: 削顶星核 (255,0,255) 亮度仅
    // 105, 向亮度混合会把星核压成暗灰甜甜圈 (M42 实测); 向 max
    // 混合星核转近白, 与 Siril/Sequator 圆白星一致。
    let t = ((mx - 110.0) / 145.0).clamp(0.0, 1.0);
    let k_base = t.powf(1.5) * 0.88 * strength.clamp(0.0, 1.0);
    let k = 1.0 - (1.0 - k_base) * (1.0 - k_purple.clamp(0.0, 0.9));
    let mut out = [
        rgb[0] + (mx - rgb[0]) * k,
        rgb[1] + (mx - rgb[1]) * k,
        rgb[2] + (mx - rgb[2]) * k,
    ];
    let hole = ((rgb[0].min(rgb[2]) - 150.0) / 80.0).clamp(0.0, 1.0) * strength.clamp(0.0, 1.0);
    if hole > 0.0 {
        let target = out[0].min(out[2]);
        if target > out[1] {
            out[1] += hole * 0.55 * (target - out[1]);
        }
    }
    [
        out[0].clamp(0.0, 255.0),
        out[1].clamp(0.0, 255.0),
        out[2].clamp(0.0, 255.0),
    ]
}

/// v68.42 M45 线②: 亮星紫晕 exc 上限 (成品域, 纯函数供单测)。
/// 归因 (v68.33 成品 25 颗亮星): 残留紫晕 16.4px/星的 exc
/// 中位仅 15、71% 在 12-16 (刚过 >12 判据), mx 中位 166;
/// tone 域紫晕去饱和 (kmax 0.75) 之后还要经 LC 等比回注与
/// chroma_smooth (Cb/Cr box5 全量替换) 再扩散, 残留 exc 被
/// 重新抬过判据线。成品域 (chroma/defringe 之后、disp16 同步
/// 之前) 直接把 exc=min(R,B)-G 封顶 cap (抬 G, 不动 R/B 与
/// 亮星峰值): mx 门 80-110 起、220-248 退 (星核白区不动),
/// exc 28-45 渐隐退出 (星云粉/Hα 不吃; 残留紫晕 exc p90=20)。离线成品模拟 cap=8:
/// 紫晕 16.4->0.4px/星 (Siril 4.8), 翼色度 17->16 (Siril
/// 19), 星云裁切中位/色比/品红不变, 改动像素 0.44%。
/// SF_TONE_PURPLE_CAP 覆盖 cap (默认 8, <=0 关回旧锚)。
pub fn purple_cap_pixel(rgb: [f32; 3], cap: f32) -> [f32; 3] {
    if cap <= 0.0 {
        return rgb;
    }
    let mx = rgb[0].max(rgb[1]).max(rgb[2]);
    let exc = rgb[0].min(rgb[2]) - rgb[1];
    if exc <= cap || mx <= 80.0 {
        return rgb;
    }
    let ss = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let gate = ss(80.0, 110.0, mx) * (1.0 - ss(220.0, 248.0, mx)) * (1.0 - ss(28.0, 45.0, exc));
    if gate <= 0.0 {
        return rgb;
    }
    let mut out = rgb;
    out[1] = (rgb[1] + (exc - cap) * gate).clamp(0.0, 255.0);
    out
}

pub fn purple_cap_argb_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    let cap = params::ToneParams::from_env().purple_cap.unwrap_or(8.0);
    if cap <= 0.0 {
        return Ok(());
    }
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut argb = band_i(st, p_argb, w, y0, rows)?;
        let mut dirty = false;
        for px in argb.iter_mut() {
            let (r, g, b) = (argb_r(*px) as f32, argb_g(*px) as f32, argb_b(*px) as f32);
            let o = purple_cap_pixel([r, g, b], cap);
            if o[1] != g {
                *px = pack_argb(r as i32, clamp255(o[1].round() as i32), b as i32);
                dirty = true;
            }
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// 可分离高斯模糊 (任意 sigma, 核半径 ceil(3σ), 边缘复制)。
pub(crate) fn gauss_blur_sigma(src: &[f32], w: i32, h: i32, sigma: f64) -> Vec<f32> {
    let rad = ((3.0 * sigma).ceil() as i32).max(1);
    let n = (2 * rad + 1) as usize;
    let mut k = vec![0f64; n];
    let mut ks = 0f64;
    for i in -rad..=rad {
        let v = (-((i * i) as f64) / (2.0 * sigma * sigma)).exp();
        k[(i + rad) as usize] = v;
        ks += v;
    }
    for v in k.iter_mut() {
        *v /= ks;
    }
    let (wu, hu) = (w as usize, h as usize);
    let mut tmp = vec![0f32; wu * hu];
    let mut dst = vec![0f32; wu * hu];
    for y in 0..hu {
        let base = y * wu;
        for x in 0..wu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * src[base + clamp_idx(x as i32 + i, w) as usize] as f64;
            }
            tmp[base + x] = acc as f32;
        }
    }
    for x in 0..wu {
        for y in 0..hu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * tmp[clamp_idx(y as i32 + i, h) as usize * wu + x] as f64;
            }
            dst[y * wu + x] = acc as f32;
        }
    }
    dst
}

/// v68.42 M45 线①: 深空档中频颗粒收缩 (显示域, env 门控默认关)。
/// 频带归因 (v68.33 vs Siril 星云裁切): 像素带 MAD 同档
/// (8.71/8.52), 超额集中中频 g0.8-g1.6 (+25%) 与 g1.6-g3.2
/// (+53%) —— 双线性去马赛克+对齐重采样的相关噪声团, 非像素
/// 颗粒。只收缩亮度中频带 (g0.8-g3.2) 的 strength 份, PSF
/// 匹配滤波门 (同 purity_mf_gate) 保护星点/纹理, 三通道等量
/// 施加保色比/exc。SF_DS_GRAIN=<0..1> 开 (默认 0 逐字节回旧),
/// SF_DS_GRAIN_T0/T1 为 MF 门扫描旋钮。仅 tone_deepsky+mode1
/// 调用 (见 tone_strip), 地景档不受影响。
/// v68.42 频带再平衡: SF_DS_PXBOOST=<a> 另加像素带高频提升
/// a*(lum-g0.8) (补偿双线性去马赛克/重采样吃掉的像素尺度,
/// Siril RCD+Lanczos 保像素带故 lap/hp 比 2.47 vs 我方 2.09;
/// 现有 unsharp 在枢轴缩放之前, 亮度增量被枢轴归一基本抵消,
/// 实测改 amount 0.15/0.45 成品 lap/hp 不变)。默认 0。
fn ds_grain_strip(dch: &mut [Vec<f32>; 3], w: i32, sh: i32, strength: f32) {
    let sn = (w * sh) as usize;
    let mut lum = vec![0f32; sn];
    for j in 0..sn {
        lum[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
    }
    let g_lo = gauss_blur_sigma(&lum, w, sh, gs(0.8));
    let g_hi = gauss_blur_sigma(&lum, w, sh, gs(3.2));
    let pp = params::PostParams::from_env();
    let t0 = pp.ds.grain_t0.unwrap_or(1.5).max(0.0);
    let t1 = pp.ds.grain_t1.unwrap_or(2.5).max(t0 + 0.01);
    let gate = purity_mf_gate(&lum, w, sh, t0, t1);
    // pxboost 单一默认 0 (v70 统一死默认, 与门控同值)。
    let pxboost = params::ds_pxboost_eff(pp.ds.pxboost);
    for j in 0..sn {
        let mid = g_lo[j] - g_hi[j];
        let dy = pxboost * (lum[j] - g_lo[j])
            - strength * gate_keep_factor(gate[j], 1.5, pp.purity.global_noise) * mid;
        if dy != 0.0 {
            for c in 0..3 {
                dch[c][j] = (dch[c][j] + dy).clamp(0.0, 255.0);
            }
        }
    }
}

/// v68.33 亮度 unsharp 增量 (纯函数): 旧逐通道 unsharp 在亮星邻域
/// 各通道下冲量不同 (G 掉得最深) 形成黑芯月牙+品红环; 改亮度
/// 增量三通道等量施加 (保通道差/色相), 负增量钳制下限 under
/// (显示单位) 抑制黑环。SF_TONE_UNSHARP_LUM=0 回旧逐通道。
pub fn unsharp_lum_delta(lum: f32, blur: f32, amount: f32, under: f32) -> f32 {
    let d = amount * (lum - blur);
    if d < 0.0 {
        d.max(-under.abs())
    } else {
        d
    }
}

/// 构建一条带的显示通道 (基础渲染 + mode 分支处理 + 枢轴缩放 +
/// 可选全局参照局部对比)。lc_med = Some 时条带须带 >= LC_G_RADIUS
/// 的晕 (调用方保证)。
#[allow(clippy::too_many_arguments)]
pub(crate) fn tone_strip(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    sy0: i32,
    sh: i32,
    mode: i32,
    sub: &[f64; 3],
    sub_fg: &[f64; 3],
    gain: &[f64; 3],
    expo: f64,
    expo_old: f64,
    lut: &[f32],
    exponent: f64,
    plut: &[f32],
    plut_fg: &[f32],
    tone_sat: f64,
    tone_sat_fg: bool,
    lc_med: Option<f64>,
    p_fg: i32,
    p_fg_full: i32,
    lc_gain_scale: f64, // v68.44 穹顶门 LC 增益缩放 (1=旧口径)
    plut_scale: f64, // HDR 枢轴 LUT 扩域倍数 (1=旧口径)
) -> PRes<[Vec<f32>; 3]> {
    let pp = params::PostParams::from_env();
    let sn = (sh * w) as usize;
    let mut dch: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // vch: 曝光后 (mode1 含背景中和) 的线性值, 三种模式都构建
    // (v3.1.1 枢轴缩放需要线性亮度; mode 2 不用但无害)。
    let mut vch: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // v68.26: 色比增益+曝光只作用天空, 前景 (完整剪影因子, 含地面)
    // 按 (1-fg) 渐隐回 v68.24 口径 (gain=1, expo_old)。
    // SF_TONE_GAIN_FG=0 回 v68.25 全图增益。
    // v68.27: fg 平面另供天空/前景双黑点混合与饱和天空限定; 任一
    // 机制需要时加载。gain_fg_on 单独判定, 关增益限定不连带关黑点。
    let gain_fg_on = mode == 1 && pp.tone.gain_fg;
    let bp_split = plut != plut_fg;
    let sat_sky_only = tone_sat != 1.0 && !tone_sat_fg;
    // v68.27: LC 负向只作用天空 (地面 det 负偏大, 全图负向把地面
    // 压塌; SF_LC_NEG_FG=0 回 v68.26 全图负向)。
    let lc_neg_sky_only = pp.tone.lc_neg_fg;
    let fg_full = if p_fg_full >= 0 && (gain_fg_on || bp_split || sat_sky_only || lc_neg_sky_only) {
        band_f(st, p_fg_full, w, sy0, sh)?
    } else {
        Vec::new()
    };
    for c in 0..3 {
        let band = band_f(st, p_img[c], w, sy0, sh)?;
        let mut d = vec![0f32; sn];
        for j in 0..sn {
            let sky_w = if gain_fg_on && fg_full.len() == sn {
                1.0 - fg_full[j].clamp(0.0, 1.0) as f64
            } else {
                1.0
            };
            let mut lin = band[j] as f64;
            if mode == 1 {
                // SPCC 开时 sub 天空/前景双口径按 sky_w 混合;
                // 关时 sub==sub_fg, 与旧式逐字节一致。
                let sub_eff = sub_fg[c] + (sub[c] - sub_fg[c]) * sky_w;
                lin = (lin - sub_eff).max(0.0);
            }
            let g_eff = 1.0 + (gain[c] - 1.0) * sky_w;
            let e_eff = expo_old + (expo - expo_old) * sky_w;
            d[j] = (lin * e_eff * g_eff) as f32;
        }
        vch[c] = d;
    }
    if mode == 0 {
        for c in 0..3 {
            let mut d = vec![0f32; sn];
            for j in 0..sn {
                d[j] = lut_eval(lut, vch[c][j] as f64);
            }
            dch[c] = d;
        }
    } else {
        for c in 0..3 {
            dch[c] = vec![0f32; sn];
        }
        let mut o3 = [0f32; 3];
        for j in 0..sn {
            let v3 = [vch[0][j] as f64, vch[1][j] as f64, vch[2][j] as f64];
            tone_pixel(lut, exponent, v3, &mut o3);
            dch[0][j] = o3[0];
            dch[1][j] = o3[1];
            dch[2][j] = o3[2];
        }
    }
    if mode == 1 {
        // v68.27 扫描旋钮: SF_TONE_UNSHARP (默认 0.30 = v68.26)。
        let unsharp = pp.tone.unsharp.unwrap_or(0.30);
        // v68.33: 亮度 unsharp + 下冲钳制 (见 unsharp_lum_delta);
        // SF_TONE_UNSHARP_LUM=0 回旧逐通道, SF_TONE_UNSHARP_UNDER
        // 为负增量上限 (显示单位, 默认 6)。
        if pp.tone.unsharp_lum {
            let under = pp.tone.unsharp_under.unwrap_or(6.0);
            let mut lum = vec![0f32; sn];
            for j in 0..sn {
                lum[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
            }
            let blur = box_blur(&lum, w, sh, gsi(2));
            for j in 0..sn {
                let d = unsharp_lum_delta(lum[j], blur[j], unsharp, under);
                if d != 0.0 {
                    for c in 0..3 {
                        dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
                    }
                }
            }
        } else {
            for c in 0..3 {
                unsharp_amt(&mut dch[c], w, sh, unsharp);
            }
        }
    } else if mode == 2 {
        for c in 0..3 {
            unsharp_amt(&mut dch[c], w, sh, 0.5);
        }
        for j in 0..sn {
            let lum = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
            for c in 0..3 {
                let v = lum + (dch[c][j] - lum) * 1.15;
                dch[c][j] = if v < 0.0 {
                    0.0
                } else if v > 255.0 {
                    255.0
                } else {
                    v
                };
            }
        }
    }
    if mode != 2 {
        apply_pivot_scale(&mut dch, &vch, plut, plut_fg, &fg_full, plut_scale);
        if mode == 1 && tone_sat != 1.0 {
            // v68.27 饱和回补: 枢轴后按亮度外扩色度; 默认天空限定
            // (fg 处渐隐回 1.0), SF_TONE_SAT_FG=1 全图。
            for j in 0..sn {
                let sky_w = if sat_sky_only && fg_full.len() == sn {
                    1.0 - fg_full[j].clamp(0.0, 1.0) as f64
                } else {
                    1.0
                };
                // v68.33 星点色度: 饱和回补对高亮点光源衰减;
                // v68.34 起点 170->120 (翼部 110-170 同步衰减,
                // 与高光去饱和新起点协同)。
                let mx = dch[0][j].max(dch[1][j]).max(dch[2][j]) as f64;
                let hi = ((mx - 120.0) / 110.0).clamp(0.0, 1.0);
                let s = 1.0 + (tone_sat - 1.0) * sky_w * (1.0 - hi);
                if s == 1.0 {
                    continue;
                }
                let lum = 0.299 * dch[0][j] as f64
                    + 0.587 * dch[1][j] as f64
                    + 0.114 * dch[2][j] as f64;
                for c in 0..3 {
                    dch[c][j] = (lum + (dch[c][j] as f64 - lum) * s).clamp(0.0, 255.0) as f32;
                }
            }
        }
        // v68.33 亮星高光去饱和: 饱和回补之后、LC 之前 (LC 为
        // 亮度比回注保色, 不会把品红环带回)。SF_TONE_HIDESAT=0 关,
        // 0..1 为强度。mode 0/1 都走 (地景亮星同病)。
        {
            let hidesat = pp.tone.hidesat.unwrap_or(1.0).clamp(0.0, 1.0);
            // v68.40 C线①: 紫晕定向项 (默认 1, =0 精确回旧)。
            let purple = pp.tone.purple_desat.unwrap_or(1.0).clamp(0.0, 2.0);
            if hidesat > 0.0 || purple > 0.0 {
                for j in 0..sn {
                    if dch[0][j].max(dch[1][j]).max(dch[2][j]) > 90.0 {
                        let o = highlight_desat_pixel_purple(
                            [dch[0][j], dch[1][j], dch[2][j]],
                            hidesat,
                            purple,
                        );
                        dch[0][j] = o[0];
                        dch[1][j] = o[1];
                        dch[2][j] = o[2];
                    }
                }
            }
        }
        // v68.42 M45 线①: 深空档中频颗粒收缩 (默认关, 见
        // ds_grain_strip)。在紫晕去饱和之后、LC 之前: LC 等比
        // 回注保色, 不把中频噪声团带回。条带晕主遍 256px 足够
        // (核半径 <=10); lc_med 预遍晕 2px 的边缘误差只影响
        // 参照中位估计, 量级可忽略。
        if mode == 1 && pp.ds.tone_deepsky {
            // v68.42 grain 定版默认见下; pxboost 单一默认 0
            // (v70 统一死默认: 原门控 0.2/施加 0 实际不施加,
            // env 显式给值才开, 输出与统一前逐字节相同)。
            // v68.34 合并交互: grain 按暗天空 M45 中频噪声团标定,
            // 亮天空 (M42/NGC7000) 中频是星云纹理信号——合并
            // 消融 SF_DS_GRAIN=0: M42 core lap 4.51->4.92、
            // hp 1.87->2.35 (M42 线定版同值)、field Y 不变。
            // 亮天空 grain 默认关, pxboost 保留; env 可强制开。
            let grain = pp
                .ds
                .grain
                .unwrap_or(if ds_bright() { 0.5 * ds_dome_g() } else { 0.38 }) // v68.46: 暗 0.5->0.38 (M45 prom25), 亮随穹顶 g 开 (NGC 颗粒, M42 g=0 不开)
                .clamp(0.0, 1.0);
            let pxboost = params::ds_pxboost_eff(pp.ds.pxboost);
            if grain > 0.0 || pxboost > 0.0 {
                ds_grain_strip(&mut dch, w, sh, grain);
            }
        }
        // v68.33 地面近黑去紫 (显示域): 时序平均后近黑前景系统性
        // R/B>G 显形为紫斑 (SmallTree 地面紫像素 32-40%); 线性域
        // 色度收缩经调性枢轴放大后几乎无效 (实测紫像素不变),
        // 故在显示域对前景低亮度像素色度向亮度收缩。显示域原型
        // k=0.2 (0.55 会预占后续 defringe 触发而反升紫像素):
        // SmallTree 地面紫像素 39.5%->0.22%, sigma 1.27->1.08。
        // SF_FG_DESAT=1 关。
        if fg_full.len() == sn {
            let fk = pp.tone.fg_desat.unwrap_or(0.2).clamp(0.0, 1.0);
            if fk < 1.0 {
                for j in 0..sn {
                    let fg = fg_full[j].clamp(0.0, 1.0) as f64;
                    if fg <= 0.0 {
                        continue;
                    }
                    let lum = 0.299 * dch[0][j] as f64
                        + 0.587 * dch[1][j] as f64
                        + 0.114 * dch[2][j] as f64;
                    let fade = ((lum - 90.0) / 70.0).clamp(0.0, 1.0);
                    let k = 1.0 - (1.0 - fk) * fg * (1.0 - fade);
                    if k < 1.0 {
                        for c in 0..3 {
                            dch[c][j] =
                                (lum + (dch[c][j] as f64 - lum) * k).clamp(0.0, 255.0) as f32;
                        }
                    }
                }
            }
        }
        if let Some(med) = lc_med {
            // v68.23: LC 参照模糊排除前景剪影, 否则树冠把 blur256
            // 压低、det 负偏, 树冠周围天空被压出一圈软黑晕。
            let fg_w: Vec<f32> = if p_fg >= 0 {
                band_f(st, p_fg, w, sy0, sh)?
                    .iter()
                    .map(|&v| 1.0 - v.clamp(0.0, 1.0))
                    .collect()
            } else {
                Vec::new()
            };
            apply_global_contrast(
                &mut dch,
                w,
                sh,
                med,
                &fg_w,
                if lc_neg_sky_only { &fg_full } else { &[] },
                lc_gain_scale,
            );
        }
    }
    Ok(dch)
}

/// v3.1.1 枢轴亮度缩放 (仅 tone_map_s 的 mode 0/1): 目标亮度由枢轴
/// LUT 按曝光后线性亮度给出, 三通道按同一比例缩放 —— 通道比与基础
/// 渲染逐位一致, 背景色比不恶化; 近黑区 (旧亮度 <= 0.5) 改等量平移,
/// 避免比值放大噪声。
fn apply_pivot_scale(
    dch: &mut [Vec<f32>; 3],
    vch: &[Vec<f32>; 3],
    plut: &[f32],
    plut_fg: &[f32],
    fg_full: &[f32],
    plut_scale: f64,
) {
    let sn = dch[0].len();
    // v68.27: 双黑点时目标亮度按 fg 因子在天空/前景曲线间混合;
    // fg 缺席 (纯天空) 或两曲线相同时与旧单曲线逐位一致。
    let split = plut != plut_fg && fg_full.len() == sn;
    for j in 0..sn {
        let ul = 0.299 * vch[0][j] as f64 + 0.587 * vch[1][j] as f64 + 0.114 * vch[2][j] as f64;
        let y_new = if split {
            let f = fg_full[j].clamp(0.0, 1.0) as f64;
            lut_eval(plut, ul / plut_scale) as f64 * (1.0 - f)
                + lut_eval(plut_fg, ul / plut_scale) as f64 * f
        } else {
            lut_eval(plut, ul / plut_scale) as f64
        };
        let y_old = 0.299 * dch[0][j] as f64 + 0.587 * dch[1][j] as f64 + 0.114 * dch[2][j] as f64;
        if y_old > 0.5 {
            let mut s = y_new / y_old;
            if s > 1.0 {
                // 上限: 不把任何通道推过 255 —— 近白像素 (流星头) 的残
                // 余饱和度靠通道差维持, 均匀放大后逐通道钳位会把色差
                // 压没 (gates T8 色相检查); 已超 255 的像素保持原样。
                let m = dch[0][j].max(dch[1][j]).max(dch[2][j]) as f64;
                if m > 255.0 {
                    s = 1.0;
                } else if m > 0.0 {
                    s = s.min(255.0 / m);
                }
            }
            for c in 0..3 {
                dch[c][j] = (dch[c][j] as f64 * s).clamp(0.0, 255.0) as f32;
            }
        } else if y_new > 0.0 {
            let d = (y_new - y_old) as f32;
            for c in 0..3 {
                dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
            }
        }
    }
}

/// v3.1.1 全局参照局部对比 (仅 tone_map_s 的 mode 0/1): det =
/// blur256(y) - 亮度网格中位参照, 不对称限幅后按亮度比回注三通道
/// (保色、不引入色偏)。银河带 (~千 px 宽的均匀亮区) 在 blur256
/// 里完整保留、与全帧中位拉开 ~12 显示单位; 亮星核与环带
/// pedestal (<=20px) 在 blur256 中被摊薄 ~300 倍, 对 det 贡献
/// ~0.1%, 不被放大 (gates FIX3 环带门); 流星线同理, 不形成虚影。
fn apply_global_contrast(
    dch: &mut [Vec<f32>; 3],
    w: i32,
    h: i32,
    y_med: f64,
    fg_w: &[f32],
    fg_full: &[f32], // v68.27: 非空时负向 det 按 (1-fg) 渐隐 (只压天空)
    lc_gain_scale: f64, // v68.44 穹顶门 (见 ds_dome_factor)
) {
    // v68.24: LC 增益/限幅环境覆盖 (SF_LC_GAIN/SF_LC_CAP_HI/SF_LC_CAP_LO)
    let pp = params::PostParams::from_env();
    let ds = pp.ds.tone_deepsky;
    // v68.34 合并交互: 亮天空 LC 1.4->0.7 (M42 线, core 过冲
    // 主项 +34 级) 与穹顶门 lc_gain_scale (NGC 线, 满触发
    // x0.08) 相乘叠加; NGC 满触发合并增益 0.7*0.08=0.056
    // (NGC 线单独 0.112), LC 近关、差约 1 级, 回归实测核对。
    // v68.46: 亮天空 LC 0.7->0.45 (M42 core 过冲/prom40)
    let lc_gain = pp.tone.lc_gain.unwrap_or(if ds && ds_bright() { 0.45 } else if ds { LC_DS_GAIN } else { LC_G_GAIN }) * lc_gain_scale;
    let lc_cap_hi = pp.tone.lc_cap_hi.unwrap_or(if ds { LC_DS_CAP_HI } else { LC_G_CAP_HI as f64 });
    let lc_cap_lo = pp.tone.lc_cap_lo.unwrap_or(if ds { LC_DS_CAP_LO } else { LC_G_CAP_LO as f64 });
    let sn = (w * h) as usize;
    let mut y = vec![0f32; sn];
    for j in 0..sn {
        y[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
    }
    // 亮小方框修复: blur256 前把亮度钳到 med+cap。扩展银河带
    // (y-med ~12) 不受影响, 亮星云核心 (y-med >> cap) 不再经
    // 盒模糊足迹摊成方形台座。SF_LC_YCAP<=0 回旧口径。
    // 深空档强钳 (8), 非深空温和钳 (16, 锚点逐字节不变实测)。
    let ycap = pp.tone.lc_ycap.unwrap_or(if ds { 8.0 } else { 0.0 });
    let y_blur: Vec<f32> = if ycap > 0.0 {
        let cap = (y_med + ycap) as f32;
        y.iter().map(|&v| v.min(cap)).collect()
    } else {
        y.clone()
    };
    let yb = if fg_w.len() == sn {
        // 前景加权模糊: blur(y*w)/blur(w), 前景不进参照
        let yw: Vec<f32> = y_blur.iter().zip(fg_w.iter()).map(|(&a, &b)| a * b).collect();
        let num = box_blur(&yw, w, h, LC_G_RADIUS);
        let den = box_blur(fg_w, w, h, LC_G_RADIUS);
        num.iter()
            .zip(den.iter())
            .map(|(&n, &d)| if d > 1e-4 { n / d } else { y_med as f32 })
            .collect::<Vec<f32>>()
    } else {
        box_blur(&y_blur, w, h, LC_G_RADIUS)
    };
    for j in 0..sn {
        let mut det = (yb[j] as f64 - y_med).clamp(-lc_cap_lo, lc_cap_hi) as f32;
        if det < 0.0 && fg_full.len() == sn {
            det *= 1.0 - fg_full[j].clamp(0.0, 1.0);
        }
        if det == 0.0 {
            continue;
        }
        let y2 = (y[j] as f64 + lc_gain * det as f64).clamp(0.0, 255.0) as f32;
        if y[j] > 0.5 {
            let mut s = y2 / y[j];
            if s > 1.0 {
                // 同 apply_pivot_scale: 不把任何通道推过 255
                let m = dch[0][j].max(dch[1][j]).max(dch[2][j]);
                if m > 255.0 {
                    s = 1.0;
                } else if m > 0.0 {
                    s = s.min(255.0 / m);
                }
            }
            for c in 0..3 {
                dch[c][j] = (dch[c][j] * s).clamp(0.0, 255.0);
            }
        } else {
            // 近黑区: 等量平移三通道, 避免比值放大噪声
            let d = y2 - y[j];
            if d != 0.0 {
                for c in 0..3 {
                    dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
                }
            }
        }
    }
}

/// 紫色修复① (调性域): 剪影像素按地面处理 — 向近黑中性压暗。
///
/// 实测归因修正: 柱体在累积段本就只有参考帧贡献 (星点门控已冻结),
/// 紫来自参考帧近黑通道比 (线性 R/G=3.25) 被调性枢轴+全局局部对比
/// 抬升 (地面同量级线性值因周围暗被压到近黑, 柱体周围是亮辉光被
/// 抬起)。故剪影须在调性域按地面语义压暗中性化, 作用域由连通
/// 剪影因子平面限定, 天空/星云像素因子为 0 不受影响。
pub fn silhouette_ground_s(st: &mut BandStore, p_argb: i32, p_factor: i32, w: i32, h: i32) -> PRes<()> {
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut argb = band_i(st, p_argb, w, y0, rows)?;
        let factor = band_f(st, p_factor, w, y0, rows)?;
        let mut dirty = false;
        for j in 0..argb.len() {
            let f = factor[j];
            if f <= 0.001 {
                continue;
            }
            let p = argb[j];
            let (r, g, b) = (argb_r(p) as f32, argb_g(p) as f32, argb_b(p) as f32);
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            let target = lum * 0.22;
            let a = (f * 0.92).clamp(0.0, 1.0);
            let nr = clamp255((r * (1.0 - a) + target * a).round() as i32);
            let ng = clamp255((g * (1.0 - a) + target * a).round() as i32);
            let nb = clamp255((b * (1.0 - a) + target * a).round() as i32);
            argb[j] = pack_argb(nr, ng, nb);
            dirty = true;
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// 色度降噪 (S 版): 只平滑 Cb/Cr (box r=2), 亮度逐位不变, G 由 Y 与平滑后的 R/B 反推。
/// v68.27: SF_CHROMA_SMOOTH_AMT 混合强度 (1=全量替换=v68.26, 0=不平滑)。
pub fn chroma_smooth_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    let amt = params::ChromaParams::from_env()
        .smooth_amt
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    const BAND: i32 = 256;
    let m_margin: i32 = gsi(2);
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - m_margin).max(0);
        let sy1 = (y1 + m_margin).min(h);
        let sh = sy1 - sy0;
        let sn = (sh * w) as usize;
        let band = band_i(st, p_argb, w, sy0, sh)?;
        let mut yy = vec![0f32; sn];
        let mut cb = vec![0f32; sn];
        let mut cr = vec![0f32; sn];
        for j in 0..sn {
            let p = band[j];
            let (r, g, b) = (argb_r(p) as f32, argb_g(p) as f32, argb_b(p) as f32);
            let yv = 0.299 * r + 0.587 * g + 0.114 * b;
            yy[j] = yv;
            cb[j] = b - yv;
            cr[j] = r - yv;
        }
        let cb_s = box_blur(&cb, w, sh, gsi(2));
        let cr_s = box_blur(&cr, w, sh, gsi(2));
        let rows = y1 - y0;
        let mut out = vec![0i32; (rows * w) as usize];
        for y in y0..y1 {
            let sbase = ((y - sy0) * w) as usize;
            let base = ((y - y0) * w) as usize;
            for x in 0..w as usize {
                let sj = sbase + x;
                let yv = yy[sj];
                // amt=1 须与旧全量替换逐位一致 (a+(b-a)*1 浮点不恒等)。
                let (cr_v, cb_v) = if amt >= 1.0 {
                    (cr_s[sj], cb_s[sj])
                } else if amt <= 0.0 {
                    (cr[sj], cb[sj])
                } else {
                    (
                        cr[sj] + (cr_s[sj] - cr[sj]) * amt,
                        cb[sj] + (cb_s[sj] - cb[sj]) * amt,
                    )
                };
                let nr = clamp255((yv + cr_v).round() as i32);
                let nb = clamp255((yv + cb_v).round() as i32);
                let ng = clamp255(((yv as f64 - 0.299 * nr as f64 - 0.114 * nb as f64) / 0.587).round() as i32);
                out[base + x] = pack_argb(nr, ng, nb);
            }
        }
        st.write_band_i(p_argb, y0, &out, rows)?;
    }
    Ok(())
}

