//! 流星/弱流星融合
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

/// 主档融合注入像素的分布统计 (诊断用): 3×3 分区计数 + 按"融合前均值/背景"分 4 档。
pub static METEOR_CELL: [std::sync::atomic::AtomicI64; 9] = [const { std::sync::atomic::AtomicI64::new(0) }; 9];
pub static METEOR_FRM_ALL: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
pub static METEOR_FRM_BOT: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
/// 被"天空级加严阈值"挡掉的通道像素数 (诊断)。
pub static METEOR_SKY_REJ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// 主档融合: 融合前均值 < 此倍数×背景 的像素视为"纯天空"。
pub const METEOR_SKY_LEVEL: f32 = 3.0; // v36.33: 1.3 → 3.0 (1.3–3 档 19.8 万 px 同为噪声尾, 原先没有加严)
/// 纯天空像素要求 (max−mean) 之外的绝对超出量至少为 此倍数×单帧噪声σ (0 = 关闭)。
pub const METEOR_SKY_NSIG: f32 = 10.0; // v36.32: 8 → 10 (实机 96% 天空级注入仅 8–10σ, 是彩噪主要来源)
/// 纯天空像素的"单帧尖峰"判据: (max−mean) 须 ≥ 此倍数 × 该像素自身的帧间亮度σ (0 = 关闭)。
/// 单帧里出现一次的瞬变 (66 帧中 1 帧) 比值约 √N×1.5≈12; 持续数帧的慢速目标 (k 帧) 约 1.5√(N/k);
/// 高斯噪声的最大值只有约 3.6, 随机电报噪声/抖动像素更低。实机 66 帧: 天空级注入 22.7 万 px 中
/// 95.6% 的超出量仅 8–10σ(全局), 呈噪声尾部形态, 且均匀分布在所有帧。
pub const METEOR_SKY_RATIO: f32 = 5.0;
pub static METEOR_SKY_RATIO_REJ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_NOISE_SIG_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 诊断: 天空级 (融合前均值/背景<1.3) 注入像素的 按帧序分布 / 超出量(σ)分档 / 星点 3 倍光晕内占比。
pub static METEOR_SKY_FRM: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
pub static METEOR_SKY_SIG: [std::sync::atomic::AtomicI64; 5] = [const { std::sync::atomic::AtomicI64::new(0) }; 5];
pub static METEOR_SKY_HALO: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_SKY_TOT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_LVL: [std::sync::atomic::AtomicI64; 4] = [const { std::sync::atomic::AtomicI64::new(0) }; 4];

