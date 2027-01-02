//! v3.1.6 线三: 应用内自检 (引擎侧度量)。
//!
//! 规格: frames66/SELFCHECK_SPEC.md (全文实现)。在组装末端
//! (chroma_smooth 之后、p_img 释放之前) 对内存中的最终线性平面
//! p_img 与显示平面 p_argb 直接度量, 产出一段 JSON, 由 job 层以
//! selfcheck_b64 随结果带回, Java 侧负责存储/对照/判定/渲染。
//!
//! 不变量:
//! - 本模块全部只读 (band_f/band_i 读带), 不写任何平面, 不参与
//!   任何产物计算 — 开/关自检产物逐字节一致 (验收项)。
//! - 引擎摘要文本一字不改: 自检段由 Java 拼接。
//! - 口径与外部测量脚本同源 (bg11.py / fields 口径 / redex 口径 /
//!   M31SQ §6), 但实现按规格的机内简化: FIR 高斯半径
//!   ceil(3σ_step) (scipy 为 4σ 截断)、M5 用中位路径采样 +
//!   cheb 环 bg (外部为均值采样 + 边缘 bg + 质心精修)。差异由
//!   run15 双测校准对账 (规格 §6) 兜底, 超限指标置 trusted:false。
//!
//! 成本: 软截止 12s (到点按规格 §5.3 顺序降级), 硬顶 20s 在
//! 阶段粒度上保证 (单阶段最坏 ~4s)。

use crate::detector::Star;
use crate::posts;
use crate::store::BandStore;
use std::time::Instant;

pub const SC_SCHEMA: i32 = 1;
/// 软截止 (秒): 越过后按 §5.3 顺序跳过可降级阶段。
const SOFT_DEADLINE_SECS: f64 = 20.0;

pub struct ScParams {
    pub mode: String,
    pub input_kind: String,
    pub diag_mode: String,
    pub valid_frames: i32,
    pub mw_level: i32,
    pub enhance_mode: i32,
    pub purity: bool,
    pub chroma_stack: bool,
    pub meteor_changed: i64,
    pub meteor_weak_changed: i64,
    pub weak_candidates: i64,
    pub weak_kept: i64,
    pub weak_rejected: i64,
    pub spike_cleaned: i64,
    pub chroma_managed_px: i64,
    pub chroma_frames: i64,
    pub clip_reconstructed: i64,
    pub star_clip_reconstructed: i64,
    pub store_peak_mb: f64,
    /// [decode, detect, align, accum, post_so_far, mw, chroma, recon]
    pub phases: [f64; 8],
}

// ---------- numpy 口径基础统计 ----------

fn median_np(v: &[f32]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2] as f64
    } else {
        (s[n / 2 - 1] as f64 + s[n / 2] as f64) / 2.0
    }
}

fn median_np_inplace(s: &mut [f32]) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2] as f64
    } else {
        (s[n / 2 - 1] as f64 + s[n / 2] as f64) / 2.0
    }
}

/// rsig = 1.4826 * median(|x - median(x)|) (bg11.py 同定义)。
fn rsig_np(v: &[f32]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let med = median_np(v);
    let dev: Vec<f32> = v.iter().map(|&x| (x as f64 - med).abs() as f32).collect();
    1.4826 * median_np(&dev)
}

fn std_np(v: &[f32]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mean: f64 = v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    let var: f64 = v.iter().map(|&x| (x as f64 - mean) * (x as f64 - mean)).sum::<f64>()
        / v.len() as f64;
    var.sqrt()
}

// ---------- 卷积 (scipy reflect 边界) ----------

/// scipy 'reflect' 索引: (d c b a | a b c d | d c b a), 三角波折叠。
fn reflect_idx(i: i32, n: i32) -> i32 {
    if n <= 1 {
        return 0;
    }
    let period = 2 * n - 2;
    let mut m = i % period;
    if m < 0 {
        m += period;
    }
    if m >= n {
        m = period - m;
    }
    m
}

/// 可分离高斯 (reflect 边界, f64 累加)。radius_mode: 0 = scipy
/// (int(4σ+0.5)); 1 = 规格 M2 (ceil(3σ))。
fn gauss_reflect(src: &[f32], w: i32, h: i32, sigma: f64, radius_mode: i32) -> Vec<f32> {
    let rad = if radius_mode == 1 {
        (3.0 * sigma).ceil() as i32
    } else {
        (4.0 * sigma + 0.5) as i32
    }
    .max(1);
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
    let mut tmp = vec![0f32; src.len()];
    let mut dst = vec![0f32; src.len()];
    for y in 0..hu {
        let base = y * wu;
        for x in 0..wu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * src[base + reflect_idx(x as i32 + i, w) as usize] as f64;
            }
            tmp[base + x] = acc as f32;
        }
    }
    for x in 0..wu {
        for y in 0..hu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * tmp[reflect_idx(y as i32 + i, h) as usize * wu + x] as f64;
            }
            dst[y * wu + x] = acc as f32;
        }
    }
    dst
}

/// 3×3 全邻域二值膨胀 (规格 §2.0: 3×3 膨胀)。
fn dilate3x3(src: &[bool], w: i32, h: i32) -> Vec<bool> {
    let (wu, hu) = (w as usize, h as usize);
    let mut out = vec![false; src.len()];
    for y in 0..hu {
        for x in 0..wu {
            let mut any = false;
            for dy in -1i32..=1 {
                let yy = (y as i32 + dy).clamp(0, h - 1) as usize;
                for dx in -1i32..=1 {
                    let xx = (x as i32 + dx).clamp(0, w - 1) as usize;
                    if src[yy * wu + xx] {
                        any = true;
                    }
                }
            }
            out[y * wu + x] = any;
        }
    }
    out
}

