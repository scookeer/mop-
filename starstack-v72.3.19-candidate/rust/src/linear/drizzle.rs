//! 深空 drizzle (v68.45): 积累端 drop 重叠核, 输出网格 scale× 原生。
//!
//! 设计 (逆映射等价形式): 经典 drizzle 把每个源像素缩成边长
//! pixfrac (源 px) 的 drop 前向投到 scale× 输出网格, 输出像素值
//! = Σ(overlap·v)/Σoverlap。源像素 j 的 drop 与输出像素 o 的
//! 交叠面积只依赖两者中心距: 一维交叠长 =
//! overlap([j-pf/2, j+pf/2], [c-1/(2s), c+1/(2s)]), 其中 c 是
//! 输出像素中心经对齐变换 tf (参考系->源帧, 仿射/多项式/
//! LensWarp 统一接口 Transform::map) 映射到的源坐标, 输出格
//! 边长在源单位约 1/s (雅可比≈1, 近恒等变换的二阶小量)。
//! 因此可逆映射逐输出像素求值: 只需 tf 前向映射, 不需逆变换
//! (多项式/LensWarp 无解析逆), 且与前向 drop 在局部平移近似下
//! 逐项等价。核支撑半宽 (pf+1/s)/2 < 1 (s>=1.5, pf<=1), 每轴
//! 至多 2-3 个抽头, 无插值平滑 (对比双线性/双三次 warp 核)。
//!
//! 权重归一: 一维权重乘 s/pf, 使内区每帧 Σw≈1 (pf=1 时恒=1),
//! sum_w 语义与 1× 路径一致 (cov=sum_w/valid、Pass B clip 权重、
//! finalize 均值/σ 公式不改)。逐帧样本值 v=Σw_j v_j/Σw_j,
//! 样本权重 = Σw_j·feather·qw。
//!
//! 映射加速: tf 在 8 网格 px 步长的格点上求值、像素间双线性
//! 插值源坐标。仿射映射插值精确; 多项式/LensWarp 曲率在 8px
//! 内造成的坐标误差 <0.01px (单测锁定)。逐像素 tf.map 在
//! 2× 网格 (72Mpx×28 帧) 不可接受。
//!
//! 条带化: 输出行带 128 网格行/带, 带间并行、带内帧序累加
//! (每像素浮点加法顺序与线程数无关)。平面在 BandStore 文件
//! backing (网格尺寸), 内存只随带宽×带高, 不随面积全量驻留。
//! 检查点在 drizzle 时由上层禁用 (journal 几何为原生尺寸)。

use super::*;

/// drizzle 配置 (scale>1 才启用; 默认关, 既有路径逐字节不变)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DrizzleCfg {
    pub scale: f32,
    pub pixfrac: f32,
}

impl DrizzleCfg {
    pub(super) fn from_opt(opt: &LinOptions) -> Option<DrizzleCfg> {
        if opt.drizzle_scale > 1.01 && opt.drizzle_scale.is_finite() {
            Some(DrizzleCfg {
                scale: opt.drizzle_scale.clamp(1.1, 2.0),
                pixfrac: if opt.drizzle_pixfrac.is_finite() {
                    opt.drizzle_pixfrac.clamp(0.3, 1.0)
                } else {
                    0.8
                },
            })
        } else {
            None
        }
    }
    /// 输出网格尺寸 (原生 w×h -> 网格 gw×gh)。
    pub(super) fn grid_dims(&self, w: i32, h: i32) -> (i32, i32) {
        (
            ((w as f64 * self.scale as f64).round() as i32).max(1),
            ((h as f64 * self.scale as f64).round() as i32).max(1),
        )
    }
    /// 网格像素 o 的中心在参考系的坐标 (像素中心约定与 warp 一致:
    /// 原生像素中心在整数坐标)。
    #[inline]
    pub(super) fn ref_coord(&self, o: i32) -> f64 {
        (o as f64 + 0.5) / self.scale as f64 - 0.5
    }
}