/// 一级流星融合 (S 版): 含 v2.0.2 空间支撑守卫 (命中像素 3×3 内 >=3 个命中才注入)。
#[allow(clippy::too_many_arguments)]
pub fn blend_meteor_cov_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    p_changed: i32,
    w: i32,
    h: i32,
    noise_sig: f32,
    // 星点否决圆盘 (x, y, 半径 px, 全分辨率坐标): 盘内的像素不参与融合。
    // 实机 66 帧: 星点边缘因 0.5–1.2 px 的帧间位置抖动, 在 max/mean 判据下被大量误判为瞬变
    // (主档注入 72 万 px, 远多于真实流星所需); 注入的是 66 帧最大值, 既拉长星点
    // (多帧偏移位置的并集, 呈平行四边形) 又抬高底噪。关融合后白颗粒/色度高频降 80–90%。
    veto: &[(f32, f32, f32)],
    p_arg: i32,
    sky_nsig: f32,
    p_sig: i32,
    sky_ratio: f32,
    // 参与叠加的帧数: 帧间 σ 做留一修正用。
    frames: i32,
) -> PRes<i32> {
    const BAND: i32 = 128;
    use std::sync::atomic::Ordering::Relaxed;
    for a in METEOR_CELL.iter() {
        a.store(0, Relaxed);
    }
    for a in METEOR_LVL.iter() {
        a.store(0, Relaxed);
    }
    METEOR_SKY_REJ.store(0, Relaxed);
    METEOR_SKY_HALO.store(0, Relaxed);
    METEOR_SKY_RATIO_REJ.store(0, Relaxed);
    METEOR_SKY_TOT.store(0, Relaxed);
    for a in METEOR_SKY_FRM.iter().chain(METEOR_SKY_SIG.iter()) {
        a.store(0, Relaxed);
    }
    METEOR_NOISE_SIG_BITS.store(noise_sig.to_bits(), Relaxed);
    for a in METEOR_FRM_ALL.iter().chain(METEOR_FRM_BOT.iter()) {
        a.store(0, Relaxed);
    }
    let mut changed = 0i32;
    // v68.33: 边缘带不注入 (低覆盖/源边框伪影整带误注入, M45
    // 顶边红带)。SF_METEOR_EDGE_PX 默认 48, =0 回旧口径。
    let edge_px = params::MiscParams::from_env()
        .meteor_edge_px
        .unwrap_or(48)
        .max(0);
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let rows = y1 - y0;
        let sy0 = (y0 - 1).max(0);
        let sy1 = (y1 + 1).min(h);
        let sh = sy1 - sy0;
        let sn = (sh * w) as usize;
        let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            mean[c] = band_f(st, p_mean[c], w, sy0, sh)?;
            mx[c] = band_f(st, p_max[c], w, sy0, sh)?;
            bg[c] = band_f(st, p_bg[c], w, sy0, sh)?;
        }
        let cov = band_b(st, p_cov, w, sy0, sh)?;
        let sgm = if p_sig >= 0 && sky_ratio > 0.0 { band_f(st, p_sig, w, sy0, sh)? } else { Vec::new() };
        let argb = if p_arg >= 0 { band_h(st, p_arg, w, sy0, sh)? } else { Vec::new() };
        // Java 口径: hit 为"任一通道通过"的像素掩膜 (支撑门按此掩膜计),
        // 逐通道通过结果另存, 决定每通道是否写入。
        let mut hit = vec![false; sn];
        let mut hit_ch = vec![false; sn * 3];
        let mut vmask = vec![false; sn];
        for &(vx, vy, vr) in veto {
            let ya = ((vy - vr).floor() as i32).max(sy0);
            let yb = ((vy + vr).ceil() as i32).min(sy1 - 1);
            if ya > yb {
                continue;
            }
            let xa = ((vx - vr).floor() as i32).max(0);
            let xb = ((vx + vr).ceil() as i32).min(w - 1);
            let r2 = vr * vr;
            for yy in ya..=yb {
                let dy = yy as f32 - vy;
                let row = ((yy - sy0) * w) as usize;
                for xx in xa..=xb {
                    let dx = xx as f32 - vx;
                    if dx * dx + dy * dy <= r2 {
                        vmask[row + xx as usize] = true;
                    }
                }
            }
        }
        // 诊断用: 星点 3 倍半径光晕掩膜 (不参与判定)
        let mut halo = vec![false; sn];
        for &(vx, vy, vr0) in veto {
            let vr = vr0 * 3.0;
            let ya = ((vy - vr).floor() as i32).max(sy0);
            let yb = ((vy + vr).ceil() as i32).min(sy1 - 1);
            if ya > yb {
                continue;
            }
            let xa = ((vx - vr).floor() as i32).max(0);
            let xb = ((vx + vr).ceil() as i32).min(w - 1);
            let r2 = vr * vr;
            for yy in ya..=yb {
                let dy = yy as f32 - vy;
                let row = ((yy - sy0) * w) as usize;
                for xx in xa..=xb {
                    let dx = xx as f32 - vx;
                    if dx * dx + dy * dy <= r2 {
                        halo[row + xx as usize] = true;
                    }
                }
            }
        }
        for j in 0..sn {
            if vmask[j] {
                continue;
            }
            if edge_px > 0 {
                let (ex, ey) = ((j as i32) % w, sy0 + (j as i32) / w);
                if ex < edge_px || ey < edge_px || ex >= w - edge_px || ey >= h - edge_px {
                    continue;
                }
            }
            let cov_frac = cov[j] as f32 / 255.0;
            let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
            // v67.4.14: p_sig 含流星帧自身, 单个离群值在 n 帧里的 z 最大只有
            // sqrt(n-1) (16 帧 3.9), 绿通道因此整条过不了 sky_ratio=5 的门,
            // 流星只剩红蓝 (发紫、带黑点)。改用扣掉最亮样本后的 σ。
            let sig_loo = if sgm.is_empty() {
                0.0
            } else if frames >= 4 {
                let n = frames as f32;
                let el = 0.299 * (mx[0][j] - mean[0][j]).max(0.0)
                    + 0.587 * (mx[1][j] - mean[1][j]).max(0.0)
                    + 0.114 * (mx[2][j] - mean[2][j]).max(0.0);
                let var = (n * sgm[j] * sgm[j] - el * el * n / (n - 1.0)) / (n - 1.0);
                var.max(noise_sig * noise_sig).sqrt()
            } else {
                sgm[j]
            };
            for c in 0..3 {
                let off = (METEOR_K1 * bg[c][j].max(0.0)).max(METEOR_NS1 * noise_sig) * cov_s;
                let mut pass = mx[c][j] > mean[c][j] * METEOR_RATIO_F + off && mx[c][j] > mean[c][j];
                if pass && sky_nsig > 0.0 && mean[1][j] < METEOR_SKY_LEVEL * bg[1][j].max(1e-6) {
                    // 纯天空像素: 流星/星点不会在这里出现"仅凭相对比"的命中, 多为噪声尾/单帧尖峰
                    if mx[c][j] - mean[c][j] <= sky_nsig * noise_sig * cov_s {
                        pass = false;
                        METEOR_SKY_REJ.fetch_add(1, Relaxed);
                    } else if !sgm.is_empty() && mx[c][j] - mean[c][j] < sky_ratio * sig_loo {
                        pass = false;
                        METEOR_SKY_RATIO_REJ.fetch_add(1, Relaxed);
                    }
                }
                hit_ch[c * sn + j] = pass;
                if pass {
                    hit[j] = true;
                }
            }
        }
        let mut chg = if p_changed >= 0 {
            band_b(st, p_changed, w, y0, rows)?
        } else {
            Vec::new()
        };
        let mut dirty = false;
        let mut chg_dirty = false;
        for y in y0..y1 {
            let base = ((y - y0) * w) as usize;
            let sbase = ((y - sy0) * w) as usize;
            for x in 0..w as usize {
                let j = base + x;
                let sj = sbase + x;
                if !hit[sj] {
                    continue;
                }
                // 3×3 支撑计数 (任一通道命中掩膜, 含自身; 与 Java 同口径)
                let mut cnt = 0i32;
                for dy in -1..=1 {
                    let yy = y + dy;
                    if yy < 0 || yy >= h {
                        continue;
                    }
                    let b2 = ((yy - sy0) * w) as usize;
                    for dx in -1..=1 {
                        let xx = x as i32 + dx;
                        if xx < 0 || xx >= w {
                            continue;
                        }
                        if hit[b2 + xx as usize] {
                            cnt += 1;
                        }
                    }
                }
                if cnt < 3 {
                    continue;
                }
                let mut any = false;
                let lvl_ratio = mean[1][sj] / bg[1][sj].max(1e-6);
                let g_before = mean[1][sj];
                for c in 0..3 {
                    if hit_ch[c * sn + sj] {
                        mean[c][sj] = mx[c][sj];
                        any = true;
                    }
                }
                if any {
                    let cell = ((y * 3 / h) * 3 + (x as i32 * 3 / w)) as usize;
                    METEOR_CELL[cell.min(8)].fetch_add(1, Relaxed);
                    let li = if lvl_ratio < 1.3 { 0 } else if lvl_ratio < 3.0 { 1 } else if lvl_ratio < 10.0 { 2 } else { 3 };
                    METEOR_LVL[li].fetch_add(1, Relaxed);
                    if li == 0 {
                        METEOR_SKY_TOT.fetch_add(1, Relaxed);
                        if halo[sj] {
                            METEOR_SKY_HALO.fetch_add(1, Relaxed);
                        }
                        let ex = (mx[1][sj] - g_before) / noise_sig.max(1e-9);
                        let bi = if ex < 10.0 { 0 } else if ex < 15.0 { 1 } else if ex < 25.0 { 2 } else if ex < 50.0 { 3 } else { 4 };
                        METEOR_SKY_SIG[bi].fetch_add(1, Relaxed);
                        if !argb.is_empty() {
                            METEOR_SKY_FRM[(argb[sj] as usize).min(255)].fetch_add(1, Relaxed);
                        }
                    }
                    if !argb.is_empty() {
                        let fi = (argb[sj] as usize).min(255); // 诊断分桶封顶 255, 轨迹归属走 U16 平面不受影响
                        METEOR_FRM_ALL[fi].fetch_add(1, Relaxed);
                        if y >= h * 2 / 3 {
                            METEOR_FRM_BOT[fi].fetch_add(1, Relaxed);
                        }
                    }
                    changed += 1;
                    dirty = true;
                    if p_changed >= 0 && chg[j] == 0 {
                        chg[j] = 1;
                        chg_dirty = true;
                    }
                }
            }
        }
        if dirty {
            for c in 0..3 {
                let mut out = vec![0f32; (rows * w) as usize];
                for y in y0..y1 {
                    let sbase = ((y - sy0) * w) as usize;
                    let base = ((y - y0) * w) as usize;
                    out[base..base + w as usize]
                        .copy_from_slice(&mean[c][sbase..sbase + w as usize]);
                }
                st.write_band_f(p_mean[c], y0, &out, rows)?;
            }
        }
        if chg_dirty {
            st.write_band_b(p_changed, y0, &chg, rows)?;
        }
    }
    Ok(changed)
}