/// 4 连通分量计数: 面积在 [1, max_area] 的分量数 (彩点口径)。
fn count_components(mask: &[bool], w: i32, h: i32, max_area: i32) -> i64 {
    let (wu, _hu) = (w as usize, h as usize);
    let mut seen = vec![false; mask.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut count = 0i64;
    for start in 0..mask.len() {
        if !mask[start] || seen[start] {
            continue;
        }
        let mut area = 0i32;
        seen[start] = true;
        stack.push(start);
        while let Some(j) = stack.pop() {
            area += 1;
            let x = (j % wu) as i32;
            let y = (j / wu) as i32;
            for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w || ny >= h {
                    continue;
                }
                let nj = ny as usize * wu + nx as usize;
                if mask[nj] && !seen[nj] {
                    seen[nj] = true;
                    stack.push(nj);
                }
            }
        }
        if area >= 1 && area <= max_area {
            count += 1;
        }
    }
    count
}

// ---------- 平面读取 ----------

/// 读三通道补丁 (原点可出界, 出界部分 reflect 填充)。
/// 返回 [R,G,B] 各 pw*ph。分块按行读带, 避免整补丁多次往返。
fn read_patch3(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    ox: i32,
    oy: i32,
    pw: i32,
    ph: i32,
) -> Result<[Vec<f32>; 3], String> {
    let sx0 = ox.max(0);
    let sy0 = oy.max(0);
    let sx1 = (ox + pw).min(w);
    let sy1 = (oy + ph).min(h);
    let mut out = [
        vec![0f32; (pw * ph) as usize],
        vec![0f32; (pw * ph) as usize],
        vec![0f32; (pw * ph) as usize],
    ];
    if sx1 > sx0 && sy1 > sy0 {
        let sw = (sx1 - sx0) as usize;
        for c in 0..3 {
            let mut y = sy0;
            while y < sy1 {
                let rows = (sy1 - y).min(256);
                let band = posts::band_f(st, p_img[c], w, y, rows)?;
                for r in 0..rows as usize {
                    let src = &band[r * w as usize + sx0 as usize..r * w as usize + sx1 as usize];
                    let dst_row = (y + r as i32 - oy) as usize * pw as usize + (sx0 - ox) as usize;
                    out[c][dst_row..dst_row + sw].copy_from_slice(src);
                }
                y += rows;
            }
        }
        // reflect 填充源框之外的像素 (单次反射足够: 出界量 < 源框尺寸)
        let bx = (sx0 - ox) as usize;
        let by = (sy0 - oy) as usize;
        let bw = sw;
        let bh = (sy1 - sy0) as usize;
        for c in 0..3 {
            let plane = &mut out[c];
            for py in 0..ph as usize {
                for px in 0..pw as usize {
                    if px >= bx && px < bx + bw && py >= by && py < by + bh {
                        continue;
                    }
                    let rx = reflect_idx(px as i32 - bx as i32, bw as i32) as usize + bx;
                    let ry = reflect_idx(py as i32 - by as i32, bh as i32) as usize + by;
                    plane[py * pw as usize + px] = plane[ry * pw as usize + rx];
                }
            }
        }
    }
    Ok(out)
}

/// 读单通道亮度窗 (线性三通道加权和; 原点可出界 reflect 填充)。
fn read_window_lum(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    ox: i32,
    oy: i32,
    pw: i32,
    ph: i32,
) -> Result<Vec<f32>, String> {
    let ch = read_patch3(st, p_img, w, h, ox, oy, pw, ph)?;
    let mut lum = vec![0f32; (pw * ph) as usize];
    for j in 0..lum.len() {
        lum[j] = 0.299 * ch[0][j] + 0.587 * ch[1][j] + 0.114 * ch[2][j];
    }
    Ok(lum)
}

/// 读 argb 显示亮度窗 (0..1)。
fn read_window_view(
    st: &BandStore,
    p_argb: i32,
    w: i32,
    h: i32,
    ox: i32,
    oy: i32,
    pw: i32,
    ph: i32,
) -> Result<Vec<f32>, String> {
    let sx0 = ox.max(0);
    let sy0 = oy.max(0);
    let sx1 = (ox + pw).min(w);
    let sy1 = (oy + ph).min(h);
    let mut out = vec![0f32; (pw * ph) as usize];
    if sx1 > sx0 && sy1 > sy0 {
        let mut y = sy0;
        while y < sy1 {
            let rows = (sy1 - y).min(256);
            let band = posts::band_i(st, p_argb, w, y, rows)?;
            for r in 0..rows as usize {
                for x in sx0..sx1 {
                    let v = band[r * w as usize + x as usize];
                    let rr = ((v >> 16) & 0xff) as f32;
                    let gg = ((v >> 8) & 0xff) as f32;
                    let bb = (v & 0xff) as f32;
                    out[(y + r as i32 - oy) as usize * pw as usize + (x - ox) as usize] =
                        (0.299 * rr + 0.587 * gg + 0.114 * bb) / 255.0;
                }
            }
            y += rows;
        }
        let bx = (sx0 - ox) as usize;
        let by = (sy0 - oy) as usize;
        let bw = (sx1 - sx0) as usize;
        let bh = (sy1 - sy0) as usize;
        for py in 0..ph as usize {
            for px in 0..pw as usize {
                if px >= bx && px < bx + bw && py >= by && py < by + bh {
                    continue;
                }
                let rx = reflect_idx(px as i32 - bx as i32, bw as i32) as usize + bx;
                let ry = reflect_idx(py as i32 - by as i32, bh as i32) as usize + by;
                out[py * pw as usize + px] = out[ry * pw as usize + rx];
            }
        }
    }
    Ok(out)
}

/// 双线性采样 (坐标钳制到图内)。
fn bilinear(a: &[f32], w: i32, h: i32, x: f64, y: f64) -> f64 {
    let xc = x.clamp(0.0, (w - 1) as f64);
    let yc = y.clamp(0.0, (h - 1) as f64);
    let x0 = xc.floor() as i32;
    let y0 = yc.floor() as i32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = xc - x0 as f64;
    let fy = yc - y0 as f64;
    let (wu, _) = (w as usize, h as usize);
    let v00 = a[y0 as usize * wu + x0 as usize] as f64;
    let v01 = a[y0 as usize * wu + x1 as usize] as f64;
    let v10 = a[y1 as usize * wu + x0 as usize] as f64;
    let v11 = a[y1 as usize * wu + x1 as usize] as f64;
    (v00 * (1.0 - fx) + v01 * fx) * (1.0 - fy) + (v10 * (1.0 - fx) + v11 * fx) * fy
}

