//! 色度金字塔治理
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

// ================= v3.1.4 堆栈域多尺度色度管理 =================

pub struct ChromaStats {
    pub adjusted_px: i64,
}

/// 色度金字塔收缩增益表 (σ = 1.5/3/6/12/24 + 基底)。增益 = 该尺度色度
/// 保留比例; 0 档为现行定版值 (F1f/simE), 1..3 档整体下调, 其中 σ≥12 的
/// 大尺度两带与基底下调最多: 该两带只改"色斑"(M2 mottle, σ4–32 的 R−G/B−G
/// 起伏), 下调越多越接近"背景色度中性化", 代价是弱化真实的大尺度色彩
/// 变化 (银河尘埃带偏红等)。预设值为按增益比例的推算起点, 需用 selfcheck
/// 的 mottle / chroma_hf 实测挑档, 不是已验证最优。
pub fn chroma_gains(level: i32) -> [f32; 5] {
    // v68.27 扫描旋钮: SF_CHROMA_GAINS="g0,g1,g2,g3,g4" 覆盖增益表
    // (回 v68.26: "0.03,0.15,0.45,0.80,0.82")。
    if let Some(v) = params::ChromaParams::from_env().gains_raw {
        let parts: Vec<f32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if parts.len() == 5 {
            return [parts[0], parts[1], parts[2], parts[3], parts[4]];
        }
    }
    // v68.42 M45 线定版: 深空档 0 档增益弱化 (stage alpha 0.75
    // 等效表)。色度收缩破矩阵噪声负相关抵消, 亮度 hp 被抬
    // +28% (stage 归因 4_mw->5_chroma disp_hp 10.58->13.53);
    // 弱化后色噪由显示域 chroma_smooth 兜底, 与 cubic/B19/
    // 频带再平衡组合达 Siril 同档。SF_CHROMA_GAINS 可覆盖回旧表
    // "0.10,0.30,0.60,0.88,0.90"; 地景档不变。
    if level == 0 && params::DsParams::from_env().tone_deepsky {
        return [0.325, 0.475, 0.70, 0.91, 0.925];
    }
    match level {
        1 => [0.03, 0.12, 0.38, 0.72, 0.74],
        2 => [0.02, 0.09, 0.30, 0.62, 0.64],
        3 => [0.02, 0.06, 0.22, 0.50, 0.52],
        _ => [0.10, 0.30, 0.60, 0.88, 0.90], // v68.27 弱化基线档还色度 (旧表 SF_CHROMA_GAINS="0.03,0.15,0.45,0.80,0.82")
    }
}