/// 一维归一化 drop 交叠权重: 源像素 j 的 drop [j-pf/2, j+pf/2]
/// 与输出格 [c-1/(2s), c+1/(2s)] 的交叠长 × (s/pf)。
/// pf=1 时对 j 求和恒为 1; pf<1 时随相位在 pf..1 间变化
/// (drop 覆盖率的真实涨落, 由权重图归一吸收)。
#[inline]
pub(super) fn kernel_w1d(c: f64, j: i32, scale: f32, pixfrac: f32) -> f32 {
    let pf = pixfrac as f64;
    let half_cell = 0.5 / scale as f64;
    let lo = (j as f64 - pf / 2.0).max(c - half_cell);
    let hi = (j as f64 + pf / 2.0).min(c + half_cell);
    let ov = (hi - lo).max(0.0);
    (ov * scale as f64 / pf) as f32
}

/// 映射格点步长 (网格 px)。
const LATTICE_STEP: i32 = 8;

/// 一条输出带内某帧的源坐标格点 (双线性插值求逐像素源坐标)。
struct Lattice {
    /// 节点源坐标 (sx, sy), 行主序 nx×ny。
    nodes: Vec<(f64, f64)>,
    nx: usize,
    gy0: i32,
}

impl Lattice {
    fn build(tf: Option<&Transform>, cfg: &DrizzleCfg, gw: i32, gy0: i32, gy1: i32) -> Lattice {
        let nx = ((gw - 1) / LATTICE_STEP + 2).max(2) as usize;
        let ny = ((gy1 - 1 - gy0) / LATTICE_STEP + 2).max(2) as usize;
        let mut nodes = Vec::with_capacity(nx * ny);
        for iy in 0..ny {
            let gy = gy0 + iy as i32 * LATTICE_STEP;
            let ry = cfg.ref_coord(gy);
            for ix in 0..nx {
                let gx = ix as i32 * LATTICE_STEP;
                let rx = cfg.ref_coord(gx);
                nodes.push(match tf {
                    Some(t) => t.map(rx, ry),
                    None => (rx, ry),
                });
            }
        }
        Lattice { nodes, nx, gy0 }
    }
    #[inline]
    fn at(&self, gx: i32, gy: i32) -> (f64, f64) {
        let fx = gx as f64 / LATTICE_STEP as f64;
        let fy = (gy - self.gy0) as f64 / LATTICE_STEP as f64;
        let ix = fx.floor() as usize;
        let iy = fy.floor() as usize;
        let tx = fx - ix as f64;
        let ty = fy - iy as f64;
        let n = &self.nodes;
        let nx = self.nx;
        let a = n[iy * nx + ix];
        let b = n[iy * nx + ix + 1];
        let c = n[(iy + 1) * nx + ix];
        let d = n[(iy + 1) * nx + ix + 1];
        (
            (a.0 * (1.0 - tx) + b.0 * tx) * (1.0 - ty) + (c.0 * (1.0 - tx) + d.0 * tx) * ty,
            (a.1 * (1.0 - tx) + b.1 * tx) * (1.0 - ty) + (c.1 * (1.0 - tx) + d.1 * tx) * ty,
        )
    }
}