/// 方形路径中位 (规格 §2.5/§2.9: 每边 max(16, 8w) 点, linspace
/// endpoint=false, 双线性采样, 取中位)。
fn sq_path_median(a: &[f32], w: i32, h: i32, cx: f64, cy: f64, half: f64) -> f64 {
    let n = (16.0f64).max(8.0 * half) as usize;
    let mut vals: Vec<f32> = Vec::with_capacity(4 * n);
    for i in 0..n {
        let t = -half + 2.0 * half * (i as f64) / (n as f64);
        vals.push(bilinear(a, w, h, cx + t, cy - half) as f32);
        vals.push(bilinear(a, w, h, cx + t, cy + half) as f32);
        vals.push(bilinear(a, w, h, cx - half, cy + t) as f32);
        vals.push(bilinear(a, w, h, cx + half, cy + t) as f32);
    }
    median_np_inplace(&mut vals)
}

/// 圆形路径中位 (M31 D(w) 用; 采样数 max(64, 4πw), 同 measure315)。
fn ci_path_median(a: &[f32], w: i32, h: i32, cx: f64, cy: f64, r: f64) -> f64 {
    let n = (64.0f64).max(4.0 * std::f64::consts::PI * r) as usize;
    let mut vals: Vec<f32> = Vec::with_capacity(n);
    for i in 0..n {
        let th = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
        vals.push(bilinear(a, w, h, cx + r * th.cos(), cy + r * th.sin()) as f32);
    }
    median_np_inplace(&mut vals)
}

// ---------- JSON 小工具 ----------

fn f3(x: f64) -> String {
    format!("{:.3}", x)
}

fn f4(x: f64) -> String {
    format!("{:.4}", x)
}

/// unix 秒 → "yyyyMMdd_HHmmss" (UTC; Java 存储时以本机产物
/// run_id 覆写, 见 SELFCHECK_SPEC §3.1)。
fn run_id_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let secs = unix_secs.rem_euclid(86400);
    // civil from days (Howard Hinnant 算法)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        year,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

// ---------- 区域度量 (M1/M2/M3/M4) ----------

const W_LUM: [f64; 3] = [0.299, 0.587, 0.114];

struct RegionOut {
    dots_total: i64,
    dots_rgb: [i64; 3],
    grain_luma_pct: f64,
    chroma_hf: [f64; 2],
    /// [s4, s8, s16, s32] × [RG, BG] (%)
    mottle: Option<[[f64; 2]; 4]>,
    /// H 区纹理: (chroma, luma), 无 ×100
    texture: Option<(f64, f64)>,
}

fn collect_keep(a: &[f32], keep: &[bool]) -> Vec<f32> {
    let mut v = Vec::with_capacity(keep.iter().filter(|&&k| k).count());
    for (j, &k) in keep.iter().enumerate() {
        if k {
            v.push(a[j]);
        }
    }
    v
}