pub(crate) fn principal_axis_aspect(cxx: f64, cyy: f64, cxy: f64) -> f64 {
    let trace = cxx.max(0.0) + cyy.max(0.0);
    let disc = ((cxx - cyy).powi(2) + 4.0 * cxy * cxy).sqrt();
    let major = ((trace + disc) * 0.5).max(0.0);
    let minor = ((trace - disc) * 0.5).max(0.0);
    (major / minor.max(1e-9)).sqrt()
}

pub(crate) fn find_root(parent: &mut [i32], mut x: i32) -> i32 {
    let mut r = x;
    while parent[r as usize] != r {
        r = parent[r as usize];
    }
    while parent[x as usize] != r {
        let n = parent[x as usize];
        parent[x as usize] = r;
        x = n;
    }
    r
}

fn kth_cov(hist: &[i32], hi: usize, k: i32) -> f64 {
    let mut acc = 0i32;
    let base = hi * 256;
    for b in 0..256 {
        acc += hist[base + b];
        if acc > k {
            return (b as f32 / 255.0) as f64;
        }
    }
    1.0
}

/// 圆盘列表在 [y0, y0+rows) 行带上的覆盖掩膜 (手动排除区用)。
pub fn disc_mask_band(discs: &[(f32, f32, f32)], w: i32, y0: i32, rows: i32) -> Vec<bool> {
    let mut m = vec![false; (w * rows) as usize];
    let y1 = y0 + rows;
    for &(vx, vy, vr) in discs {
        let ya = ((vy - vr).floor() as i32).max(y0);
        let yb = ((vy + vr).ceil() as i32).min(y1 - 1);
        if ya > yb {
            continue;
        }
        let xa = ((vx - vr).floor() as i32).max(0);
        let xb = ((vx + vr).ceil() as i32).min(w - 1);
        let r2 = vr * vr;
        for yy in ya..=yb {
            let dy = yy as f32 - vy;
            let row = ((yy - y0) * w) as usize;
            for xx in xa..=xb {
                let dx = xx as f32 - vx;
                if dx * dx + dy * dy <= r2 {
                    m[row + xx as usize] = true;
                }
            }
        }
    }
    m
}