/// 逐帧逐带样本遍历: 对输出带 [gy0,gy1)×[0,gw) 每像素求
/// (权重, r, g, b, feather) 并回调 (j = 带内下标)。
/// 源带 s_* 只含原生行 [sy0, sy0+src_rows)。色度校正/gain/off
/// 在回调外由调用方按 plan 处理时需 ref 坐标, 故回调带 ref 坐标。
#[allow(clippy::too_many_arguments)]
fn for_each_sample<F: FnMut(usize, f32, f32, f32, f32, f32, f64, f64)>(
    cfg: &DrizzleCfg,
    plan: &LPlan,
    w: i32,
    h: i32,
    gw: i32,
    gy0: i32,
    gy1: i32,
    sy0: i32,
    s_r: &[f32],
    s_g: &[f32],
    s_b: &[f32],
    s_valid: &[u8],
    chroma: Option<(&[Vec<f32>; 2], i32, i32, f64)>,
    mut f: F,
) {
    let src_rows = (s_r.len() as i32) / w.max(1);
    let lat = Lattice::build(plan.tf.as_ref(), cfg, gw, gy0, gy1);
    let hw = (cfg.pixfrac as f64 + 1.0 / cfg.scale as f64) / 2.0;
    for gy in gy0..gy1 {
        let ry = cfg.ref_coord(gy);
        let base = ((gy - gy0) * gw) as usize;
        for gx in 0..gw {
            let (sx, sy) = lat.at(gx, gy);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            let feather = (d / FEATHER_PX as f64).clamp(0.0, 1.0) as f32;
            if feather <= 0.0 {
                continue;
            }
            let jx0 = (sx - hw).floor() as i32;
            let jx1 = (sx + hw).ceil() as i32;
            let jy0 = (sy - hw).floor() as i32;
            let jy1 = (sy + hw).ceil() as i32;
            let (mut wsum, mut bad_w) = (0f32, 0f32);
            let (mut vr, mut vg, mut vb) = (0f32, 0f32, 0f32);
            for jy in jy0..=jy1 {
                if jy < 0 || jy >= h {
                    continue;
                }
                let wy = kernel_w1d(sy, jy, cfg.scale, cfg.pixfrac);
                if wy <= 0.0 {
                    continue;
                }
                let ly = jy - sy0;
                if ly < 0 || ly >= src_rows {
                    continue;
                }
                let row = (ly * w) as usize;
                for jx in jx0..=jx1 {
                    if jx < 0 || jx >= w {
                        continue;
                    }
                    let wx = kernel_w1d(sx, jx, cfg.scale, cfg.pixfrac);
                    if wx <= 0.0 {
                        continue;
                    }
                    let wgt = wx * wy;
                    let q = row + jx as usize;
                    if s_valid[q] == 0 {
                        bad_w += wgt;
                        continue;
                    }
                    wsum += wgt;
                    vr += wgt * s_r[q];
                    vg += wgt * s_g[q];
                    vb += wgt * s_b[q];
                }
            }
            // 与 warp 路径 warped_valid>=0.999 同口径: 无效支撑
            // 占比 >0.1% 的样本整弃, 不跨无效洞插值。
            if wsum <= 0.0 || bad_w > 0.001 * (wsum + bad_w) {
                continue;
            }
            let iw = 1.0 / wsum;
            let (mut r, mut g, mut b) = (vr * iw, vg * iw, vb * iw);
            if let Some((corr, cgw, cgh, cell)) = chroma {
                let rx = cfg.ref_coord(gx);
                let fx = (rx + 0.5) / cell - 0.5;
                let fy = (ry + 0.5) / cell - 0.5;
                r -= sample_chroma_grid(&corr[0], cgw, cgh, fx, fy);
                b -= sample_chroma_grid(&corr[1], cgw, cgh, fx, fy);
            }
            if plan.gain != 1.0 {
                r *= plan.gain;
                g *= plan.gain;
                b *= plan.gain;
            }
            if plan.off != [0.0f32; 3] {
                r += plan.off[0];
                g += plan.off[1];
                b += plan.off[2];
            }
            f(base + gx as usize, wsum * feather * plan.qw, r, g, b, feather, cfg.ref_coord(gx), ry);
        }
    }
}

/// 某输出带在某帧实际触及的原生源行范围 (含核支撑裕量)。
fn band_source_range(
    cfg: &DrizzleCfg,
    plan: &LPlan,
    w: i32,
    h: i32,
    gy0: i32,
    gy1: i32,
) -> (i32, i32) {
    let ry0 = cfg.ref_coord(gy0).floor() as i32 - 2;
    let ry1 = cfg.ref_coord(gy1 - 1).ceil() as i32 + 3;
    match &plan.tf {
        Some(tf) => {
            let (a, b) = source_range(tf, w, h, ry0.max(0), ry1.min(h).max(ry0.max(0) + 1));
            ((a - 2).max(0), (b + 2).min(h))
        }
        None => (ry0.max(0), ry1.min(h)),
    }
}

const BAND_G: i32 = 128;