fn process_region(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    fx: f64,
    fy: f64,
    is_h: bool,
    do_mottle: bool,
) -> Result<RegionOut, String> {
    let bw = ((w as f64) / 6.0).round() as i32;
    let bh = ((h as f64) / 8.0).round() as i32;
    let halo = (0.01302 * w as f64).round() as i32;
    let x0 = (fx * w as f64 + 0.5).floor() as i32;
    let y0 = (fy * h as f64 + 0.5).floor() as i32;
    let pw = bw + 2 * halo;
    let ph = bh + 2 * halo;
    let ch = read_patch3(st, p_img, w, h, x0 - halo, y0 - halo, pw, ph)?;
    let np = (pw * ph) as usize;
    let mut lum = vec![0f32; np];
    for j in 0..np {
        lum[j] = (W_LUM[0] * ch[0][j] as f64 + W_LUM[1] * ch[1][j] as f64 + W_LUM[2] * ch[2][j] as f64)
            as f32;
    }
    // 亮源掩膜: r = lum - uniform33(lum); σ0 取内框 rsig
    let ub = crate::post::box_blur(&lum, pw, ph, 16);
    let mut r = vec![0f32; np];
    for j in 0..np {
        r[j] = lum[j] - ub[j];
    }
    let in_inner = |j: usize| -> bool {
        let px = (j as i32) % pw;
        let py = (j as i32) / pw;
        px >= halo && px < halo + bw && py >= halo && py < halo + bh
    };
    let r_inner: Vec<f32> = (0..np).filter(|&j| in_inner(j)).map(|j| r[j]).collect();
    let sig0 = rsig_np(&r_inner);
    let mut mask: Vec<bool> = (0..np).map(|j| r[j] as f64 > 5.0 * sig0).collect();
    mask = dilate3x3(&mask, pw, ph);
    mask = dilate3x3(&mask, pw, ph);
    let keep: Vec<bool> = (0..np).map(|j| in_inner(j) && !mask[j]).collect();
    let medlum = median_np(&collect_keep(&lum, &keep));
    let mut out = RegionOut {
        dots_total: 0,
        dots_rgb: [0; 3],
        grain_luma_pct: 0.0,
        chroma_hf: [0.0; 2],
        mottle: None,
        texture: None,
    };
    if medlum <= 1e-9 {
        return Ok(out);
    }
    // 高通 (σ1.2, scipy 口径)
    let mut hp: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for c in 0..3 {
        let g = gauss_reflect(&ch[c], pw, ph, 1.2, 0);
        hp[c] = (0..np).map(|j| ch[c][j] - g[j]).collect();
    }
    let mut lumhp = vec![0f32; np];
    for j in 0..np {
        lumhp[j] = (W_LUM[0] * hp[0][j] as f64 + W_LUM[1] * hp[1][j] as f64
            + W_LUM[2] * hp[2][j] as f64) as f32;
    }
    let sig_lumhp = std_np(&lumhp);
    // M1 彩点
    for c in 0..3 {
        let sig_c = rsig_np(&collect_keep(&hp[c], &keep));
        let o1 = (c + 1) % 3;
        let o2 = (c + 2) % 3;
        let mut m = vec![false; np];
        for j in 0..np {
            if !in_inner(j) {
                continue;
            }
            let other = (hp[o1][j]).max(hp[o2][j]);
            m[j] = (hp[c][j] as f64) > 5.0 * sig_c
                && (hp[c][j] as f64) > 2.0 * (other as f64)
                && (lumhp[j] as f64) < 8.0 * sig_lumhp;
        }
        out.dots_rgb[c] = count_components(&m, pw, ph, 12);
    }
    out.dots_total = out.dots_rgb.iter().sum();
    out.grain_luma_pct = rsig_np(&collect_keep(&lumhp, &keep)) / medlum * 100.0;
    // M3 色度高频
    let d_rg: Vec<f32> = (0..np).map(|j| hp[0][j] - hp[1][j]).collect();
    let d_bg: Vec<f32> = (0..np).map(|j| hp[2][j] - hp[1][j]).collect();
    out.chroma_hf = [
        rsig_np(&collect_keep(&d_rg, &keep)) / medlum * 100.0,
        rsig_np(&collect_keep(&d_bg, &keep)) / medlum * 100.0,
    ];
    if is_h {
        // M4 纹理能量 (无 ×100)
        let keep_d_rg = collect_keep(&d_rg, &keep);
        let keep_d_bg = collect_keep(&d_bg, &keep);
        let keep_lumhp = collect_keep(&lumhp, &keep);
        let ms = |v: &[f32]| -> f64 {
            if v.is_empty() {
                0.0
            } else {
                v.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / v.len() as f64
            }
        };
        let tc = ((ms(&keep_d_rg) + ms(&keep_d_bg)) / 2.0).sqrt() / medlum;
        let tl = ms(&keep_lumhp).sqrt() / medlum;
        out.texture = Some((tc, tl));
    }
    if do_mottle {
        // M2 色斑: 半群递归高斯 (规格机内简化: 半径 ceil(3σ_step))
        let diffs = [
            (0..np).map(|j| ch[0][j] - ch[1][j]).collect::<Vec<f32>>(),
            (0..np).map(|j| ch[2][j] - ch[1][j]).collect::<Vec<f32>>(),
        ];
        let steps: [(f64, f64); 4] = [
            (4.0, 4.0),
            (6.9282, 8.0),
            (13.8564, 16.0),
            (27.7128, 32.0),
        ];
        let mut mottle = [[0f64; 2]; 4];
        for (di, d) in diffs.iter().enumerate() {
            let mut cur = gauss_reflect(d, pw, ph, steps[0].0, 1);
            mottle[0][di] = rsig_np(&collect_keep(&cur, &keep)) / medlum * 100.0;
            for s in 1..4 {
                cur = gauss_reflect(&cur, pw, ph, steps[s].0, 1);
                mottle[s][di] = rsig_np(&collect_keep(&cur, &keep)) / medlum * 100.0;
            }
        }
        // mottle[scale][0=RG, 1=BG]: 上面 di 0=RG, 1=BG 已对齐
        out.mottle = Some(mottle);
    }
    Ok(out)
}

// ---------- redex (M7/M8): 31×31 中位偏移超出 ----------

fn bin_of(v: f32) -> usize {
    ((v as f64 * 4096.0).round() as i64).clamp(0, 65535) as usize
}

/// 31×31 中位图 (量化 1/4096, 直方图 + 中位跟踪; 边缘钳制 —
/// 补丁带 15px 真内容边距, 区域内像素不受边缘模式影响)。
fn median31(src: &[f32], w: i32, h: i32) -> Vec<f32> {
    let (wu, _hu) = (w as usize, h as usize);
    let mut out = vec![0f32; src.len()];
    let mut fine = vec![0u32; 65536];
    let mut coarse = vec![0u32; 256];
    const KTH: u32 = 480; // (31*31 - 1) / 2
    let clamp_x = |x: i32| x.clamp(0, w - 1);
    let clamp_y = |y: i32| y.clamp(0, h - 1);
    for y in 0..h {
        // 重建 x=0 窗口
        fine.iter_mut().for_each(|v| *v = 0);
        coarse.iter_mut().for_each(|v| *v = 0);
        for dy in -15..=15 {
            let yy = clamp_y(y + dy) as usize;
            for dx in -15..=15 {
                let b = bin_of(src[yy * wu + clamp_x(dx) as usize]);
                fine[b] += 1;
                coarse[b >> 8] += 1;
            }
        }
        // 初始中位: 粗扫 + 细扫
        let mut acc = 0u32;
        let mut med_bin = 0usize;
        let mut cnt_below = 0u32;
        'find: {
            for cb in 0..256 {
                if acc + coarse[cb] > KTH {
                    cnt_below = acc;
                    for fb in 0..256 {
                        let b = (cb << 8) + fb;
                        if cnt_below + fine[b] > KTH {
                            med_bin = b;
                            break 'find;
                        }
                        cnt_below += fine[b];
                    }
                }
                acc += coarse[cb];
            }
        }
        let mut cnt_at = fine[med_bin];
        for x in 0..w {
            out[y as usize * wu + x as usize] = med_bin as f32 / 4096.0;
            if x + 1 >= w {
                break;
            }
            // 滑出列 x-15, 滑入列 x+16 (钳制坐标)
            let xo = clamp_x(x - 15) as usize;
            let xi = clamp_x(x + 16) as usize;
            for dy in -15..=15 {
                let yy = clamp_y(y + dy) as usize;
                let bo = bin_of(src[yy * wu + xo]);
                fine[bo] -= 1;
                coarse[bo >> 8] -= 1;
                if (bo as i64) < med_bin as i64 {
                    cnt_below -= 1;
                } else if bo == med_bin {
                    cnt_at -= 1;
                }
                let bi = bin_of(src[yy * wu + xi]);
                fine[bi] += 1;
                coarse[bi >> 8] += 1;
                if (bi as i64) < med_bin as i64 {
                    cnt_below += 1;
                } else if bi == med_bin {
                    cnt_at += 1;
                }
            }
            // 中位跟踪调整
            while cnt_below > KTH {
                med_bin -= 1;
                cnt_at = fine[med_bin];
                cnt_below -= cnt_at;
            }
            while cnt_below + cnt_at <= KTH {
                cnt_below += cnt_at;
                med_bin += 1;
                cnt_at = fine[med_bin];
            }
        }
    }
    out
}