/// 背景色度治理 (BGNOISE 诊断 §4 立项, 成品域实验 F1f/simE 定版带表):
/// 对 R−G、B−G 两个色度场做 5 级高斯金字塔收缩, 只改 R/B 平面,
/// G 与亮度结构零改动。带增益 [0.03, 0.15, 0.45, 0.80, 0.82]
/// (σ = 1.5/3/6/12/24), 基底 (≥24px 与全局色度 DC) 增益 0.82 且
/// DC 保留 (newC 以 dc 为锚)。小尺度三带 (≤6px) 由羽化保护权重 w
/// 调制 (factor = g + (1−g)·w): w 来自亮度高通掩膜 (lum − box33 >
/// 5σ, 膨胀 2) ∪ 参考星盘 (半径随星流量 6..16px), 高斯 σ3 羽化;
/// 大尺度两带与基底不调制 (平滑色度场在孔径测光的盘/环采样中自相
/// 抵消, 调制反而引入边界色斑 — 成品域实测)。硬掩膜与未平滑 SNR
/// 权重均已在成品域实验中证伪 (边界色斑 / 权重噪声反噬), 不用。
/// v3.1.6 线四: 色度单通道施加 (自 chroma_manage_s 抽出, 运算逐字
/// 不变)。blurs = [σ1.5, σ3, σ6, σ12, σ24] 五级高斯 (b1..b5)。
#[allow(clippy::too_many_arguments)]
fn chroma_apply(
    chan: &mut [f32],
    c: &[f32],
    blurs: &[Vec<f32>; 5],
    dcc: f32,
    wgt: &[f32],
    ex: &[f32],
    has_ex: bool,
    w: i32,
    sy0: i32,
    y0: i32,
    y1: i32,
    count: bool,
    gains: &[f32; 5],
) -> i64 {
    let gn = *gains;
    // v68.28: 色度豁免阈值。旧 mk<=0 精确零才豁免: guided 把脊线带地面
    // 像素从 0 抬到微正后整片失去豁免, 色度收缩经全局统计放大成地面
    // 漂移 (审计 §2.4: chroma_managed_px 22.38M->24.21M, 成片差在蒙版
    // 差为 0 的底部最大)。v2 放宽到 mk<=0.05 (过渡带下沿仍算地面豁免);
    // SF_CHROMA_EXEMPT_THR 覆盖, SF_MASK_V2=0 回 0 逐字节。
    let exempt_thr: f32 = params::ChromaParams::from_env()
        .exempt_thr
        .unwrap_or(if crate::skymask::mask_v2_enabled() { 0.05 } else { 0.0 })
        .clamp(0.0, 0.5);
    let base_gain: f32 = gn[4];
    let wu = w as usize;
    let mut adjusted = 0i64;
    // 本带色度噪声的稳健 σ (抽样 MAD)。
    let tol = {
        let mut dev: Vec<f32> = Vec::new();
        for y in y0..y1 {
            let base = ((y - sy0) * w) as usize;
            for x in (0..wu).step_by(4) {
                dev.push((c[base + x] - blurs[0][base + x]).abs());
            }
        }
        if dev.is_empty() {
            0.0
        } else {
            let mid = dev.len() / 2;
            let m = *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            1.5 * 1.4826 * m
        }
    };
    for y in y0..y1 {
        let base = ((y - sy0) * w) as usize;
        for x in 0..wu {
            let j = base + x;
            if has_ex && ex[j] <= exempt_thr {
                continue;
            }
            let wv = wgt[j];
            let mut nc = dcc + (blurs[4][j] - dcc) * base_gain;
            nc += (c[j] - blurs[0][j]) * (gn[0] + (1.0 - gn[0]) * wv);
            nc += (blurs[0][j] - blurs[1][j]) * (gn[1] + (1.0 - gn[1]) * wv);
            nc += (blurs[1][j] - blurs[2][j]) * (gn[2] + (1.0 - gn[2]) * wv);
            nc += (blurs[2][j] - blurs[3][j]) * gn[3];
            nc += (blurs[3][j] - blurs[4][j]) * gn[4];
            // v67.4.14: 收缩只许把色度拉向中性, 不许明显越过。
            // 粗尺度层会把亮星/流星自身的色度能量摊给周围像素: 星周
            // R/B 被压到 0 (黑环/绿环), 流星周围出现紫色光晕。容差
            // 取本带色度噪声水平, 亮星保护区内收到 0。
            let t = tol * (1.0 - wv.clamp(0.0, 1.0));
            nc = nc.clamp(c[j].min(dcc) - t, c[j].max(dcc) + t);
            let d = nc - c[j];
            chan[j] += d;
            if count && d.abs() > 1e-5 {
                adjusted += 1;
            }
        }
    }
    adjusted
}

/// 色度金字塔模糊 worker 限额，按条带尺寸和可用内存约束并发。
pub(crate) fn chroma_blur_worker_limit(requested: usize, strip_pixels: usize, available_mb: i64) -> usize {
    let requested = requested.max(1).min(4);
    // 每个 worker 的高斯模糊至少需要两份 FP32 条带缓冲，另留 8 MiB 余量。
    let per_worker = 8u64 * 1024 * 1024 + (strip_pixels as u64).saturating_mul(8);
    let budget_mb = if available_mb > 0 { (available_mb / 10).clamp(32, 128) as u64 } else { 64 };
    let by_memory = ((budget_mb * 1024 * 1024) / per_worker).max(1) as usize;
    requested.min(by_memory).max(1)
}

fn chroma_available_mb() -> i64 {
    if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
        for line in contents.lines() {
            if let Some(value) = line.strip_prefix("MemAvailable:") {
                return value.trim().trim_end_matches("kB").trim().parse::<i64>().unwrap_or(0) / 1024;
            }
        }
    }
    0
}