/// drizzle Pass A: 与 accumulate_pass_a 同平面语义, 网格尺寸 gw×gh,
/// 源帧原生 w×h。gate/silhouette/partial/HDR 组合由上层拒绝
/// (深空纯天空档无地景门控), 此处断言式忽略不存在的平面。
#[allow(clippy::too_many_arguments)]
pub(super) fn accumulate_pass_a_drizzle(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &mut LAccum,
    opt: &LinOptions,
    cfg: &DrizzleCfg,
    w: i32,
    h: i32,
    gw: i32,
    gh: i32,
) -> LRes<()> {
    let purity = opt.purity || opt.meteor;
    let meteor = acc.p_max_r >= 0;
    let plans = std::mem::take(&mut acc.plans);
    let (p_sum_r, p_sum_g, p_sum_b, p_sum_w, p_sum_sq) =
        (acc.p_sum_r, acc.p_sum_g, acc.p_sum_b, acc.p_sum_w, acc.p_sum_sq);
    let (p_max_r, p_max_g, p_max_b, p_arg) = (acc.p_max_r, acc.p_max_g, acc.p_max_b, acc.p_arg);
    // v68.60 B-07: 与 1x 路径同口径首样本偏移方差 (K 借 SIGMA 槽)。
    let shifted = purity && acc.var_shifted && acc.p_sig >= 0;
    let p_shift = if shifted { acc.p_sig } else { -1 };
    let (cgw, cgh, ccell) = (acc.chroma_gw, acc.chroma_gh, acc.chroma_cell);
    let st_ref: &BandStore = store;
    let n_bands = ((gh + BAND_G - 1) / BAND_G) as usize;
    let job = |bi: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let gy0 = bi as i32 * BAND_G;
        let gy1 = (gy0 + BAND_G).min(gh);
        let rows = gy1 - gy0;
        let bn = (rows * gw) as usize;
        let mut dec = 0.0f64;
        let mut st_r = vec![0f32; bn];
        let mut st_g = vec![0f32; bn];
        let mut st_b = vec![0f32; bn];
        let mut st_w = vec![0f32; bn];
        let mut st_sq = if purity { vec![0f32; bn] } else { Vec::new() };
        let mut k_band: Vec<f32> = if shifted { vec![f32::NAN; bn] } else { Vec::new() };
        for plan in plans.iter() {
            let (sy0, sy1) = band_source_range(cfg, plan, w, h, gy0, gy1);
            let (by0, by1) = expand_min_rows((sy0 - 16).max(0), (sy1 + 16).min(h), h);
            let t_bf = std::time::Instant::now();
            s.begin_band_frame(plan.index, by0, by1)?;
            dec += t_bf.elapsed().as_secs_f64();
            let res = (|| -> LRes<()> {
                let sn = ((sy1 - sy0) * w) as usize;
                let mut s_r = vec![0f32; sn];
                let mut s_g = vec![0f32; sn];
                let mut s_b = vec![0f32; sn];
                let mut s_valid = vec![0u8; sn];
                s.read_band_with_mask(sy0, sy1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                let (mut mx_r, mut mx_g, mut mx_b) = (Vec::new(), Vec::new(), Vec::new());
                let mut arg_b: Vec<u16> = Vec::new();
                let fidx = plan.index.clamp(0, 65535) as u16;
                let meteor_frame = meteor && !opt.meteor_skip.contains(&plan.index);
                if meteor_frame {
                    arg_b = posts::band_h(st_ref, p_arg, gw, gy0, rows)?;
                    mx_r = posts::band_f(st_ref, p_max_r, gw, gy0, rows)?;
                    mx_g = posts::band_f(st_ref, p_max_g, gw, gy0, rows)?;
                    mx_b = posts::band_f(st_ref, p_max_b, gw, gy0, rows)?;
                }
                let chroma = plan
                    .chroma_corr
                    .as_ref()
                    .map(|c| (c, cgw, cgh, ccell));
                for_each_sample(
                    cfg, plan, w, h, gw, gy0, gy1, sy0, &s_r, &s_g, &s_b, &s_valid, chroma,
                    |j, wgt, r, g, b, feather, _rx, _ry| {
                        stage_sample(
                            &mut st_r, &mut st_g, &mut st_b, &mut st_w,
                            if purity { Some(&mut st_sq) } else { None },
                            if shifted { Some(&mut k_band) } else { None },
                            j, wgt, r, g, b,
                        );
                        if meteor_frame && feather >= 0.5 {
                            if r > mx_r[j] {
                                mx_r[j] = r;
                            }
                            if g > mx_g[j] {
                                mx_g[j] = g;
                                arg_b[j] = fidx;
                            }
                            if b > mx_b[j] {
                                mx_b[j] = b;
                            }
                        }
                    },
                );
                if meteor_frame {
                    st_ref.write_band_f(p_max_r, gy0, &mx_r, rows)?;
                    st_ref.write_band_f(p_max_g, gy0, &mx_g, rows)?;
                    st_ref.write_band_f(p_max_b, gy0, &mx_b, rows)?;
                    st_ref.write_band_h(p_arg, gy0, &arg_b, rows)?;
                }
                Ok(())
            })();
            s.end_frame();
            res?;
            crate::progress::tick();
        }
        flush_one(st_ref, p_sum_r, gw, gy0, rows, &st_r)?;
        flush_one(st_ref, p_sum_g, gw, gy0, rows, &st_g)?;
        flush_one(st_ref, p_sum_b, gw, gy0, rows, &st_b)?;
        flush_one(st_ref, p_sum_w, gw, gy0, rows, &st_w)?;
        if purity {
            flush_one(st_ref, p_sum_sq, gw, gy0, rows, &st_sq)?;
        }
        if shifted {
            for v in k_band.iter_mut() {
                if !v.is_finite() {
                    *v = 0.0;
                }
            }
            st_ref.write_band_f(p_shift, gy0, &k_band, rows)?;
        }
        Ok(dec)
    };
    crate::progress::begin(n_bands * plans.len());
    let threads = par_threads_accum(opt, gw);
    let sums = par_for_each_src(n_bands, threads, &*src, &job)?;
    acc.decode_secs += sums.iter().cloned().fold(0.0f64, f64::max);
    acc.plans = plans;
    Ok(())
}