/// 一个 redex 区: 返回 [R, G, B] 超出百分比。
fn redex_region(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    rx0: i32,
    ry0: i32,
    rw: i32,
    rh: i32,
) -> Result<[f64; 3], String> {
    let pw = rw + 30;
    let ph = rh + 30;
    let ch = read_patch3(st, p_img, w, h, rx0 - 15, ry0 - 15, pw, ph)?;
    let mut med: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for c in 0..3 {
        med[c] = median31(&ch[c], pw, ph);
    }
    let mut frac = [0f64; 3];
    let total = (rw * rh) as f64;
    for c in 0..3 {
        let o1 = (c + 1) % 3;
        let o2 = (c + 2) % 3;
        let mut cnt = 0i64;
        for yy in 0..rh {
            for xx in 0..rw {
                let j = ((yy + 15) * pw + (xx + 15)) as usize;
                let e_c = ch[c][j] - med[c][j];
                let e_o = (ch[o1][j] - med[o1][j]).max(ch[o2][j] - med[o2][j]);
                if e_c - e_o > 0.05 {
                    cnt += 1;
                }
            }
        }
        frac[c] = cnt as f64 / total * 100.0;
    }
    Ok(frac)
}

// ---------- M5 方形阶跃 ----------

fn median_f64(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s: Vec<f64> = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    Some(if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    })
}

struct SqOut {
    lin_steps: Vec<f64>,
    view_steps: Vec<f64>,
    n_stars: i32,
}

fn sq_metrics(
    st: &BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    ref_stars: &[Star],
    w: i32,
    h: i32,
    do_view: bool,
) -> Result<SqOut, String> {
    let s = w as f64 / 3072.0;
    let margin = (0.0358 * w as f64).round() as i32;
    let min_dist = (0.0423 * w as f64).round();
    let win = (((161.0 * s).round() as i32) | 1).max(35);
    let half = win / 2;
    let r_in = (40.0 * s).round();
    let r_out = (78.0 * s).round();
    let mut order: Vec<usize> = (0..ref_stars.len()).collect();
    order.sort_by(|&a, &b| ref_stars[b].peak.total_cmp(&ref_stars[a].peak));
    let mut chosen: Vec<(f64, f64)> = Vec::new();
    for &i in &order {
        if chosen.len() >= 20 {
            break;
        }
        let (x, y) = (ref_stars[i].x as f64, ref_stars[i].y as f64);
        if (x as i32) < margin || (x as i32) > w - margin || (y as i32) < margin || (y as i32) > h - margin {
            continue;
        }
        if chosen
            .iter()
            .any(|&(cx, cy)| (x - cx) * (x - cx) + (y - cy) * (y - cy) < min_dist * min_dist)
        {
            continue;
        }
        chosen.push((x, y));
    }
    let mut out = SqOut {
        lin_steps: Vec::new(),
        view_steps: Vec::new(),
        n_stars: chosen.len() as i32,
    };
    let step_of = |lum: &[f32], cx: f64, cy: f64| -> f64 {
        let mut inner = 0.0;
        for k in 11..=15 {
            inner += sq_path_median(lum, win, win, cx, cy, (k as f64 * s).round());
        }
        let mut outer = 0.0;
        for k in 26..=34 {
            outer += sq_path_median(lum, win, win, cx, cy, (k as f64 * s).round());
        }
        inner / 5.0 - outer / 9.0
    };
    let ring_bg = |lum: &[f32], cx: f64, cy: f64| -> f64 {
        let mut vals: Vec<f32> = Vec::new();
        for py in 0..win {
            for px in 0..win {
                let d = (px as f64 - cx).abs().max((py as f64 - cy).abs());
                if d > r_in && d < r_out {
                    vals.push(lum[(py * win + px) as usize]);
                }
            }
        }
        median_np(&vals)
    };
    for &(x, y) in &chosen {
        let ox = x.round() as i32 - half;
        let oy = y.round() as i32 - half;
        let cx = x - ox as f64;
        let cy = y - oy as f64;
        let lum = read_window_lum(st, p_img, w, h, ox, oy, win, win)?;
        let bg = ring_bg(&lum, cx, cy);
        if bg > 0.0 {
            out.lin_steps.push(step_of(&lum, cx, cy) / bg);
        }
        if do_view {
            let lv = read_window_view(st, p_argb, w, h, ox, oy, win, win)?;
            let bgv = ring_bg(&lv, cx, cy);
            let peak_v = lv
                .iter()
                .map(|&v| v as f64 - bgv)
                .fold(f64::MIN, f64::max);
            if peak_v > 0.0 {
                out.view_steps.push(step_of(&lv, cx, cy) / peak_v * 100.0);
            }
        }
    }
    Ok(out)
}

// ---------- M6 带/暗比 ----------