/// 二级弱流星融合 (S 版): 流式两遍并查集标记, 与 Java 逐式一致。
#[allow(clippy::too_many_arguments)]
pub fn blend_meteor_weak_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    p_changed: i32,
    w: i32,
    h: i32,
    noise_sig: f32,
    // 手动排除区 (圆盘, 全分辨率坐标): 盘内不产生弱信号候选
    exclude: &[(f32, f32, f32)],
) -> PRes<WeakStats> {
    let mut stats = WeakStats::default();
    const BAND: i32 = 256;
    // 阶段 1: 候选图
    let p_cand = st.alloc_zeroed(U8)?;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        let mean_l = luma_band(st, p_mean, w, y0, rows)?;
        let max_l = luma_band(st, p_max, w, y0, rows)?;
        let bg_l = luma_band(st, p_bg, w, y0, rows)?;
        let cov_q = band_b(st, p_cov, w, y0, rows)?;
        let mut cand = vec![0u8; n];
        let exm = if exclude.is_empty() { Vec::new() } else { disc_mask_band(exclude, w, y0, rows) };
        for j in 0..n {
            if !exm.is_empty() && exm[j] {
                continue;
            }
            let cov_frac = cov_q[j] as f32 / 255.0;
            let off = (METEOR_K2 * bg_l[j].max(0.0)).max(METEOR_NS2 * noise_sig)
                * (METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac);
            if max_l[j] > mean_l[j] * WEAK_RATIO_F + off {
                cand[j] = 1;
                stats.candidates += 1;
            }
        }
        st.write_band_b(p_cand, y0, &cand, rows)?;
    }
    if stats.candidates == 0 {
        st.free_plane(p_cand);
        return Ok(stats);
    }
    // 阶段 2: 逐行并查集标记
    let p_lab = st.alloc(U32)?;
    let mut parent: Vec<i32> = vec![0; 1024];
    let mut n_lab = 0i32;
    let mut prev_lab = vec![0i32; w as usize];
    let mut cur_lab = vec![0i32; w as usize];
    let mut prev_cand = vec![0u8; w as usize];
    let mut cur_cand = vec![0u8; w as usize];
    for y in 0..h {
        st.read_band_b(p_cand, y, &mut cur_cand, 1)?;
        for x in 0..w as usize {
            if cur_cand[x] == 0 {
                cur_lab[x] = 0;
                continue;
            }
            let mut nb = [0i32; 4];
            let mut nn = 0usize;
            if x > 0 && cur_cand[x - 1] != 0 {
                nb[nn] = cur_lab[x - 1];
                nn += 1;
            }
            if y > 0 {
                if x > 0 && prev_cand[x - 1] != 0 {
                    nb[nn] = prev_lab[x - 1];
                    nn += 1;
                }
                if prev_cand[x] != 0 {
                    nb[nn] = prev_lab[x];
                    nn += 1;
                }
                if x + 1 < w as usize && prev_cand[x + 1] != 0 {
                    nb[nn] = prev_lab[x + 1];
                    nn += 1;
                }
            }
            if nn == 0 {
                n_lab += 1;
                if n_lab as usize >= parent.len() {
                    parent.resize(parent.len() * 2, 0);
                }
                parent[n_lab as usize] = n_lab;
                cur_lab[x] = n_lab;
            } else {
                let rep = nb[0];
                let r0 = find_root(&mut parent, nb[0]);
                for i in 1..nn {
                    let r = find_root(&mut parent, nb[i]);
                    if r != r0 {
                        parent[r as usize] = r0;
                    }
                }
                cur_lab[x] = rep;
            }
        }
        st.write_band_i(p_lab, y, &cur_lab, 1)?;
        std::mem::swap(&mut prev_lab, &mut cur_lab);
        std::mem::swap(&mut prev_cand, &mut cur_cand);
    }
    // 阶段 3: 每根统计
    let nl = (n_lab + 1) as usize;
    let mut cnt = vec![0i32; nl];
    let mut minx = vec![w; nl];
    let mut maxx = vec![0i32; nl];
    let mut miny = vec![h; nl];
    let mut maxy = vec![0i32; nl];
    let mut lab_row = vec![0i32; w as usize];
    for y in 0..h {
        st.read_band_i(p_lab, y, &mut lab_row, 1)?;
        for x in 0..w {
            let lab = lab_row[x as usize];
            if lab == 0 {
                continue;
            }
            let r = find_root(&mut parent, lab) as usize;
            cnt[r] += 1;
            if x < minx[r] {
                minx[r] = x;
            }
            if x > maxx[r] {
                maxx[r] = x;
            }
            if y < miny[r] {
                miny[r] = y;
            }
            if y > maxy[r] {
                maxy[r] = y;
            }
        }
    }
    let mut total_comp = 0i32;
    let mut size_ok = vec![false; nl];
    for r in 1..nl {
        if cnt[r] == 0 {
            continue;
        }
        total_comp += 1;
        let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
        size_ok[r] = diag >= WEAK_MIN_DIAG as f64
            && cnt[r] >= WEAK_MIN_PIXELS
            && cnt[r] <= WEAK_MAX_PIXELS
            && (cnt[r] as f32) <= WEAK_MAX_COUNT_PER_DIAG * diag as f32 + 40.0;
    }
    // 几何二次筛选：用像素坐标协方差的主/次轴比判断细长性，而非包围盒宽高比。
    // 因此斜向直线不会因包围盒近似正方形而被误拒；紧凑噪声团会被排除。
    let mut moment_idx = vec![-1i32; nl];
    let mut moment_roots = Vec::new();
    for r in 1..nl {
        if size_ok[r] {
            moment_idx[r] = moment_roots.len() as i32;
            moment_roots.push(r);
        }
    }
    if !moment_roots.is_empty() {
        let mut sx = vec![0.0f64; moment_roots.len()];
        let mut sy = vec![0.0f64; moment_roots.len()];
        let mut sxx = vec![0.0f64; moment_roots.len()];
        let mut syy = vec![0.0f64; moment_roots.len()];
        let mut sxy = vec![0.0f64; moment_roots.len()];
        for y in 0..h {
            st.read_band_i(p_lab, y, &mut lab_row, 1)?;
            for x in 0..w as usize {
                let lab = lab_row[x];
                if lab == 0 { continue; }
                let root = find_root(&mut parent, lab) as usize;
                let mi = moment_idx[root];
                if mi < 0 { continue; }
                let k = mi as usize;
                let xf = x as f64;
                let yf = y as f64;
                sx[k] += xf;
                sy[k] += yf;
                sxx[k] += xf * xf;
                syy[k] += yf * yf;
                sxy[k] += xf * yf;
            }
        }
        for (k, &root) in moment_roots.iter().enumerate() {
            let n = cnt[root] as f64;
            let cxx = (sxx[k] / n - (sx[k] / n).powi(2)).max(0.0);
            let cyy = (syy[k] / n - (sy[k] / n).powi(2)).max(0.0);
            let cxy = sxy[k] / n - (sx[k] / n) * (sy[k] / n);
            let aspect = principal_axis_aspect(cxx, cyy, cxy);
            if !aspect.is_finite() || aspect < WEAK_MIN_ASPECT {
                size_ok[root] = false;
            }
        }
    }
    // 阶段 4: 覆盖中位数 (256 桶直方图)
    let mut hist_idx = vec![-1i32; nl];
    let mut n_hist = 0usize;
    for r in 1..nl {
        if size_ok[r] {
            hist_idx[r] = n_hist as i32;
            n_hist += 1;
        }
    }
    let mut kept = vec![false; nl];
    if n_hist > 0 {
        let mut hist = vec![0i32; n_hist * 256];
        let mut cov_row = vec![0u8; w as usize];
        for y in 0..h {
            st.read_band_i(p_lab, y, &mut lab_row, 1)?;
            st.read_band_b(p_cov, y, &mut cov_row, 1)?;
            for x in 0..w as usize {
                let lab = lab_row[x];
                if lab == 0 {
                    continue;
                }
                let hi = hist_idx[find_root(&mut parent, lab) as usize];
                if hi >= 0 {
                    hist[hi as usize * 256 + cov_row[x] as usize] += 1;
                }
            }
        }
        for r in 1..nl {
            let hi = hist_idx[r];
            if hi < 0 {
                continue;
            }
            let n = cnt[r];
            let med = if n % 2 == 1 {
                kth_cov(&hist, hi as usize, n / 2)
            } else {
                (kth_cov(&hist, hi as usize, n / 2 - 1) + kth_cov(&hist, hi as usize, n / 2)) / 2.0
            };
            if med >= WEAK_MIN_MED_COV {
                kept[r] = true;
            }
        }
    }
    for r in 1..nl {
        if kept[r] {
            stats.kept_components += 1;
        }
    }
    stats.rejected_components = total_comp - stats.kept_components;
    // 阶段 5: 注入
    if stats.kept_components > 0 {
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let n = (rows * w) as usize;
            let lab = band_i(st, p_lab, w, y0, rows)?;
            let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mean[c] = band_f(st, p_mean[c], w, y0, rows)?;
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            let cov_q = band_b(st, p_cov, w, y0, rows)?;
            let mut chg = if p_changed >= 0 {
                band_b(st, p_changed, w, y0, rows)?
            } else {
                Vec::new()
            };
            let mut dirty = false;
            let mut chg_dirty = false;
            for j in 0..n {
                let l = lab[j];
                if l == 0 || !kept[find_root(&mut parent, l) as usize] {
                    continue;
                }
                let cov_frac = cov_q[j] as f32 / 255.0;
                let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
                let mut hit = false;
                for c in 0..3 {
                    let off = (METEOR_K2 * bg[c][j].max(0.0)).max(METEOR_NS2 * noise_sig) * cov_s;
                    if mx[c][j] > mean[c][j] * WEAK_RATIO_F + off && mx[c][j] > mean[c][j] {
                        mean[c][j] = mx[c][j];
                        hit = true;
                    }
                }
                if hit {
                    stats.kept_pixels += 1;
                    dirty = true;
                    if p_changed >= 0 && chg[j] == 0 {
                        chg[j] = 1;
                        chg_dirty = true;
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_mean[c], y0, &mean[c], rows)?;
                }
            }
            if chg_dirty {
                st.write_band_b(p_changed, y0, &chg, rows)?;
            }
        }
    }
    st.free_plane(p_cand);
    st.free_plane(p_lab);
    Ok(stats)
}