/// drizzle Pass B sigma clip: 逐帧核样本对网格均值/σ 做
/// clip_sample (含 PSF 豁免门, 门在网格均值上算,
/// purity_mf_gate 半径已按 grid_scale 缩放)。
/// v68.60 B-07: drizzle 的 σ 已是偏移方差口径, 但最终拒绝仍为
/// 单遍 (Winsorized 带内迭代未移植到 drizzle 网格, 默认关的
/// 实验功能; summary/result 明示 legacy-single-pass-drizzle)。
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_sigma_clip_pass_b_drizzle(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &mut LAccum,
    opt: &LinOptions,
    cfg: &DrizzleCfg,
    w: i32,
    h: i32,
    gw: i32,
    gh: i32,
) -> LRes<()> {
    let plans = std::mem::take(&mut acc.plans);
    let (p_mean_r, p_mean_g, p_mean_b, p_sig) =
        (acc.p_mean_r, acc.p_mean_g, acc.p_mean_b, acc.p_sig);
    let psf_on = std::env::var("SF_CLIP_PSF").map(|v| v != "0").unwrap_or(true);
    let k_psf = std::env::var("SF_CLIP_PSF_SIGMA")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(5.0);
    let mut p_gate = -1i32;
    if psf_on {
        let t0 = std::env::var("SF_CLIP_PSF_T0")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.8)
            .max(0.0);
        let t1 = std::env::var("SF_CLIP_PSF_T1")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(3.2)
            .max(t0 + 0.01);
        p_gate = store.alloc(F32)?;
        const STRIP: i32 = 256;
        let m = (12.0 * cfg.scale).ceil() as i32;
        for y0 in (0..gh).step_by(STRIP as usize) {
            let y1 = (y0 + STRIP).min(gh);
            let sy0 = (y0 - m).max(0);
            let sy1 = (y1 + m).min(gh);
            let sh = sy1 - sy0;
            let mr = posts::band_f(store, p_mean_r, gw, sy0, sh)?;
            let mg = posts::band_f(store, p_mean_g, gw, sy0, sh)?;
            let mb = posts::band_f(store, p_mean_b, gw, sy0, sh)?;
            let lum: Vec<f32> = (0..mr.len())
                .map(|j| 0.299 * mr[j] + 0.587 * mg[j] + 0.114 * mb[j])
                .collect();
            let gate = posts::purity_mf_gate(&lum, gw, sh, t0, t1);
            let from = ((y0 - sy0) * gw) as usize;
            let to = ((y1 - sy0) * gw) as usize;
            store.write_band_f(p_gate, y0, &gate[from..to], y1 - y0)?;
        }
    }
    let (cgw, cgh, ccell) = (acc.chroma_gw, acc.chroma_gh, acc.chroma_cell);
    let st_ref: &BandStore = store;
    let n_bands = ((gh + BAND_G - 1) / BAND_G) as usize;
    let kept_total = std::sync::atomic::AtomicU64::new(0);
    let rejected_total = std::sync::atomic::AtomicU64::new(0);
    let job = |bi: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let gy0 = bi as i32 * BAND_G;
        let gy1 = (gy0 + BAND_G).min(gh);
        let rows = gy1 - gy0;
        let bn = (rows * gw) as usize;
        let mut dec = 0.0f64;
        let mut st_r = vec![0f32; bn];
        let mut st_g = vec![0f32; bn];
        let mut st_b = vec![0f32; bn];
        let mut st_w = vec![0f32; bn];
        let mut st_cnt = vec![0u16; bn];
        let mut m_r = posts::band_f(st_ref, p_mean_r, gw, gy0, rows)?;
        let mut m_g = posts::band_f(st_ref, p_mean_g, gw, gy0, rows)?;
        let mut m_b = posts::band_f(st_ref, p_mean_b, gw, gy0, rows)?;
        let sig_b = posts::band_f(st_ref, p_sig, gw, gy0, rows)?;
        let gate_b: Vec<f32> = if p_gate >= 0 {
            posts::band_f(st_ref, p_gate, gw, gy0, rows)?
        } else {
            Vec::new()
        };
        let k_base = clip_sigma();
        let (mut kept, mut rejected) = (0u64, 0u64);
        for plan in plans.iter() {
            let (sy0, sy1) = band_source_range(cfg, plan, w, h, gy0, gy1);
            let t_bf = std::time::Instant::now();
            s.begin_band_frame(plan.index, sy0, sy1)?;
            dec += t_bf.elapsed().as_secs_f64();
            let res = (|| -> LRes<()> {
                let sn = ((sy1 - sy0) * w) as usize;
                let mut s_r = vec![0f32; sn];
                let mut s_g = vec![0f32; sn];
                let mut s_b = vec![0f32; sn];
                let mut s_valid = vec![0u8; sn];
                s.read_band_with_mask(sy0, sy1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                let chroma = plan.chroma_corr.as_ref().map(|c| (c, cgw, cgh, ccell));
                for_each_sample(
                    cfg, plan, w, h, gw, gy0, gy1, sy0, &s_r, &s_g, &s_b, &s_valid, chroma,
                    |j, wgt, r, g, b, _feather, _rx, _ry| {
                        if clip_sample(
                            &m_r, &m_g, &m_b, &sig_b,
                            &mut st_r, &mut st_g, &mut st_b, &mut st_w, &mut st_cnt,
                            j, wgt, r, g, b,
                            if gate_b.is_empty() {
                                k_base
                            } else {
                                k_base + gate_b[j].clamp(0.0, 1.0) * (k_psf - k_base)
                            },
                            opt.clip_chroma_guard,
                        ) {
                            kept += 1;
                        } else {
                            rejected += 1;
                        }
                    },
                );
                Ok(())
            })();
            s.end_frame();
            res?;
            crate::progress::tick();
        }
        for j in 0..bn {
            if st_cnt[j] as i32 >= CLIP_MIN_KEPT && st_w[j] > 0.0 {
                let iw = 1.0 / st_w[j];
                m_r[j] = st_r[j] * iw;
                m_g[j] = st_g[j] * iw;
                m_b[j] = st_b[j] * iw;
            }
        }
        st_ref.write_band_f(p_mean_r, gy0, &m_r, rows)?;
        st_ref.write_band_f(p_mean_g, gy0, &m_g, rows)?;
        st_ref.write_band_f(p_mean_b, gy0, &m_b, rows)?;
        kept_total.fetch_add(kept, std::sync::atomic::Ordering::Relaxed);
        rejected_total.fetch_add(rejected, std::sync::atomic::Ordering::Relaxed);
        Ok(dec)
    };
    crate::progress::begin(n_bands * plans.len());
    let threads = par_threads_sigma(opt, gw);
    let sums = par_for_each_src(n_bands, threads, &*src, &job);
    acc.plans = plans;
    if p_gate >= 0 {
        store.free_plane(p_gate);
    }
    let sums = sums?;
    acc.decode_secs += sums.iter().cloned().fold(0.0f64, f64::max);
    acc.reject_kept = kept_total.load(std::sync::atomic::Ordering::Relaxed);
    acc.reject_rejected = rejected_total.load(std::sync::atomic::Ordering::Relaxed);
    acc.reject_path = format!(
        "legacy-single-pass-drizzle(var={})",
        if acc.var_shifted { "shifted" } else { "legacy" }
    );
    acc.clip_applied = true;
    Ok(())
}