/// 流式分块中位: 返回 (A 块比, B 块比)。linear=true 读 p_img
/// 亮度, 否则读 p_argb 亮度。
fn band_dark(
    st: &BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    w: i32,
    h: i32,
    linear: bool,
) -> Result<(f64, f64), String> {
    let mut all_meds: Vec<f32> = Vec::with_capacity(192);
    let mut a_med: Option<f32> = None;
    let mut b_med: Option<f32> = None;
    let mut cur_by = -1i32;
    let mut acc: Vec<Vec<f32>> = (0..12).map(|_| Vec::new()).collect();
    let flush = |acc: &mut Vec<Vec<f32>>,
                     by: i32,
                     all: &mut Vec<f32>,
                     a: &mut Option<f32>,
                     b: &mut Option<f32>| {
        for bx in 0..12 {
            if acc[bx].is_empty() {
                continue;
            }
            let m = median_np_inplace(&mut acc[bx]) as f32;
            all.push(m);
            if by == 8 && bx == 5 {
                *a = Some(m);
            }
            if by == 5 && bx == 8 {
                *b = Some(m);
            }
            acc[bx].clear();
        }
    };
    let mut y = 0;
    while y < h {
        let rows = (h - y).min(256);
        // 本带每像素亮度
        let mut lum: Vec<f32> = vec![0f32; (rows * w) as usize];
        if linear {
            for c in 0..3 {
                let band = posts::band_f(st, p_img[c], w, y, rows)?;
                for (j, v) in band.iter().enumerate() {
                    lum[j] += (W_LUM[c] * *v as f64) as f32;
                }
            }
        } else {
            let band = posts::band_i(st, p_argb, w, y, rows)?;
            for (j, v) in band.iter().enumerate() {
                let vv = *v;
                lum[j] = 0.299 * ((vv >> 16) & 0xff) as f32
                    + 0.587 * ((vv >> 8) & 0xff) as f32
                    + 0.114 * (vv & 0xff) as f32;
            }
        }
        for r in 0..rows {
            let yy = y + r;
            let by = (yy * 16) / h;
            if cur_by < 0 {
                cur_by = by;
            }
            if by != cur_by {
                flush(&mut acc, cur_by, &mut all_meds, &mut a_med, &mut b_med);
                cur_by = by;
            }
            let base = (r * w) as usize;
            for x in 0..w {
                let bx = ((x * 12) / w) as usize;
                acc[bx].push(lum[base + x as usize]);
            }
        }
        y += rows;
    }
    if cur_by >= 0 {
        flush(&mut acc, cur_by, &mut all_meds, &mut a_med, &mut b_med);
    }
    let med_all = median_np(&all_meds);
    if med_all <= 0.0 {
        return Ok((0.0, 0.0));
    }
    Ok((
        a_med.map(|m| m as f64 / med_all).unwrap_or(0.0),
        b_med.map(|m| m as f64 / med_all).unwrap_or(0.0),
    ))
}

// ---------- M9 M31 代理 (实验项) ----------

struct M31Out {
    anchor: Option<(i32, i32)>,
    confidence: f64,
    cheb_bands: Option<[f64; 4]>,
    cheb_min: Option<f64>,
    d_abs_max: Option<f64>,
}

fn m31_proxy(st: &BandStore, p_img: [i32; 3], w: i32, h: i32) -> Result<M31Out, String> {
    let mut out = M31Out {
        anchor: None,
        confidence: 0.0,
        cheb_bands: None,
        cheb_min: None,
        d_abs_max: None,
    };
    let dw = w / 4;
    let dh = h / 4;
    if dw < 300 || dh < 300 {
        return Ok(out);
    }
    // 4×4 盒下采样亮度
    let mut down = vec![0f32; (dw * dh) as usize];
    let mut y = 0;
    while y < h {
        let rows = (h - y).min(256);
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = posts::band_f(st, p_img[c], w, y, rows)?;
        }
        for r in 0..rows {
            let yy = y + r;
            let dy = (yy / 4) as usize;
            if dy >= dh as usize {
                continue;
            }
            for x in 0..w {
                let dx = (x / 4) as usize;
                if dx >= dw as usize {
                    continue;
                }
                let j = (r * w + x) as usize;
                down[dy * dw as usize + dx] += (0.299 * bands[0][j] as f64
                    + 0.587 * bands[1][j] as f64
                    + 0.114 * bands[2][j] as f64)
                    as f32
                    / 16.0;
            }
        }
        y += rows;
    }
    let sm = gauss_reflect(&down, dw, dh, 6.0, 0);
    // 锚点: 距边 ≥130 (下采样 px) 的最大值
    let m = 130i32;
    let mut best = f32::MIN;
    let mut bxy = (0i32, 0i32);
    for yy in m..(dh - m) {
        for xx in m..(dw - m) {
            let v = sm[(yy * dw + xx) as usize];
            if v > best {
                best = v;
                bxy = (xx, yy);
            }
        }
    }
    if best == f32::MIN {
        return Ok(out);
    }
    // 可信度环: cheb 65..80 (下采样 px ≡ 全分辨率 260..320)
    let mut ring: Vec<f32> = Vec::new();
    for yy in (bxy.1 - 80)..=(bxy.1 + 80) {
        for xx in (bxy.0 - 80)..=(bxy.0 + 80) {
            let d = (xx - bxy.0).abs().max((yy - bxy.1).abs());
            if d >= 65 && d <= 80 {
                ring.push(sm[(yy * dw + xx) as usize]);
            }
        }
    }
    let ring_med = median_np(&ring);
    out.confidence = if ring_med > 0.0 {
        best as f64 / ring_med
    } else {
        0.0
    };
    if out.confidence < 1.5 {
        return Ok(out);
    }
    let ax = bxy.0 * 4 + 2;
    let ay = bxy.1 * 4 + 2;
    out.anchor = Some((ax, ay));
    // 全分辨率裁剪 1040×1040 (相对化)
    let s = w as f64 / 3072.0;
    let cs = (1040.0 * s).round() as i32;
    if cs > w || cs > h {
        return Ok(out);
    }
    let ox = (ax - cs / 2).clamp(0, w - cs);
    let oy = (ay - cs / 2).clamp(0, h - cs);
    let crop = read_window_lum(st, p_img, w, h, ox, oy, cs, cs)?;
    let ccx = (ax - ox) as f64;
    let ccy = (ay - oy) as f64;
    let crop_med = median_np(&crop);
    if crop_med <= 0.0 {
        return Ok(out);
    }
    // 远背景环: 欧氏 r ∈ [430, 500) (相对化)
    let r0 = 430.0 * s;
    let r1 = 500.0 * s;
    let mut far: Vec<f32> = Vec::new();
    for py in 0..cs {
        for px in 0..cs {
            let dx = px as f64 - ccx;
            let dy = py as f64 - ccy;
            let rr = (dx * dx + dy * dy).sqrt();
            if rr >= r0 && rr < r1 {
                far.push(crop[(py * cs + px) as usize]);
            }
        }
    }
    let bg_far = median_np(&far);
    let bw8 = (8.0 * s).round().max(1.0);
    let mut bands4 = [0f64; 4];
    for (i, w0k) in [80.0, 96.0, 112.0, 128.0].iter().enumerate() {
        let w0 = w0k * s;
        let mut vals: Vec<f32> = Vec::new();
        for py in 0..cs {
            for px in 0..cs {
                let d = (px as f64 - ccx).abs().max((py as f64 - ccy).abs());
                if d >= w0 && d < w0 + bw8 {
                    vals.push(crop[(py * cs + px) as usize]);
                }
            }
        }
        bands4[i] = if vals.is_empty() {
            0.0
        } else {
            median_np(&vals) / crop_med
        };
    }
    out.cheb_bands = Some(bands4);
    out.cheb_min = Some(bands4.iter().cloned().fold(f64::INFINITY, f64::min));
    if bg_far > 0.0 {
        let mut dmax = 0f64;
        let mut k = 32.0;
        while k <= 256.0 {
            let wk = (k * s).round();
            let sq = sq_path_median(&crop, cs, cs, ccx, ccy, wk);
            let ci = ci_path_median(&crop, cs, cs, ccx, ccy, wk);
            let d = (sq - ci) / bg_far;
            if d.abs() > dmax {
                dmax = d.abs();
            }
            k += 8.0;
        }
        out.d_abs_max = Some(dmax);
    }
    Ok(out)
}