pub fn chroma_manage_s(
    st: &mut BandStore,
    img: [i32; 3],
    stars: &[Star],
    w: i32,
    h: i32,
    p_exempt: i32, // >=0: 该 F32 掩膜平面 <=豁免阈值的像素豁免 (地景冻结地面, v68.28 阈值见 chroma_apply)
    threads: usize, // v3.1.6 线四: 条带内并行 worker 数 (1 = 串行同路径)
    nr_level: i32, // 彩噪收缩档位: 0 = 标准 (现行增益表, 逐字节不变), 1..3 = 渐强
) -> PRes<ChromaStats> {
    let gains = chroma_gains(nr_level);
    let strip_rows: i32 = if grid_scale() > 1.0 { 128 } else { 256 };
    let halo: i32 = gsi(96);
    const SIGMAS: [f64; 5] = [1.5, 3.0, 6.0, 12.0, 24.0];
    let wu = w as usize;

    // ---- 相位 0: 全局色度 DC ----
    let mut sums = [0f64; 3];
    for y0 in (0..h).step_by(512) {
        let y1 = (y0 + 512).min(h);
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, img[c], w, y0, y1 - y0)?;
        }
        for y in 0..(y1 - y0) as usize {
            let base = y * wu;
            for x in 0..wu {
                sums[0] += bands[0][base + x] as f64;
                sums[1] += bands[1][base + x] as f64;
                sums[2] += bands[2][base + x] as f64;
            }
        }
    }
    let npx = (w as f64) * (h as f64);
    let dc = [
        ((sums[0] - sums[1]) / npx) as f32,
        ((sums[2] - sums[1]) / npx) as f32,
    ];

    // ---- 相位 1: 带式金字塔收缩 ----
    let mut adjusted: i64 = 0;
    for y0 in (0..h).step_by(strip_rows as usize) {
        let y1 = (y0 + strip_rows).min(h);
        let sy0 = (y0 - halo).max(0);
        let sy1 = (y1 + halo).min(h);
        let srows = sy1 - sy0;
        let sn = (srows * w) as usize;
        let strip_threads = chroma_blur_worker_limit(threads, sn, chroma_available_mb());
        let mut br = band_f(st, img[0], w, sy0, srows)?;
        let bg = band_f(st, img[1], w, sy0, srows)?;
        let mut bb = band_f(st, img[2], w, sy0, srows)?;
        let ex = if p_exempt >= 0 {
            band_f(st, p_exempt, w, sy0, srows)?
        } else {
            Vec::new()
        };
        // 保护权重: 亮度高通掩膜 ∪ 参考星盘, σ3 羽化。掩膜阈值 σ0
        // 按带估计 (与成品域实验口径一致): 全图单一 σ0 会被亮带
        // 抬高/暗带压低, 实测保护权重覆盖率比实验口径多 ~50%,
        // 背景收缩被过度抑制 (run314d 分解定位, §25)。膨胀用十字
        // 两次 (曼哈顿 2) 而非切比雪夫 5×5, 同为覆盖率口径。
        let wgt = {
            let mut lum = vec![0f32; sn];
            for j in 0..sn {
                lum[j] = 0.299 * br[j] + 0.587 * bg[j] + 0.114 * bb[j];
            }
            let blur = box_blur(&lum, w, srows, gsi(16));
            let s0 = {
                let mut samp: Vec<f32> = Vec::new();
                for y in y0..y1 {
                    let base = ((y - sy0) * w) as usize;
                    let mut x = 0usize;
                    while x < wu {
                        samp.push(lum[base + x] - blur[base + x]);
                        x += 4;
                    }
                }
                samp.sort_by(|a, b| a.total_cmp(b));
                let med = samp[samp.len() / 2];
                let mut dev: Vec<f32> = samp.iter().map(|v| (v - med).abs()).collect();
                dev.sort_by(|a, b| a.total_cmp(b));
                (1.4826 * dev[dev.len() / 2] as f64) as f32
            }
            .max(1e-6);
            let mut mask = vec![0f32; sn];
            for j in 0..sn {
                if lum[j] - blur[j] > 5.0 * s0 {
                    mask[j] = 1.0;
                }
            }
            drop(lum);
            drop(blur);
            let mut mask = mask;
            for _ in 0..gsi(2) {
                mask = dilate_cross(&mask, w, srows);
            }
            for s in stars {
                if s.value <= 100.0 {
                    continue;
                }
                let r = gs((6.0 + 4.0 * (s.value as f64 / 100.0).log10()).clamp(6.0, 16.0));
                let cx = s.x as f64;
                let cy = s.y as f64;
                let ya = ((cy - r).floor() as i32).max(sy0);
                let yb = ((cy + r).ceil() as i32).min(sy1 - 1);
                if yb < ya {
                    continue;
                }
                let xa = ((cx - r).floor() as i32).max(0);
                let xb = ((cx + r).ceil() as i32).min(w - 1);
                for yy in ya..=yb {
                    let dy = yy as f64 - cy;
                    let row = ((yy - sy0) * w) as usize;
                    for xx in xa..=xb {
                        let dx = xx as f64 - cx;
                        if dx * dx + dy * dy <= r * r {
                            mask[row + xx as usize] = 1.0;
                        }
                    }
                }
            }
            gauss_blur_sep(&mask, w, srows, gs(3.0))
        };
        // 两色度通道处理 (R 通道顺带统计调整像素数)。
        // v3.1.6 线四并行化 (逐字节等值): 条带之间保持串行 — 后一
        // 条带的 halo 读到的是前一条带已写回的 R/B (串行传播语义
        // 是现行产物的一部分, 不动); 条带之内, 两通道的 c 与十个
        // 金字塔模糊均为纯函数 (只读 c/原带), 并行计算后按固定序
        // 收集; 施加按通道拆两任务 (写不相交的 br/bb)。任一像素
        // 的算术与串行逐字相同。
        let mut c_r = vec![0f32; sn];
        let mut c_b = vec![0f32; sn];
        for j in 0..sn {
            c_r[j] = br[j] - bg[j];
            c_b[j] = bb[j] - bg[j];
        }
        let (blurs_r, blurs_b): ([Vec<f32>; 5], [Vec<f32>; 5]) = if strip_threads > 1 {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let next = AtomicUsize::new(0);
            let done: std::sync::Mutex<Vec<(usize, Vec<f32>)>> = std::sync::Mutex::new(Vec::new());
            let next_ref = &next;
            let done_ref = &done;
            let cr_ref = &c_r;
            let cb_ref = &c_b;
            std::thread::scope(|sc| {
                for _ in 0..strip_threads.min(10) {
                    sc.spawn(move || loop {
                        let t = next_ref.fetch_add(1, Ordering::Relaxed);
                        if t >= 10 {
                            break;
                        }
                        let src = if t < 5 { cr_ref } else { cb_ref };
                        let v = gauss_blur_sep(src, w, srows, gs(SIGMAS[t % 5]));
                        done_ref.lock().unwrap_or_else(|e| e.into_inner()).push((t, v));
                    });
                }
            });
            let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
            done.sort_by_key(|(t, _)| *t);
            let mut it = done.into_iter().map(|(_, v)| v);
            let br5: [Vec<f32>; 5] = [it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap()];
            let bb5: [Vec<f32>; 5] = [it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap()];
            (br5, bb5)
        } else {
            (
                [
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[0])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[1])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[2])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[3])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[4])),
                ],
                [
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[0])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[1])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[2])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[3])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[4])),
                ],
            )
        };
        let has_ex = p_exempt >= 0;
        if strip_threads > 1 {
            let br_ref = &blurs_r;
            let bb_ref = &blurs_b;
            let cr_ref = &c_r;
            let cb_ref = &c_b;
            let wgt_ref = &wgt;
            let ex_ref = &ex;
            let (mut br_m, mut bb_m) = (std::mem::take(&mut br), std::mem::take(&mut bb));
            let (adj_r, adj_b) = std::thread::scope(|sc| {
                let h1 = sc.spawn(move || {
                    let a = chroma_apply(&mut br_m, cr_ref, br_ref, dc[0], wgt_ref, ex_ref, has_ex, w, sy0, y0, y1, true, &gains);
                    (a, br_m)
                });
                let h2 = sc.spawn(move || {
                    let a = chroma_apply(&mut bb_m, cb_ref, bb_ref, dc[1], wgt_ref, ex_ref, has_ex, w, sy0, y0, y1, false, &gains);
                    (a, bb_m)
                });
                (h1.join().unwrap(), h2.join().unwrap())
            });
            adjusted += adj_r.0 + adj_b.0;
            br = adj_r.1;
            bb = adj_b.1;
        } else {
            adjusted += chroma_apply(&mut br, &c_r, &blurs_r, dc[0], &wgt, &ex, has_ex, w, sy0, y0, y1, true, &gains);
            let _ = chroma_apply(&mut bb, &c_b, &blurs_b, dc[1], &wgt, &ex, has_ex, w, sy0, y0, y1, false, &gains);
        }
        let rows = y1 - y0;
        let off = ((y0 - sy0) * w) as usize;
        let cnt = (rows * w) as usize;
        st.write_band_f(img[0], y0, &br[off..off + cnt], rows)?;
        st.write_band_f(img[2], y0, &bb[off..off + cnt], rows)?;
    }
    Ok(ChromaStats {
        adjusted_px: adjusted,
    })
}