/// 亚像素抖动统计: 各帧变换在画面中心的偏移小数部分分布。
/// 返回 (std_x, std_y, 4×4 相位格占用数, 有效帧数)。
pub(super) fn jitter_stats(
    infos: &[FrameInfo],
    w: i32,
    h: i32,
) -> (f64, f64, usize, usize) {
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let mut frac: Vec<(f64, f64)> = vec![(0.0, 0.0)];
    for f in infos {
        if let Some(t) = &f.transform {
            let (sx, sy) = t.map(cx, cy);
            frac.push(((sx - cx).rem_euclid(1.0), (sy - cy).rem_euclid(1.0)));
        }
    }
    let n = frac.len();
    let circ_std = |vals: &[f64]| -> f64 {
        // 圆统计: 相位均匀分布时圆标准差 -> 大; 聚集时 -> 0。
        let (mut sc, mut ss) = (0.0f64, 0.0f64);
        for &v in vals {
            let a = v * std::f64::consts::TAU;
            sc += a.cos();
            ss += a.sin();
        }
        let r = ((sc * sc + ss * ss).sqrt() / vals.len() as f64).clamp(1e-9, 1.0);
        (-2.0 * r.ln()).sqrt() / std::f64::consts::TAU
    };
    let xs: Vec<f64> = frac.iter().map(|p| p.0).collect();
    let ys: Vec<f64> = frac.iter().map(|p| p.1).collect();
    let mut bins = [false; 16];
    for &(x, y) in &frac {
        let bx = ((x * 4.0) as usize).min(3);
        let by = ((y * 4.0) as usize).min(3);
        bins[by * 4 + bx] = true;
    }
    (
        circ_std(&xs),
        circ_std(&ys),
        bins.iter().filter(|&&b| b).count(),
        n,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(scale: f32, pf: f32) -> DrizzleCfg {
        DrizzleCfg { scale, pixfrac: pf }
    }

    #[test]
    fn kernel_weight_normalization() {
        // pf=1: 任意相位 Σ_j w = 1 (drop 无缝平铺)。
        for &s in &[1.5f32, 2.0] {
            for k in 0..20 {
                let c = k as f64 / 20.0;
                let sum: f32 = (-2..=2).map(|j| kernel_w1d(c, j, s, 1.0)).sum();
                assert!((sum - 1.0).abs() < 1e-5, "s={s} c={c} sum={sum}");
            }
        }
        // pf<1: Σ 随相位涨落但均值≈1; 单抽头上限 (1/s)(s/pf)=1/pf
        // (drop 中心与输出格重合时), 下限 >0 (pf>=0.6 无孔洞)。
        for &pf in &[0.6f32, 0.7, 0.8, 0.9] {
            let mut mean = 0.0f64;
            for k in 0..100 {
                let c = k as f64 / 100.0;
                let sum: f32 = (-2..=2).map(|j| kernel_w1d(c, j, 2.0, pf)).sum();
                assert!(sum > 0.3 && sum <= 1.0 / pf + 1e-5, "pf={pf} c={c} sum={sum}");
                mean += sum as f64;
            }
            mean /= 100.0;
            assert!((mean - 1.0).abs() < 0.02, "pf={pf} mean={mean}");
        }
    }

    #[test]
    fn kernel_pixfrac_boundary() {
        // pf=0.3, s=2: drop 0.6 网格 px, 存在零权重相位 (孔洞),
        // 权重图归一须能吸收 (wsum=0 样本被弃, 不产生 NaN)。
        let mut holes = 0;
        for k in 0..100 {
            let c = k as f64 / 100.0;
            let sum: f32 = (-2..=2).map(|j| kernel_w1d(c, j, 2.0, 0.3)).sum();
            if sum == 0.0 {
                holes += 1;
            }
        }
        assert!(holes > 0, "pf=0.3 应出现孔洞相位");
        // pf>=0.6, s=2: drop>=1.2 网格 px, 无孔洞。
        for k in 0..100 {
            let c = k as f64 / 100.0;
            let sum: f32 = (-2..=2).map(|j| kernel_w1d(c, j, 2.0, 0.6)).sum();
            assert!(sum > 0.0);
        }
        // 核支撑: |c-j| > (pf+1/s)/2 时权重恒 0。
        assert_eq!(kernel_w1d(0.0, 1, 2.0, 0.8), 0.0);
        assert!(kernel_w1d(0.4, 1, 2.0, 0.8) > 0.0);
    }

    #[test]
    fn grid_dims_and_ref_coord() {
        let c = cfg(2.0, 0.8);
        assert_eq!(c.grid_dims(5202, 3464), (10404, 6928));
        assert_eq!(cfg(1.5, 0.8).grid_dims(5202, 3464), (7803, 5196));
        // 网格像素中心映射回原生: o=0 -> -0.25, o=1 -> 0.25 (s=2)。
        assert!((c.ref_coord(0) + 0.25).abs() < 1e-12);
        assert!((c.ref_coord(1) - 0.25).abs() < 1e-12);
        // 原生像素中心 x 的网格坐标 (x+0.5)s-0.5 与 ref_coord 互逆。
        for x in [0i32, 100, 5201] {
            let g = (x as f64 + 0.5) * 2.0 - 0.5;
            assert!((c.ref_coord(g.round() as i32) - x as f64).abs() <= 0.25);
        }
    }

    #[test]
    fn lattice_matches_exact_map() {
        // 多项式 + 镜头模型变换下格点插值误差 <0.01px。
        let mut t = Transform::from_affine([[1.0002, 0.001, 3.25], [-0.001, 0.9998, -2.5]]);
        t.poly = true;
        t.ncx = 2600.0;
        t.ncy = 1730.0;
        t.ns = 2600.0;
        t.coef_x = vec![0.0012, 1.0002, 0.001, 0.004, -0.002, 0.003, 0.001, 0.0, -0.001, 0.0005];
        t.coef_y = vec![-0.001, -0.001, 0.9998, -0.003, 0.002, 0.004, -0.0005, 0.001, 0.0, 0.001];
        let c = cfg(2.0, 0.8);
        let lat = Lattice::build(Some(&t), &c, 10404, 1000, 1128);
        let mut max_err = 0.0f64;
        for gy in 1000..1128 {
            for gx in (0..10404).step_by(37) {
                let (ax, ay) = lat.at(gx, gy);
                let (ex, ey) = t.map(c.ref_coord(gx), c.ref_coord(gy));
                max_err = max_err.max((ax - ex).abs()).max((ay - ey).abs());
            }
        }
        assert!(max_err < 0.01, "lattice err {max_err}");
    }

    #[test]
    fn constant_image_and_weight_map() {
        // 常量图 drizzle: 内区样本值恒 = 常量, 权重≈1 (pf=1 恒 1)。
        let (w, h) = (256i32, 192i32);
        let c = cfg(2.0, 1.0);
        let (gw, gh) = c.grid_dims(w, h);
        let s = vec![0.25f32; (w * h) as usize];
        let valid = vec![1u8; (w * h) as usize];
        let plan = LPlan {
            index: 0,
            tf: Some(Transform::from_affine([[1.0, 0.0, 0.37], [0.0, 1.0, -0.21]])),
            gate_stars: Vec::new(),
            chroma_corr: None,
            qw: 1.0,
            gain: 1.0,
            off: [0.0; 3],
        };
        let mut n = 0;
        for_each_sample(
            &c, &plan, w, h, gw, 128, 256, 0, &s, &s, &s, &valid, None,
            |j, wgt, r, g, b, feather, _rx, _ry| {
                let gx = (j as i32) % gw;
                if gx > 8 && gx < gw - 8 && feather >= 1.0 {
                    assert!((r - 0.25).abs() < 1e-6 && (g - 0.25).abs() < 1e-6 && (b - 0.25).abs() < 1e-6);
                    assert!((wgt - 1.0).abs() < 1e-4, "wgt {wgt}");
                    n += 1;
                }
            },
        );
        assert!(n > 1000);
    }

    #[test]
    fn off_by_default() {
        let opt = LinOptions::default();
        assert!(DrizzleCfg::from_opt(&opt).is_none());
        let mut opt = LinOptions::default();
        opt.drizzle_scale = 1.0;
        assert!(DrizzleCfg::from_opt(&opt).is_none());
        opt.drizzle_scale = 2.0;
        opt.drizzle_pixfrac = 5.0;
        assert_eq!(DrizzleCfg::from_opt(&opt).unwrap().pixfrac, 1.0);
    }
}