// ---------- 主装配 ----------

const REGIONS: [(&str, f64, f64); 5] = [
    ("D1", 0.04167, 0.03125),
    ("D2", 0.74870, 0.17090),
    ("D3", 0.29297, 0.65918),
    ("D4", 0.74870, 0.02441),
    ("D5", 0.06510, 0.36621),
];

pub fn run_selfcheck(
    st: &BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    ref_stars: &[Star],
    w: i32,
    h: i32,
    params: &ScParams,
) -> String {
    let t0 = Instant::now();
    let over = |t0: &Instant| t0.elapsed().as_secs_f64() > SOFT_DEADLINE_SECS;
    let mut skipped: Vec<&str> = Vec::new();
    let mut body = String::with_capacity(4096);

    // ---- 区域 (D1/D4 优先: 关键格) ----
    let order = [0usize, 3, 1, 2, 4];
    let mut region_json: Vec<String> = vec![String::new(); 5];
    let mut m2_nonkey_skipped = false;
    for &ri in &order {
        let (name, fx, fy) = REGIONS[ri];
        let key = ri == 0 || ri == 3;
        let mut do_mottle = true;
        if !key && over(&t0) {
            do_mottle = false;
            if !m2_nonkey_skipped {
                skipped.push("M2_nonkey");
                m2_nonkey_skipped = true;
            }
        }
        match process_region(st, p_img, w, h, fx, fy, false, do_mottle) {
            Ok(r) => {
                let mottle_json = match &r.mottle {
                    Some(m) => format!(
                        "{{\"s4\":[{},{}],\"s8\":[{},{}],\"s16\":[{},{}],\"s32\":[{},{}]}}",
                        f3(m[0][0]), f3(m[0][1]), f3(m[1][0]), f3(m[1][1]),
                        f3(m[2][0]), f3(m[2][1]), f3(m[3][0]), f3(m[3][1])
                    ),
                    None => "null".to_string(),
                };
                region_json[ri] = format!(
                    "\"{}\":{{\"dots_total\":{},\"dots_rgb\":[{},{},{}],\"grain_luma_pct\":{},\"chroma_hf\":[{},{}],\"mottle\":{}}}",
                    name, r.dots_total, r.dots_rgb[0], r.dots_rgb[1], r.dots_rgb[2],
                    f3(r.grain_luma_pct), f3(r.chroma_hf[0]), f3(r.chroma_hf[1]), mottle_json
                );
            }
            Err(_) => {
                region_json[ri] = format!("\"{}\":null", name);
            }
        }
    }
    // H 区纹理
    let texture_json = match process_region(st, p_img, w, h, 0.29167, 0.46875, true, false) {
        Ok(r) => match r.texture {
            Some((tc, tl)) => format!(
                "{{\"chroma\":{},\"luma\":{}}}",
                format!("{:.6}", tc),
                format!("{:.6}", tl)
            ),
            None => "null".to_string(),
        },
        Err(_) => "null".to_string(),
    };
    body.push_str(&format!(
        "\"regions\":{{{}}},\"texture_h\":{},",
        region_json.join(","),
        texture_json
    ));

    // ---- redex ----
    let r2c1 = redex_region(st, p_img, w, h, w / 4, h / 2, w / 4, h / 4);
    let r2c3 = if over(&t0) {
        skipped.push("M8_R2C3");
        None
    } else {
        redex_region(st, p_img, w, h, 3 * w / 4, h / 2, w / 4, h / 4).ok()
    };
    let redex_json = |v: &[f64; 3]| {
        format!(
            "{{\"R\":{},\"G\":{},\"B\":{}}}",
            f3(v[0]), f3(v[1]), f3(v[2])
        )
    };
    body.push_str(&format!(
        "\"redex\":{{\"R2C1\":{},\"R2C3\":{}}},",
        match &r2c1 {
            Ok(v) => redex_json(v),
            Err(_) => "null".to_string(),
        },
        r2c3.as_ref().map(redex_json).unwrap_or_else(|| "null".to_string())
    ));

    // ---- M5 方形阶跃 ----
    let do_view = !over(&t0);
    if !do_view {
        skipped.push("M5_view");
    }
    let sq = sq_metrics(st, p_img, p_argb, ref_stars, w, h, do_view).ok();
    let (sq_lin_med, sq_view_med, sq_n) = match &sq {
        Some(s) => (
            median_f64(&s.lin_steps),
            median_f64(&s.view_steps),
            s.n_stars,
        ),
        None => (None, None, 0),
    };
    let arr = |v: &[f64]| -> String {
        v.iter().map(|&x| f3(x)).collect::<Vec<_>>().join(",")
    };
    body.push_str(&format!(
        "\"sq_step\":{{\"n_stars\":{},\"lin_median_x_bg\":{},\"lin_per_star\":[{}],\"view_median_pct_peak\":{},\"view_per_star\":[{}]}},",
        sq_n,
        sq_lin_med.map(f3).unwrap_or_else(|| "null".to_string()),
        sq.as_ref().map(|s| arr(&s.lin_steps)).unwrap_or_default(),
        sq_view_med.map(f3).unwrap_or_else(|| "null".to_string()),
        sq.as_ref().map(|s| arr(&s.view_steps)).unwrap_or_default()
    ));

    // ---- M6 带/暗比 ----
    let bd_view = band_dark(st, p_img, p_argb, w, h, false).ok();
    let bd_lin = if over(&t0) {
        skipped.push("M6_linear");
        None
    } else {
        band_dark(st, p_img, p_argb, w, h, true).ok()
    };
    let bd_json = |v: &(f64, f64)| format!("{{\"A\":{},\"B\":{}}}", f3(v.0), f3(v.1));
    body.push_str(&format!(
        "\"band_dark\":{{\"view\":{},\"linear\":{}}},",
        bd_view.as_ref().map(bd_json).unwrap_or_else(|| "null".to_string()),
        bd_lin.as_ref().map(bd_json).unwrap_or_else(|| "null".to_string())
    ));

    // ---- M9 M31 代理 ----
    let m31 = if over(&t0) {
        skipped.push("M9_m31");
        None
    } else {
        m31_proxy(st, p_img, w, h).ok()
    };
    let m31_json = match &m31 {
        Some(m) => {
            let anchor = match m.anchor {
                Some((x, y)) => format!("[{},{}]", x, y),
                None => "null".to_string(),
            };
            let bands = match &m.cheb_bands {
                Some(b) => format!(
                    "{{\"w84\":{},\"w100\":{},\"w116\":{},\"w132\":{}}}",
                    f4(b[0]), f4(b[1]), f4(b[2]), f4(b[3])
                ),
                None => "null".to_string(),
            };
            format!(
                "{{\"status\":\"experimental\",\"anchor\":{},\"confidence\":{},\"cheb_bands\":{},\"cheb_min\":{},\"d_abs_max\":{}}}",
                anchor,
                f3(m.confidence),
                bands,
                m.cheb_min.map(f4).unwrap_or_else(|| "null".to_string()),
                m.d_abs_max.map(f4).unwrap_or_else(|| "null".to_string())
            )
        }
        None => "null".to_string(),
    };
    body.push_str(&format!("\"m31\":{},", m31_json));

    // ---- M10 计数器 ----
    body.push_str(&format!(
        "\"counters\":{{\"frames_ok\":{},\"meteor_changed\":{},\"meteor_weak_changed\":{},\"weak_candidates\":{},\"weak_kept_components\":{},\"weak_rejected_components\":{},\"spike_cleaned\":{},\"chroma_managed_px\":{},\"chroma_frames\":{},\"clip_reconstructed\":{},\"star_clip_reconstructed\":{},\"phase_timing\":{{\"decode\":{},\"detect\":{},\"align\":{},\"accum\":{},\"post\":{},\"mw\":{},\"chroma\":{},\"recon\":{}}},\"store_peak_mb\":{}}}",
        params.valid_frames,
        params.meteor_changed,
        params.meteor_weak_changed,
        params.weak_candidates,
        params.weak_kept,
        params.weak_rejected,
        params.spike_cleaned,
        params.chroma_managed_px,
        params.chroma_frames,
        params.clip_reconstructed,
        params.star_clip_reconstructed,
        format!("{:.1}", params.phases[0]),
        format!("{:.1}", params.phases[1]),
        format!("{:.1}", params.phases[2]),
        format!("{:.1}", params.phases[3]),
        format!("{:.1}", params.phases[4]),
        format!("{:.1}", params.phases[5]),
        format!("{:.1}", params.phases[6]),
        format!("{:.1}", params.phases[7]),
        format!("{:.1}", params.store_peak_mb)
    ));

    let secs = t0.elapsed().as_secs_f64();
    let run_id = run_id_utc(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
    );
    format!(
        "{{\"schema\":{},\"run_id\":\"{}\",\"mode_key\":{{\"mode\":\"{}\",\"input_kind\":\"{}\",\"diag_mode\":\"{}\",\"w\":{},\"h\":{},\"valid_frames\":{},\"mw_level\":{},\"enhance_mode\":{},\"purity\":{},\"chroma_stack\":{}}},{},\"skipped\":[{}],\"selfcheck_secs\":{}}}",
        SC_SCHEMA,
        run_id,
        params.mode,
        params.input_kind,
        params.diag_mode,
        w,
        h,
        params.valid_frames,
        params.mw_level,
        params.enhance_mode,
        params.purity,
        params.chroma_stack,
        body,
        skipped
            .iter()
            .map(|s| format!("\"{}\"", s))
            .collect::<Vec<_>>()
            .join(","),
        format!("{:.2}", secs)
    )
}
